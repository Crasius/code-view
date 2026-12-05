//! Self-tests of the scripted list hosts (`super::hosts`): one per feature, against the host
//! itself through the app's loopback HTTP client, and one whole-app run per host in which the
//! overview loads the scripted rows. They keep every feature in use before a walkthrough uses it.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use reqwest::RequestBuilder;
use reqwest::header::HeaderMap;
use review_core::{PullRequestState, PullRequestSummary, WallTime};
use serde_json::{Value, json};
use tokio::runtime::Runtime;

use super::super::walkthrough::{has, wait_until};
use super::hosts::{GitHubListHost, GitLabListHost, LimitAnswer, START, World};
use cv_testkit::{ScratchDir, samples};

/// A loopback client for one host on a runtime of its own, whose one worker lets a request run
/// while the test waits for something else.
struct Client {
    runtime: Runtime,
    http: reqwest::Client,
    origin: String,
}

struct Answer {
    status: u16,
    headers: HeaderMap,
    body: Value,
}

impl Answer {
    fn header(&self, name: &str) -> &str {
        self.headers.get(name).and_then(|value| value.to_str().ok()).unwrap_or_default()
    }

    /// The `{repository}#{number}` of each entry of a REST list.
    fn rows(&self) -> Vec<String> {
        let rows = self.body.as_array().cloned().unwrap_or_default();
        rows.iter().map(|row| key_of(row, &row["references"]["full"], "!")).collect()
    }
}

impl Client {
    fn to(origin: String) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("the client's runtime");
        Self { runtime, http: cv_testkit::http_client(), origin }
    }

    fn get(&self, path: &str) -> Answer {
        self.send(self.http.get(self.url(path)))
    }

    fn get_if(&self, path: &str, etag: &str) -> Answer {
        self.send(self.http.get(self.url(path)).header("if-none-match", etag))
    }

    fn graphql(&self, document: &str, variables: &Value) -> Answer {
        let body = json!({ "query": document, "variables": variables });
        self.send(self.http.post(self.url("/api/graphql")).json(&body))
    }

    /// A path below the origin, or a whole URL as a `Link` header names it.
    fn url(&self, path: &str) -> String {
        if path.starts_with("http") { path.to_owned() } else { format!("{}{path}", self.origin) }
    }

    fn send(&self, request: RequestBuilder) -> Answer {
        self.runtime.block_on(answer(request))
    }
}

async fn answer(request: RequestBuilder) -> Answer {
    let response = request.send().await.expect("the host answers");
    let (status, headers) = (response.status().as_u16(), response.headers().clone());
    let bytes = response.bytes().await.expect("the answer's body");
    Answer { status, headers, body: serde_json::from_slice(&bytes).unwrap_or(Value::Null) }
}

/// Now on the wall clock.
fn now() -> WallTime {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).expect("after 1970");
    WallTime::from_unix_millis(i64::try_from(since.as_millis()).expect("millis fit"))
}

/// `{repository}#{number}` of a list entry whose key `reference` holds before `separator`, or
/// whose search node names its repository.
fn key_of(row: &Value, reference: &Value, separator: &str) -> String {
    let repository = reference.as_str().and_then(|full| full.split_once(separator)).map_or_else(
        || row["repository"]["nameWithOwner"].as_str().unwrap_or_default().to_owned(),
        |(key, _)| key.to_owned(),
    );
    let number = row["number"].as_u64().or_else(|| row["iid"].as_u64()).unwrap_or_default();
    format!("{repository}#{number}")
}

/// The `link` header's target, without its angle brackets and relation.
fn next_link(answer: &Answer) -> Option<String> {
    let link = answer.header("link");
    let target = link.strip_prefix('<')?.split_once(">; rel=\"next\"")?.0;
    Some(target.to_owned())
}

const SEARCH: &str = "query($q: String!, $first: Int!, $cursor: String) { search(type: ISSUE, query: $q, first: $first, after: $cursor) { nodes { number } } }";

/// A search that asks the full node's reviews and the line counts.
const FULL_SEARCH: &str = "query($q: String!, $first: Int!) { search(type: ISSUE, query: $q, first: $first) { nodes { number additions deletions changedFiles latestReviews { nodes { state } } } } }";

/// A search that asks the slim node's line counts and no reviews.
const SLIM_SEARCH: &str = "query($q: String!, $first: Int!) { search(type: ISSUE, query: $q, first: $first) { nodes { number additions deletions changedFiles } } }";

/// A GitHub search for `query`: the answer and its rows as `{repository}#{number}`.
fn search(client: &Client, query: &str, first: u64, cursor: Option<&str>) -> (Answer, Vec<String>) {
    let answer = client.graphql(SEARCH, &json!({ "q": query, "first": first, "cursor": cursor }));
    let nodes = answer.body["data"]["search"]["nodes"].as_array().cloned().unwrap_or_default();
    let rows = nodes.iter().map(|node| key_of(node, &Value::Null, "")).collect();
    (answer, rows)
}

#[test]
fn eighty_repositories_under_ten_owners_are_generated() {
    let world = World::generated(10, 8, 5);
    assert_eq!((world.owners.len(), world.repositories.len(), world.rows.len()), (10, 80, 400));
    let seventeen = &world.repositories[16];
    assert_eq!(seventeen, "org-03/repo-01");
    let newest: Vec<u64> = world
        .listed()
        .into_iter()
        .filter(|row| &row.summary.repository_key == seventeen)
        .take(3)
        .map(|row| row.summary.number)
        .collect();
    assert_eq!(newest, [5, 4, 3], "the 3 newest of repository 17");
    let first = &world.listed()[0].summary;
    assert_eq!(first.repository_key, "org-01/repo-01", "repository 1 is newest");
    assert_eq!(first.updated_at, world.newest.to_date_time());
    let age = now().since(world.newest);
    assert!(
        world.newest.unix_millis() % 60_000 == 0 && age < Duration::from_mins(2),
        "the newest row is of this minute: {age:?} old"
    );

    let at = WallTime::from_unix_millis(1_796_040_000_000);
    let rows = samples::pull_requests("acme/app", 3, at);
    let numbers: Vec<u64> = rows.iter().map(|row| row.number).collect();
    assert_eq!(numbers, [3, 2, 1]);
    let authors: Vec<_> = rows.iter().map(|row| row.author.login.as_deref()).collect();
    assert_eq!(authors, [Some("alan"), Some("grace"), Some("ada")]);
    let spacing = rows[0].updated_at.zip(rows[1].updated_at).map(|(newer, older)| newer - older);
    assert_eq!(spacing, Some(samples::PULL_REQUEST_SPACING.try_into().expect("hours")));
    assert_eq!(rows[0].updated_at, at.to_date_time());
}

#[test]
fn a_failure_rule_fails_the_path_the_given_times() {
    let host = GitLabListHost::start(World::generated(1, 1, 1));
    let client = Client::to(host.uri());
    host.script().fail("/api/v4/user", 502, 2);
    let statuses: Vec<u16> = (0..3).map(|_| client.get("/api/v4/user").status).collect();
    assert_eq!(statuses, [502, 502, 200]);
    assert_eq!(client.get("/api/v4/merge_requests").status, 200, "other paths answer");
}

#[test]
fn a_limit_answer_carries_the_hosts_headers() {
    let github = GitHubListHost::start(World::generated(1, 1, 1));
    let client = Client::to(github.uri());
    let minute = Duration::from_mins(1);
    for status in [403, 429] {
        let primary = LimitAnswer::GitHubPrimary { status, reset_in: minute, resource: "core" };
        github.script().limit("/api/v3/user", primary, 1);
    }
    for status in [403, 429] {
        let secondary =
            LimitAnswer::GitHubSecondary { status, retry_after: Duration::from_secs(30) };
        github.script().limit("/api/v3/user", secondary, 1);
    }
    for status in [403, 429] {
        let answer = client.get("/api/v3/user");
        assert_eq!((answer.status, answer.header("x-ratelimit-remaining")), (status, "0"));
        assert_eq!(answer.header("x-ratelimit-resource"), "core");
        assert_reset_in_a_minute(&answer);
    }
    for status in [403, 429] {
        let answer = client.get("/api/v3/user");
        assert_eq!((answer.status, answer.header("retry-after")), (status, "30"));
    }
    assert_eq!(client.get("/api/v3/user").status, 200, "each rule answers its count");

    let graphql = LimitAnswer::GraphQlRateLimited { reset_in: minute };
    github.script().limit("/api/graphql#search", graphql, 1);
    let statuses_query = "query { repository(owner: $owner, name: $name) { pr1: pullRequest(number: 1) { number } } }";
    let statuses = client.graphql(statuses_query, &json!({ "owner": "org-01", "name": "repo-01" }));
    assert!(statuses.body["errors"].is_null(), "the rule names the search only: {}", statuses.body);
    let (limited, _) = search(&client, "is:pr is:open", 10, None);
    assert_eq!(limited.status, 200);
    assert_eq!(limited.body["errors"][0]["type"], "RATE_LIMITED");
    let quota = ["x-ratelimit-limit", "x-ratelimit-used", "x-ratelimit-remaining"]
        .map(|name| limited.header(name));
    assert_eq!(quota, ["5000", "5000", "0"]);
    assert_eq!(limited.header("x-ratelimit-resource"), "graphql");
    assert_reset_in_a_minute(&limited);

    let gitlab = GitLabListHost::start(World::generated(1, 1, 1));
    let client = Client::to(gitlab.uri());
    gitlab.script().limit(
        "/api/v4/user",
        LimitAnswer::GitLab { retry_after: Duration::from_mins(2) },
        1,
    );
    let answer = client.get("/api/v4/user");
    assert_eq!((answer.status, answer.header("Retry-After")), (429, "120"));
    assert_eq!(answer.header("RateLimit-Remaining"), "0");
    assert_eq!(answer.header("RateLimit-Limit"), "2000");
    assert!(
        answer.header("RateLimit-ResetTime").ends_with(" GMT"),
        "{}",
        answer.header("RateLimit-ResetTime")
    );
    assert!(answer.header("RateLimit-Reset").parse::<u64>().is_ok());
}

/// The answer's `x-ratelimit-reset` lies about a minute from now, in Unix seconds.
fn assert_reset_in_a_minute(answer: &Answer) {
    let reset: i64 = answer.header("x-ratelimit-reset").parse().expect("Unix seconds");
    let now = now().unix_millis() / 1000;
    assert!(reset >= now + 50, "{reset} is a minute on from {now}");
}

#[test]
fn a_delayed_path_answers_after_its_delay() {
    let host = GitLabListHost::start(World::generated(1, 1, 1));
    let client = Client::to(host.uri());
    let delay = Duration::from_secs(2);
    host.script().delay("/api/v4/user", delay);
    let started = Instant::now();
    assert_eq!(client.get("/api/v4/user").status, 200);
    assert!(started.elapsed() >= delay, "answered after {:?}", started.elapsed());

    host.script().delay("/api/v4/user", Duration::ZERO);
    let started = Instant::now();
    assert_eq!(client.get("/api/v4/user").status, 200);
    assert!(started.elapsed() < delay, "a zero delay ends it: {:?}", started.elapsed());
}

#[test]
fn a_held_path_answers_after_release() {
    let host = GitHubListHost::start(World::generated(2, 1, 1));
    let client = Client::to(host.uri());
    let held = host.script().hold("/api/v3/user/orgs");
    let request = client.http.get(client.url("/api/v3/user/orgs"));
    let pending = client.runtime.spawn(answer(request));
    cv_testkit::poll_until("the held answer", || held.waiting() == 1);
    assert_eq!(client.get("/api/v3/user").status, 200, "other paths pass");
    assert!(!pending.is_finished(), "the held answer waits");
    held.release();
    let orgs = client.runtime.block_on(pending).expect("the request ends");
    assert_eq!(orgs.status, 200);
    assert_eq!(orgs.body.as_array().map(Vec::len), Some(2));
    drop(held);

    let again = host.script().hold("/api/v3/user");
    let pending = client.runtime.spawn(answer(client.http.get(client.url("/api/v3/user"))));
    cv_testkit::poll_until("the second hold", || again.waiting() == 1);
    drop(again);
    let me = client.runtime.block_on(pending).expect("the request ends");
    assert_eq!(me.status, 200, "a dropped hold lets its answers go");
    assert_eq!(client.get("/api/v3/user").status, 200, "and holds nothing after");
}

#[test]
fn a_hold_lets_one_answer_go_at_a_time_and_counts_the_most_held() {
    let host = GitHubListHost::start(World::generated(3, 1, 1));
    let client = Client::to(host.uri());
    let held = host.script().hold("/api/v3/users/*");
    let pending: Vec<_> = ["org-01", "org-02", "org-03"]
        .map(|owner| {
            client
                .runtime
                .spawn(answer(client.http.get(client.url(&format!("/api/v3/users/{owner}")))))
        })
        .into();
    cv_testkit::poll_until("three held answers", || held.waiting() == 3);
    held.release_one();
    cv_testkit::poll_until("one answer let go", || held.waiting() == 2);
    cv_testkit::poll_until("its request ends", || {
        pending.iter().filter(|task| task.is_finished()).count() == 1
    });
    assert_eq!(held.most_waiting(), 3, "three waited at one time");
    let late = client.runtime.spawn(answer(client.http.get(client.url("/api/v3/users/ada"))));
    cv_testkit::poll_until("a later answer held too", || held.waiting() == 3);
    assert_eq!(held.most_waiting(), 3, "never more than three at one time");
    held.release_one();
    held.release_one();
    cv_testkit::poll_until("two more let go", || held.waiting() == 1);
    held.release();
    for task in pending.into_iter().chain([late]) {
        assert_eq!(client.runtime.block_on(task).expect("the request ends").status, 200);
    }
    assert_eq!(held.most_waiting(), 3);
}

#[test]
#[should_panic(expected = "no held answer to release")]
fn releasing_one_with_nothing_held_is_refused() {
    let host = GitHubListHost::start(World::generated(1, 1, 1));
    host.script().hold("/api/v3/user").release_one();
}

#[test]
fn the_log_picks_requests_by_their_query() {
    let host = GitHubListHost::start(World::generated(2, 1, 2));
    let client = Client::to(host.uri());
    search(&client, "is:pr involves:@me is:open", 100, None);
    search(&client, "is:pr org:org-01 org:org-02 is:open", 100, None);
    search(&client, "is:pr org:org-02 is:open", 100, None);
    client.get("/api/v3/user/orgs?per_page=100");
    let log = host.script().log();
    let owners = log.with_query("/api/graphql#search", "org:");
    let seqs: Vec<usize> = owners.iter().map(|entry| entry.seq).collect();
    assert_eq!(seqs, [1, 2], "{log}");
    assert_eq!(owners[0].query, "is:pr org:org-01 org:org-02 is:open");
    assert_eq!(log.with_query("/api/graphql#search", "involves:@me").len(), 1);
    assert_eq!(log.with_query("/api/v3/user/orgs", "per_page=100").len(), 1, "the URL's query");
    assert!(log.with_query("/api/graphql#statuses", "org:").is_empty(), "the target counts");
}

#[test]
fn the_log_picks_a_phases_requests_of_several_kinds() {
    let host = GitHubListHost::start(World::generated(2, 1, 2));
    let client = Client::to(host.uri());
    let log = host.script().log();
    client.get("/api/v3/user");
    log.enter("later");
    client.get("/api/v3/users/org-01");
    client.get("/api/v3/repos/org-01/repo-01/pulls?state=open");
    client.get("/api/v3/user/orgs?per_page=100");
    let kinds = ["/api/v3/user", "/api/v3/repos/*/pulls"];
    let picked = log.of_kinds("later", &kinds);
    let paths: Vec<&str> = picked.iter().map(|entry| entry.path.as_str()).collect();
    assert_eq!(paths, ["/api/v3/repos/org-01/repo-01/pulls"], "the phase and the kinds: {log}");
    assert_eq!(log.of_kinds(START, &kinds).len(), 1, "the earlier phase's own: {log}");
}

#[test]
#[should_panic(expected = "one hold at a time")]
fn a_second_open_hold_is_refused() {
    let host = GitHubListHost::start(World::generated(1, 1, 1));
    let _held = host.script().hold("/api/v3/user");
    let _second = host.script().hold("/api/v3/user/orgs");
}

#[test]
fn an_unchanged_page_answers_304_and_a_changed_one_200() {
    let host = GitHubListHost::start(World::generated(1, 1, 3));
    let client = Client::to(host.uri());
    let pulls =
        "/api/v3/repos/org-01/repo-01/pulls?state=open&sort=updated&direction=desc&per_page=100";
    let first = client.get(pulls);
    let etag = first.header("etag").to_owned();
    assert_eq!((first.status, first.body.as_array().map(Vec::len)), (200, Some(3)));
    let unchanged = client.get_if(pulls, &etag);
    assert_eq!((unchanged.status, unchanged.header("etag")), (304, etag.as_str()));

    host.script().change(|world| world.merge("org-01/repo-01", 2));
    let changed = client.get_if(pulls, &etag);
    assert_eq!(changed.status, 200);
    assert_ne!(changed.header("etag"), etag);
    let numbers: Vec<u64> = changed
        .body
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| row["number"].as_u64())
        .collect();
    assert_eq!(numbers, [3, 1]);
    let unknown = "/api/v3/repos/org-01/repo-09/pulls";
    assert_eq!(client.get(unknown).status, 404, "a repository the world lacks");
    host.script().change(|world| world.gone.insert("org-01/repo-01".to_owned()));
    assert_eq!(client.get(pulls).status, 404, "a repository that is gone");
    let single = "/api/v3/repos/org-01/repo-01/pulls/1";
    assert_eq!(client.get(single).status, 404, "its pull requests leave with it");

    let orgs = client.get("/api/v3/user/orgs");
    let unchanged = client.get_if("/api/v3/user/orgs", orgs.header("etag"));
    assert_eq!((orgs.status, unchanged.status), (200, 304), "the organisations carry an ETag");
}

#[test]
fn user_orgs_page_by_link_header() {
    let mut world = World::generated(5, 1, 1);
    world.sso_blocked.insert("org-02".to_owned());
    let host = GitHubListHost::start(world);
    let client = Client::to(host.uri());
    let first = client.get("/api/v3/user/orgs?per_page=2");
    let logins = |answer: &Answer| -> Vec<String> {
        let orgs = answer.body.as_array().cloned().unwrap_or_default();
        orgs.iter().filter_map(|org| org["login"].as_str().map(str::to_owned)).collect()
    };
    assert_eq!(logins(&first), ["org-01", "org-03"]);
    assert_eq!(first.header("x-github-sso"), "partial-results; organizations=101");
    let link = next_link(&first).expect("a next page");
    assert!(link.starts_with(&host.uri()) && link.contains("page=2"), "{link}");
    let second = client.get(&link);
    assert_eq!(logins(&second), ["org-04", "org-05"]);
    assert_eq!(next_link(&second), None, "the last page");

    assert_eq!(client.get("/api/v3/organizations/101").body["login"], "org-02");
    assert_eq!(client.get("/api/v3/users/org-01").body["type"], "Organization");
    assert_eq!(client.get("/api/v3/users/ada").body["type"], "User");
    assert_eq!(client.get("/api/v3/users/nobody").status, 404);
    let me = client.get("/api/v3/user");
    assert_eq!((me.body["login"].as_str(), me.body["id"].as_u64()), (Some("ada"), Some(1)));
}

#[test]
fn the_search_follows_its_qualifiers() {
    // Numbers 1 to 4 are by Ada, Grace, Alan and Edsger; each asks the next one, so Ada reviews 4.
    let host = GitHubListHost::start(World::generated(2, 2, 4));
    let client = Client::to(host.uri());
    let count = |query: &str| search(&client, query, 100, None).1.len();
    assert_eq!(count("is:pr is:open org:org-01 sort:created-desc"), 8);
    assert_eq!(count("is:pr is:open user:org-01 org:org-02"), 16, "owners widen each other");
    let (_, mine) = search(&client, "is:pr author:@me is:open", 100, None);
    assert!(mine.len() == 4 && mine.iter().all(|key| key.ends_with("#1")), "{mine:?}");
    // "Created by me" in a batch of repositories: the author's rows of each named one.
    let batch = "is:pr is:open author:@me repo:org-01/repo-01 repo:org-02/repo-02 sort:updated";
    let (_, mut starred) = search(&client, batch, 100, None);
    starred.sort();
    assert_eq!(starred, ["org-01/repo-01#1", "org-02/repo-02#1"], "{starred:?}");
    let (_, asked) = search(&client, "is:pr review-requested:@me", 100, None);
    assert!(asked.len() == 4 && asked.iter().all(|key| key.ends_with("#4")), "{asked:?}");
    assert_eq!(count("is:pr involves:@me -org:org-02"), 4, "author or asked, outside org-02");
    let (_, repository) = search(&client, "is:pr repo:org-02/repo-01 sort:updated-desc", 100, None);
    assert_eq!(
        repository,
        ["org-02/repo-01#4", "org-02/repo-01#3", "org-02/repo-01#2", "org-02/repo-01#1"]
    );

    let (page, first) = search(&client, "is:pr org:org-01", 3, None);
    let info = &page.body["data"]["search"]["pageInfo"];
    assert_eq!((first.len(), info["hasNextPage"].as_bool()), (3, Some(true)));
    let (_, rest) = search(&client, "is:pr org:org-01", 100, info["endCursor"].as_str());
    assert_eq!(rest.len(), 5, "the cursor goes on where the page ended");

    // The full node (its document asks `latestReviews`) and the slim one both carry the row's
    // three line counts; the slim one leaves the reviews out.
    let node = |document: &str| {
        let variables = json!({ "q": "is:pr repo:org-01/repo-01", "first": 1 });
        client.graphql(document, &variables).body["data"]["search"]["nodes"][0].clone()
    };
    let (full, slim) = (node(FULL_SEARCH), node(SLIM_SEARCH));
    let number = full["number"].as_u64().expect("a row");
    let lines = host.script().read(|world| {
        let row = world.rows.iter().find(|row| {
            row.summary.repository_key == "org-01/repo-01" && row.summary.number == number
        });
        row.expect("the row").lines()
    });
    for (name, node) in [("full", &full), ("slim", &slim)] {
        let counts = ["additions", "deletions", "changedFiles"].map(|field| node[field].as_u64());
        assert_eq!(counts, [Some(lines.0), Some(lines.1), Some(lines.2)], "the {name} node");
    }
    assert!(full.get("latestReviews").is_some(), "the full node's reviews: {full}");
    assert!(slim.get("latestReviews").is_none(), "the slim node has none: {slim}");
    // A line count of a REST row reads the pull request alone, with the same counts.
    let single = client.get(&format!("/api/v3/repos/org-01/repo-01/pulls/{number}"));
    let counts =
        ["additions", "deletions", "changed_files"].map(|field| single.body[field].as_u64());
    assert_eq!((single.status, counts), (200, [Some(lines.0), Some(lines.1), Some(lines.2)]));
    let gone = client.get("/api/v3/repos/org-01/repo-01/pulls/99");
    assert_eq!(gone.status, 404, "a pull request the world does not hold");

    host.script().change(|world| world.merge("org-01/repo-01", 2));
    assert_eq!(count("is:pr is:merged"), 1);
    assert_eq!(count("is:pr is:closed is:unmerged"), 0);
    assert_eq!(count("is:pr is:open"), 15);
    let (unknown, _) = search(&client, "is:pr label:bug", 100, None);
    assert!(
        unknown.body["errors"][0]["message"]
            .as_str()
            .is_some_and(|text| text.contains("label:bug"))
    );

    host.script().change(|world| world.sso_blocked.insert("org-02".to_owned()));
    let (blocked, rows) = search(&client, "is:pr org:org-01 org:org-02", 100, None);
    assert!(rows.iter().all(|key| key.starts_with("org-01/")), "{rows:?}");
    assert_eq!(blocked.header("x-github-sso"), "partial-results; organizations=101");
}

#[test]
fn gitlab_lists_by_scope_and_project() {
    let host = GitLabListHost::start(World::generated(2, 2, 4));
    let client = Client::to(host.uri());
    let rows = |path: &str| client.get(path).rows();
    let mine = rows("/api/v4/merge_requests?scope=created_by_me&per_page=100");
    assert!(mine.len() == 4 && mine.iter().all(|key| key.ends_with("#1")), "{mine:?}");
    assert_eq!(rows("/api/v4/merge_requests?scope=all&reviewer_id=1&per_page=100").len(), 4);
    assert_eq!(rows("/api/v4/merge_requests?scope=reviews_for_me&per_page=100").len(), 4);
    assert_eq!(rows("/api/v4/merge_requests?scope=assigned_to_me").len(), 0);
    assert_eq!(rows("/api/v4/merge_requests?scope=all&author_id=2&per_page=100").len(), 4);

    let project = "/api/v4/projects/org-01%2Frepo-02/merge_requests";
    let first = client.get(&format!("{project}?order_by=updated_at&per_page=3"));
    assert_eq!(first.rows(), ["org-01/repo-02#4", "org-01/repo-02#3", "org-01/repo-02#2"]);
    let second = client.get(&next_link(&first).expect("a next page"));
    assert_eq!((second.rows(), next_link(&second)), (vec!["org-01/repo-02#1".to_owned()], None));
    let oldest = rows(&format!("{project}?order_by=created_at&sort=asc&per_page=1"));
    assert_eq!(oldest, ["org-01/repo-02#1"]);

    host.script().change(|world| world.gone.insert("org-01/repo-02".to_owned()));
    assert_eq!(client.get(project).status, 404, "a project that is gone");
    assert_eq!(
        rows("/api/v4/groups/org-01/merge_requests?per_page=100").len(),
        4,
        "its rows leave the group"
    );
    assert_eq!(client.get("/api/v4/groups/org-09/merge_requests").status, 404, "no such group");
}

#[test]
fn row_statuses_answer_each_named_pull_request() {
    let github = GitHubListHost::start(World::generated(1, 1, 4));
    let client = Client::to(github.uri());
    let document = "query($owner: String!, $name: String!) { repository(owner: $owner, name: $name) { pr4: pullRequest(number: 4) { number } pr9: pullRequest(number: 9) { number } } }";
    let answer = client.graphql(document, &json!({ "owner": "org-01", "name": "repo-01" }));
    let repository = &answer.body["data"]["repository"];
    assert_eq!(
        repository["pr4"]["reviewRequests"]["nodes"][0]["requestedReviewer"]["login"],
        "ada"
    );
    assert!(repository["pr9"].is_null(), "no such pull request: {repository}");
    let unknown = client.graphql(document, &json!({ "owner": "org-01", "name": "repo-09" }));
    assert_eq!(unknown.body["errors"][0]["type"], "NOT_FOUND");
    github.script().change(|world| world.gone.insert("org-01/repo-01".to_owned()));
    let gone = client.graphql(document, &json!({ "owner": "org-01", "name": "repo-01" }));
    assert_eq!(gone.body["errors"][0]["type"], "NOT_FOUND", "a repository that is gone");

    let gitlab = GitLabListHost::start(World::generated(1, 1, 4));
    let client = Client::to(gitlab.uri());
    let statuses = "query($project: ID!, $iids: [String!]) { project(fullPath: $project) { mergeRequests(iids: $iids) { nodes { iid approvalsRequired approvedBy { nodes { id } } headPipeline { status } } } } }";
    let answer =
        client.graphql(statuses, &json!({ "project": "org-01/repo-01", "iids": ["4", "2"] }));
    let nodes = answer.body["data"]["project"]["mergeRequests"]["nodes"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let iids: Vec<&str> = nodes.iter().filter_map(|node| node["iid"].as_str()).collect();
    assert_eq!(iids, ["4", "2"]);
    assert_eq!(nodes[0]["reviewers"]["nodes"][0]["username"], "ada");
    assert_eq!(nodes[0]["approvalsRequired"], 0);
    let gone = client.graphql(statuses, &json!({ "project": "org-01/repo-09", "iids": ["1"] }));
    assert!(gone.body["data"]["project"].is_null());
    let counts = "query($project: ID!, $iids: [String!]) { project(fullPath: $project) { mergeRequests(iids: $iids) { nodes { iid diffStatsSummary { additions } } } } }";
    let answer = client.graphql(counts, &json!({ "project": "org-01/repo-01", "iids": ["3"] }));
    assert_eq!(
        answer.body["data"]["project"]["mergeRequests"]["nodes"][0]["diffStatsSummary"]["additions"],
        30
    );
}

#[test]
fn a_merge_between_reads_leaves_the_open_list() {
    let host = GitLabListHost::start(World::generated(1, 1, 3));
    let client = Client::to(host.uri());
    let open = "/api/v4/groups/org-01/merge_requests?state=opened&order_by=updated_at";
    let numbers = |path: &str| -> Vec<String> {
        client.get(path).rows().into_iter().map(|key| key.replace("org-01/repo-01", "")).collect()
    };
    assert_eq!(numbers(open), ["#3", "#2", "#1"]);
    host.script().change(|world| world.merge("org-01/repo-01", 2));
    assert_eq!(numbers(open), ["#3", "#1"]);
    host.script().change(|world| world.close("org-01/repo-01", 3));
    assert_eq!(numbers(open), ["#1"]);
    host.script().change(|world| world.push("org-01/repo-01", 1));
    let added = PullRequestSummary {
        state: PullRequestState::Merged,
        ..samples::summary("org-01/repo-01", 4)
    };
    host.script().change(|world| world.add(added));
    assert_eq!(numbers(open), ["#4", "#1"], "the newest activity first; an added row is open");
    assert_eq!(numbers("/api/v4/groups/org-01/merge_requests?state=merged"), ["#2"]);
    let pushed = host.script().read(|world| {
        world.rows.iter().find(|row| row.summary.number == 1).expect("row 1").clone()
    });
    assert_eq!((pushed.pushes, pushed.summary.state), (1, PullRequestState::Open));
    assert!(
        pushed.head().ends_with("100000001"),
        "the head moves with the push: {}",
        pushed.head()
    );
}

#[test]
fn the_log_keeps_order_and_phases() {
    let host = GitLabListHost::start(World::generated(1, 1, 2));
    let client = Client::to(host.uri());
    client.get("/api/v4/user");
    client.get("/api/v4/merge_requests?scope=created_by_me");
    let log = host.script().log();
    log.enter("refresh");
    client.get("/api/v4/projects/org-01%2Frepo-01/merge_requests?state=opened");
    let statuses = "query($project: ID!, $iids: [String!]) { project(fullPath: $project) { mergeRequests(iids: $iids) { nodes { iid headPipeline { status } } } } }";
    client.graphql(statuses, &json!({ "project": "org-01/repo-01", "iids": ["1"] }));

    assert_eq!(log.in_phase(START).len(), 2, "{log}");
    assert_eq!(log.order_of("/api/v4/user"), [0]);
    assert_eq!(log.order_of("/api/v4/*merge_requests"), [1, 2]);
    assert_eq!(log.count("refresh", "/api/v4/projects/*/merge_requests"), 1, "{log}");
    assert_eq!(log.count("refresh", "/api/graphql#statuses"), 1, "{log}");
    assert_eq!(log.count(START, "/api/graphql"), 0);
    let after =
        log.first_after("/api/v4/merge_requests", "/api/graphql").expect("the statuses later");
    assert_eq!((after.seq, after.unit.as_str(), after.method.as_str()), (3, "statuses", "POST"));
    assert!(log.first_after("/api/graphql", "/api/v4/user").is_none(), "nothing came after it");
    let entries = log.entries();
    assert_eq!(entries[2].template, "/api/v4/projects/:project/merge_requests");
    assert_eq!(entries[2].query, "state=opened");
    assert!(entries[3].query.contains("org-01/repo-01"), "GraphQL variables: {}", entries[3].query);
    let printed = log.to_string();
    assert!(printed.contains("[refresh] POST /api/graphql#statuses"), "{printed}");
}

#[test]
fn the_github_overview_loads_the_scripted_rows() {
    let host = GitHubListHost::start(World::generated(2, 2, 3));
    let newest = host.script().read(|world| world.listed()[0].summary.clone());
    let scratch = ScratchDir::new("hosts-github-overview");
    let mut harness = host.harness(&scratch);
    let row = format!("{} {}", newest.number, newest.title);
    wait_until(&mut harness, "the scripted rows", |harness| has(harness, &row));
    let log = host.script().log();
    assert_eq!(log.count(START, "/api/v3/user/orgs"), 1, "{log}");
    assert!(log.first_after("/api/v3/user/orgs", "/api/graphql#search").is_some(), "{log}");
}

#[test]
fn the_gitlab_overview_loads_the_scripted_rows() {
    let host = GitLabListHost::start(World::generated(2, 2, 3));
    let newest = host.script().read(|world| world.listed()[0].summary.clone());
    let scratch = ScratchDir::new("hosts-gitlab-overview");
    let mut harness = host.harness(&scratch);
    let row = format!("{} {}", newest.number, newest.title);
    wait_until(&mut harness, "the scripted rows", |harness| has(harness, &row));
    let log = host.script().log();
    assert_eq!(log.count(START, "/api/v4/groups/*/merge_requests"), 2, "{log}");
}

#[test]
fn a_quota_rule_reports_the_quota_on_the_usual_answers() {
    let host = GitLabListHost::start(World::generated(1, 1, 2));
    let client = Client::to(host.uri());
    let listing = "/api/v4/merge_requests?scope=created_by_me";
    assert_eq!(client.get(listing).header("RateLimit-Remaining"), "", "no quota before the rule");
    host.script().gitlab_quota("/api/v4/*merge_requests", 2_000, 100, Duration::from_mins(10));
    let reported = client.get(listing);
    assert_eq!((reported.status, reported.rows().len()), (200, 1), "the usual answer");
    let quota = ["RateLimit-Limit", "RateLimit-Remaining"].map(|name| reported.header(name));
    assert_eq!(quota, ["2000", "100"]);
    let reset: i64 = reported.header("RateLimit-Reset").parse().expect("Unix seconds");
    let now = now().unix_millis() / 1000;
    assert!((now + 590..=now + 600).contains(&reset), "{reset} is ten minutes on from {now}");
    assert_eq!(client.get("/api/v4/user").header("RateLimit-Remaining"), "", "other paths");

    host.script().gitlab_quota("/api/v4/*merge_requests", 2_000, 1_900, Duration::from_mins(10));
    assert_eq!(client.get(listing).header("RateLimit-Remaining"), "1900", "the newest rule");
    host.script().fail("/api/v4/merge_requests", 502, 1);
    let failed = client.get(listing);
    assert_eq!((failed.status, failed.header("RateLimit-Remaining")), (502, ""), "a rule's own");
}
