//! The cross-repository pull request overview against a mock GitHub Enterprise host: GraphQL
//! issue searches (`search(type: ISSUE)`, documented search qualifiers) over the connection's
//! owners, never a walk over repositories. `.expect(n)` is verified when the server drops.

use provider_github::GitHubProvider;
use review_core::listing::{ListAsk, Truncated, UnitAnswer, UnitRequest};
use review_core::{
    CheckState, DiffStat, Provider, ProviderError, PullRequestScope, PullRequestSummary,
    ReviewVote, RunStatus, StateFilter,
};
use serde_json::{Value, json};
use wiremock::matchers::{body_string_contains, header, method, path, query_param};
use wiremock::{Mock, MockBuilder, MockServer, ResponseTemplate};

use crate::support::{self, TOKEN, fixture, ok_json};

fn provider(server: &MockServer, organizations: &[&str], token: Option<&str>) -> GitHubProvider {
    let mut connection = support::connection(server, token);
    connection.organizations = organizations.iter().map(|owner| (*owner).to_owned()).collect();
    support::provider_for(connection)
}

/// The overview's list of `scope`, open pull requests.
fn query(scope: PullRequestScope) -> ListAsk {
    ListAsk {
        scope,
        state: StateFilter::Open,
        repository: None,
        repositories: Vec::new(),
        window: None,
    }
}

/// `role`'s part of the open pull requests of `repository`, as a repository's list or the
/// Favorites card asks it.
fn in_repository(repository: &str, role: PullRequestScope) -> ListAsk {
    ListAsk { repository: Some(repository.to_owned()), ..query(role.in_repository()) }
}

/// Every unit of `ask` loaded, as a card loads them: one answer per unit, in their order.
async fn load(provider: &GitHubProvider, ask: &ListAsk) -> Vec<UnitAnswer> {
    let units = provider.list_units(ask).units;
    provider.load_units(&units.into_iter().map(UnitRequest::full).collect::<Vec<_>>()).await
}

/// The rows of the one unit of `ask`, or its failure.
async fn list(
    provider: &GitHubProvider,
    ask: &ListAsk,
) -> Result<Vec<PullRequestSummary>, ProviderError> {
    let answers = load(provider, ask).await;
    assert_eq!(answers.len(), 1, "one unit: {answers:?}");
    answers[0].outcome.clone().map(|rows| rows.rows)
}

/// What `gh auth token` hands out: an OAuth app token.
const CLI_TOKEN: &str = "gho_cli-token";

fn graphql(search: &str) -> MockBuilder {
    graphql_as(TOKEN, search)
}

fn graphql_as(token: &str, search: &str) -> MockBuilder {
    Mock::given(method("POST"))
        .and(path("/api/graphql"))
        .and(header("authorization", format!("Bearer {token}").as_str()))
        .and(body_string_contains("search(type: ISSUE"))
        .and(body_string_contains(search))
}

fn node(repository: &str, number: u64, created: &str, rollup: Option<&str>) -> Value {
    let name = repository.rsplit('/').next().unwrap_or(repository);
    json!({
        "number": number, "title": format!("Change {number}"), "url": format!("https://ghe.example/{repository}/pull/{number}"),
        "state": "OPEN", "isDraft": false, "createdAt": created, "updatedAt": created,
        "headRefName": format!("feature/{number}"), "baseRefName": "main",
        "author": { "login": "mona", "databaseId": 1 },
        "repository": { "nameWithOwner": repository, "name": name },
        "labels": { "nodes": [] }, "reviewRequests": { "nodes": [] }, "latestOpinionatedReviews": { "nodes": [] },
        "commits": { "nodes": [{ "commit": { "statusCheckRollup": rollup.map(|state| json!({ "state": state })) } }] },
    })
}

fn draft(mut node: Value, author: &str) -> Value {
    node["isDraft"] = json!(true);
    node["author"] = json!({ "login": author, "databaseId": 2 });
    node
}

fn results(nodes: &[Value]) -> ResponseTemplate {
    ok_json(json!({
        "data": { "search": { "pageInfo": { "hasNextPage": false, "endCursor": null }, "nodes": nodes } }
    }))
}

/// The signed-in user `mona` and her organizations, each asked for once.
async fn mount_reach(server: &MockServer, organizations: ResponseTemplate) {
    Mock::given(method("GET"))
        .and(path("/api/v3/user"))
        .respond_with(ok_json(json!({ "id": 1, "login": "mona" })))
        .expect(1)
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v3/user/orgs"))
        .and(query_param("per_page", "100"))
        .respond_with(organizations)
        .expect(1)
        .mount(server)
        .await;
}

async fn mount_organization(server: &MockServer, owner: &str) {
    Mock::given(method("GET"))
        .and(path(format!("/api/v3/users/{owner}")))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({ "login": owner, "type": "Organization" })),
        )
        .expect(1)
        .mount(server)
        .await;
}

#[tokio::test]
async fn everything_in_the_organizations_is_one_search() {
    let server = MockServer::start().await;
    mount_organization(&server, "contoso").await;
    graphql(r#""q":"is:pr is:open org:contoso sort:created-desc""#)
        .respond_with(results(&[
            node("contoso/app", 12, "2026-10-02T10:00:00Z", Some("SUCCESS")),
            node("contoso/tools", 4, "2026-10-01T10:00:00Z", None),
        ]))
        .expect(2)
        .mount(&server)
        .await;
    let provider = provider(&server, &["contoso"], Some(TOKEN));

    let rows = list(&provider, &query(PullRequestScope::Visible)).await.expect("overview");
    assert_eq!(
        rows.iter().map(|row| (row.repository_key.as_str(), row.number)).collect::<Vec<_>>(),
        [("contoso/app", 12), ("contoso/tools", 4)]
    );
    assert_eq!(rows[0].checks, Some(RunStatus::Succeeded));
    assert_eq!(rows[1].checks, None, "no checks on the head commit");

    // A second load searches again; the owner kind (`expect(1)` above) was looked up once.
    list(&provider, &query(PullRequestScope::Visible)).await.expect("second load");
}

/// Line and file counts are fields of the search's pull requests: the rows have them without a
/// request of their own.
#[tokio::test]
async fn the_search_brings_line_and_file_counts() {
    let server = MockServer::start().await;
    mount_organization(&server, "contoso").await;
    let mut counted = node("contoso/app", 12, "2026-10-02T10:00:00Z", None);
    counted["additions"] = json!(1240);
    counted["deletions"] = json!(312);
    counted["changedFiles"] = json!(18);
    graphql(r#""q":"is:pr is:open org:contoso sort:created-desc""#)
        .and(body_string_contains("additions deletions changedFiles"))
        .respond_with(results(&[counted]))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &["contoso"], Some(TOKEN));

    let rows = list(&provider, &query(PullRequestScope::Visible)).await.expect("overview");
    assert_eq!(rows[0].diff_stat, DiffStat::new(1240, 312, 18));
    let requests = server.received_requests().await.expect("recorded");
    assert_eq!(
        requests.iter().filter(|request| request.url.path() == "/api/graphql").count(),
        1,
        "one search, nothing per row"
    );
}

/// A "Use my GitHub CLI sign-in" connection that shows everything the token sees: the owners are
/// the user and both organizations, looked up once, and colleagues' drafts are part of the list.
#[tokio::test]
async fn everything_lists_colleagues_drafts_in_the_users_organizations() {
    let server = MockServer::start().await;
    mount_reach(
        &server,
        ResponseTemplate::new(200)
            .set_body_json(json!([{ "login": "acme" }, { "login": "tools" }])),
    )
    .await;
    graphql_as(CLI_TOKEN, r#""q":"is:pr is:open user:mona org:acme org:tools sort:created-desc""#)
        .respond_with(results(&[
            draft(node("acme/api", 31, "2026-10-04T10:00:00Z", None), "colleague"),
            draft(node("tools/ci", 7, "2026-10-03T10:00:00Z", None), "another-colleague"),
            node("acme/web", 12, "2026-10-02T10:00:00Z", Some("SUCCESS")),
            draft(node("mona/dotfiles", 2, "2026-09-30T10:00:00Z", None), "mona"),
        ]))
        .expect(2)
        .mount(&server)
        .await;
    let outside = "-user:mona -org:acme -org:tools sort:created-desc";
    graphql_as(CLI_TOKEN, &format!(r#""q":"is:pr involves:@me is:open {outside}""#))
        .respond_with(results(&[node("contoso/app", 99, "2026-10-01T10:00:00Z", Some("PENDING"))]))
        .expect(2)
        .mount(&server)
        .await;
    graphql_as(CLI_TOKEN, &format!(r#""q":"is:pr review-requested:@me is:open {outside}""#))
        .respond_with(results(&[node("contoso/app", 99, "2026-10-01T10:00:00Z", Some("PENDING"))]))
        .expect(2)
        .mount(&server)
        .await;
    let provider = provider(&server, &[], Some(CLI_TOKEN));

    let answers = load(&provider, &query(PullRequestScope::Visible)).await;
    let unit = answers[0].outcome.as_ref().expect("overview");
    let rows = &unit.rows;
    let keys: Vec<(&str, u64, bool)> =
        rows.iter().map(|row| (row.repository_key.as_str(), row.number, row.is_draft)).collect();
    assert_eq!(
        keys,
        [
            ("acme/api", 31, true),
            ("tools/ci", 7, true),
            ("acme/web", 12, false),
            ("contoso/app", 99, false),
            ("mona/dotfiles", 2, true)
        ],
        "everyone's pull requests in the owners' repositories plus the user's elsewhere, each once, newest first"
    );
    assert_eq!(rows[0].author.login.as_deref(), Some("colleague"));
    assert_eq!(rows[3].checks, Some(RunStatus::Running));
    assert!(unit.access.is_none(), "nothing was left out");

    // The user and organization lookup (`expect(1)` in `mount_reach`) is cached for the next load.
    list(&provider, &query(PullRequestScope::Visible)).await.expect("second load");
}

/// An organization behind SAML single sign-on the CLI token is not authorized for: GitHub leaves
/// it out of `/user/orgs` and the searches and says so in `X-GitHub-SSO`. The listing still works
/// and reports the organization with the page that authorizes it.
#[tokio::test]
async fn organizations_behind_sso_surface_an_authorize_action() {
    let server = MockServer::start().await;
    let partial = "partial-results; organizations=4242";
    mount_reach(
        &server,
        ResponseTemplate::new(200)
            .insert_header("x-github-sso", partial)
            .set_body_json(json!([{ "login": "acme" }])),
    )
    .await;
    Mock::given(method("GET"))
        .and(path("/api/v3/organizations/4242"))
        .respond_with(ok_json(json!({ "login": "secure-corp", "id": 4242 })))
        .expect(1)
        .mount(&server)
        .await;
    graphql_as(CLI_TOKEN, r#""q":"is:pr is:open user:mona org:acme sort:created-desc""#)
        .respond_with(ResponseTemplate::new(200).insert_header("x-github-sso", partial).set_body_json(json!({
            "data": { "search": { "pageInfo": { "hasNextPage": false, "endCursor": null },
                "nodes": [draft(node("acme/api", 31, "2026-10-04T10:00:00Z", None), "colleague"), null] } },
            "errors": [{ "type": "FORBIDDEN", "path": ["search", "nodes", 1],
                "message": "Resource protected by organization SAML enforcement. You must grant your OAuth token access to this organization." }]
        })))
        .expect(1)
        .mount(&server)
        .await;
    graphql_as(CLI_TOKEN, "@me").respond_with(results(&[])).expect(2).mount(&server).await;
    let provider = provider(&server, &[], Some(CLI_TOKEN));

    let answers = load(&provider, &query(PullRequestScope::Visible)).await;
    let unit = answers[0].outcome.as_ref().expect("the visible part still lists");
    assert_eq!(unit.rows.iter().map(|row| row.number).collect::<Vec<_>>(), [31]);
    let problem = unit.access.as_ref().expect("the left-out organization is reported");
    assert!(problem.title.contains("secure-corp"), "{}", problem.title);
    assert!(problem.fix.contains("gh auth refresh"), "{}", problem.fix);
    assert_eq!(problem.actions.len(), 1, "named once, from the header of both answers");
    assert_eq!(problem.actions[0].label, "Authorize for secure-corp");
    assert_eq!(problem.actions[0].url, format!("{}/orgs/secure-corp/sso", server.uri()));
}

#[tokio::test]
async fn created_by_me_and_assigned_to_me_use_their_qualifiers() {
    let server = MockServer::start().await;
    mount_organization(&server, "contoso").await;
    graphql(r#""q":"is:pr author:@me is:open org:contoso sort:created-desc""#)
        .respond_with(results(&[node("contoso/app", 5, "2026-10-01T10:00:00Z", None)]))
        .expect(1)
        .mount(&server)
        .await;
    graphql(r#""q":"is:pr review-requested:@me is:open org:contoso sort:created-desc""#)
        .respond_with(results(&[node("contoso/app", 6, "2026-10-01T10:00:00Z", None)]))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &["contoso"], Some(TOKEN));

    let mine = list(&provider, &query(PullRequestScope::CreatedByMe)).await.expect("created by me");
    assert_eq!(mine.iter().map(|row| row.number).collect::<Vec<_>>(), [5]);
    let assigned =
        list(&provider, &query(PullRequestScope::ReviewRequested)).await.expect("assigned to me");
    assert_eq!(assigned.iter().map(|row| row.number).collect::<Vec<_>>(), [6]);
}

/// The user's part of one repository (the Favorites card under a role filter): one search named
/// by that repository, no owner lookup.
#[tokio::test]
async fn the_users_part_of_one_repository_is_one_search_for_it() {
    let server = MockServer::start().await;
    graphql(r#""q":"is:pr author:@me is:open repo:contoso/app sort:updated-desc""#)
        .respond_with(results(&[node("contoso/app", 5, "2026-10-01T10:00:00Z", None)]))
        .expect(1)
        .mount(&server)
        .await;
    graphql(r#""q":"is:pr review-requested:@me is:open repo:contoso/app sort:updated-desc""#)
        .respond_with(results(&[node("contoso/app", 6, "2026-10-01T10:00:00Z", None)]))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &["contoso"], Some(TOKEN));

    for (role, number) in
        [(PullRequestScope::CreatedByMe, 5), (PullRequestScope::ReviewRequested, 6)]
    {
        let query = in_repository("contoso/app", role);
        let rows = list(&provider, &query).await.expect("the user's part of contoso/app");
        assert_eq!(rows.iter().map(|row| row.number).collect::<Vec<_>>(), [number], "{role:?}");
    }
    let requests = server.received_requests().await.expect("recorded");
    assert!(requests.iter().all(|request| request.url.path() == "/api/graphql"), "no owner lookup");
}

/// A search page that runs out of time behind GitHub's gateway (502 with nginx's HTML page, seen
/// with a fine-grained token) is asked again at half its size; one that still fails at the
/// smallest size shows the page's title, not its markup.
#[tokio::test]
async fn a_timed_out_search_page_is_asked_again_at_half_its_size() {
    let server = MockServer::start().await;
    let bad_gateway = || {
        ResponseTemplate::new(502).set_body_string(
            "<html>\r\n<head><title>502 Bad Gateway</title></head>\r\n<body>nginx</body>\r\n</html>",
        )
    };
    let search = r#""q":"is:pr author:@me is:open repo:contoso/app sort:updated-desc""#;
    graphql(search)
        .and(body_string_contains(r#""first":100"#))
        .respond_with(bad_gateway())
        .expect(1)
        .mount(&server)
        .await;
    graphql(search)
        .and(body_string_contains(r#""first":50"#))
        .respond_with(results(&[node("contoso/app", 5, "2026-10-01T10:00:00Z", None)]))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &["contoso"], Some(TOKEN));
    let query = in_repository("contoso/app", PullRequestScope::CreatedByMe);

    let rows = list(&provider, &query).await.expect("the smaller page passed");
    assert_eq!(rows.iter().map(|row| row.number).collect::<Vec<_>>(), [5]);

    server.reset().await;
    graphql(search).respond_with(bad_gateway()).expect(4).mount(&server).await;
    let error = list(&provider, &query).await.expect_err("every size timed out");
    assert_eq!(error.status(), Some(502));
    assert_eq!(error.to_string(), "502 Bad Gateway (502 from /api/graphql)");
}

/// A row a search listed and the repository's REST listing lists again: its checks come from the
/// listing's own status request, not from what the earlier search saw.
#[tokio::test]
async fn a_rest_listing_asks_for_checks_an_earlier_search_listed() {
    let server = MockServer::start().await;
    mount_organization(&server, "contoso").await;
    graphql(r#""q":"is:pr is:open org:contoso sort:created-desc""#)
        .respond_with(results(&[node(
            "contoso/app",
            1234,
            "2024-05-01T10:00:00Z",
            Some("PENDING"),
        )]))
        .expect(1)
        .mount(&server)
        .await;
    let rest_row = fixture("pull_request");
    Mock::given(method("GET"))
        .and(path("/api/v3/repos/contoso/app/pulls"))
        .respond_with(ok_json(json!([rest_row])))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/graphql"))
        .and(body_string_contains("pr1234: pullRequest(number: 1234)"))
        .respond_with(ok_json(json!({ "data": { "repository": {
            "pr1234": { "number": 1234, "reviewDecision": null,
                "commits": { "nodes": [{ "commit": { "statusCheckRollup": { "state": "SUCCESS" } } }] } }
        } } })))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &["contoso"], Some(TOKEN));

    list(&provider, &query(PullRequestScope::Visible)).await.expect("search");
    let repository = in_repository("contoso/app", PullRequestScope::Repository);
    let rows = list(&provider, &repository).await.expect("REST listing");
    assert_eq!(rows.iter().map(|row| row.number).collect::<Vec<_>>(), [1234]);
    let statuses = provider.row_statuses("contoso/app", &[1234]).await.expect("checks");
    assert_eq!(
        statuses.iter().map(|(number, status)| (*number, status.reported)).collect::<Vec<_>>(),
        [(1234, Some(CheckState::Passed))],
        "the checks as they are now, not as the search saw them"
    );
}

/// A page of 30 rows asks for its statuses in two batches (25 and 5) side by side: each answer
/// takes `BATCH_DELAY`, and the listing waits about one of them, not two. Every row gets the
/// reviewer its batch names. A failed batch leaves only its own rows as the REST listing named them.
#[tokio::test]
async fn a_pages_status_batches_go_out_side_by_side_and_each_attaches_its_rows() {
    const BATCH_DELAY: std::time::Duration = std::time::Duration::from_millis(1500);
    async fn mount_page(server: &MockServer) {
        let rows: Vec<Value> = (1..=30)
            .map(|number| {
                let mut row = fixture("pull_request");
                row["number"] = json!(number);
                row
            })
            .collect();
        Mock::given(method("GET"))
            .and(path("/api/v3/repos/contoso/app/pulls"))
            .respond_with(ok_json(Value::Array(rows)))
            .mount(server)
            .await;
    }
    let server = MockServer::start().await;
    mount_page(&server).await;
    let answer = |numbers: std::ops::RangeInclusive<u64>| {
        let aliases: serde_json::Map<String, Value> = numbers
            .map(|number| {
                (format!("pr{number}"), json!({ "number": number, "reviewDecision": null,
                    "latestReviews": { "nodes": [{ "state": "COMMENTED", "author": { "login": "ann", "databaseId": 1 } }] } }))
            })
            .collect();
        ok_json(json!({ "data": { "repository": aliases } })).set_delay(BATCH_DELAY)
    };
    let batch = |first: u64| {
        Mock::given(method("POST"))
            .and(path("/api/graphql"))
            .and(body_string_contains(format!("pr{first}: pullRequest(number: {first})")))
    };
    batch(1).respond_with(answer(1..=25)).expect(1).mount(&server).await;
    batch(26).respond_with(answer(26..=30)).expect(1).mount(&server).await;
    let provider = provider(&server, &["contoso"], Some(TOKEN));
    let repository = in_repository("contoso/app", PullRequestScope::Repository);
    let has_ann = |row: &review_core::PullRequestSummary| {
        row.reviewers.iter().any(|reviewer| reviewer.identity.login.as_deref() == Some("ann"))
    };

    let started = std::time::Instant::now();
    let listed = list(&provider, &repository).await.expect("REST listing");
    let waited = started.elapsed();
    assert_eq!(listed.len(), 30);
    assert!(listed.iter().all(has_ann), "every batch attached its rows");
    assert!(waited < BATCH_DELAY * 2, "one after the other takes two delays: {waited:?}");

    server.reset().await;
    mount_page(&server).await;
    batch(1).respond_with(answer(1..=25)).expect(1).mount(&server).await;
    batch(26)
        .respond_with(ok_json(json!({ "data": null, "errors": [{
            "type": "FORBIDDEN", "message": "Resource not accessible by integration"
        }] })))
        .expect(1)
        .mount(&server)
        .await;
    let listed = list(&provider, &repository).await.expect("REST listing");
    let attached: Vec<u64> =
        listed.iter().filter(|row| has_ann(row)).map(|row| row.number).collect();
    assert_eq!(attached, (1..=25).collect::<Vec<_>>(), "the failed batch's rows stay as listed");
}

/// The REST listing names only the reviewers still asked for (`cy` and a team). One status request
/// for the listed rows adds everyone whose review is in, with their latest opinion: ann approved
/// and commented after, bob commented only. The rows' checks then cost no further request.
#[tokio::test]
async fn a_rest_listing_names_everyone_whose_review_is_in() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v3/repos/contoso/app/pulls"))
        .respond_with(ok_json(json!([fixture("pull_request")])))
        .expect(1)
        .mount(&server)
        .await;
    let review = |login: &str, id: u64, state: &str| json!({ "state": state, "author": { "login": login, "databaseId": id } });
    Mock::given(method("POST"))
        .and(path("/api/graphql"))
        .and(body_string_contains("pr1234: pullRequest(number: 1234)"))
        .and(body_string_contains("latestReviews(first: 20)"))
        .respond_with(ok_json(json!({ "data": { "repository": { "pr1234": {
            "number": 1234, "reviewDecision": "APPROVED",
            "reviewRequests": { "nodes": [
                { "requestedReviewer": { "__typename": "User", "login": "cy", "databaseId": 3 } },
                { "requestedReviewer": { "__typename": "Team", "databaseId": 77, "name": "Maintainers", "slug": "maintainers" } }
            ] },
            "latestOpinionatedReviews": { "nodes": [review("ann", 1, "APPROVED")] },
            "latestReviews": { "nodes": [review("ann", 1, "COMMENTED"), review("bob", 2, "COMMENTED")] },
            "commits": { "nodes": [{ "commit": { "statusCheckRollup": { "state": "SUCCESS" } } }] }
        } } } })))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &["contoso"], Some(TOKEN));
    let repository = in_repository("contoso/app", PullRequestScope::Repository);

    let rows = list(&provider, &repository).await.expect("REST listing");
    let reviewers: Vec<(&str, ReviewVote)> = rows[0]
        .reviewers
        .iter()
        .map(|reviewer| (reviewer.identity.id.as_str(), reviewer.vote))
        .collect();
    assert_eq!(
        reviewers,
        [
            ("1", ReviewVote::Approved),
            ("2", ReviewVote::None),
            ("3", ReviewVote::None),
            ("team:77", ReviewVote::None)
        ]
    );
    let statuses = provider.row_statuses("contoso/app", &[1234]).await.expect("checks");
    assert_eq!(statuses[0].1.reported, Some(CheckState::Passed), "answered from the listing");
}

/// A status request that fails during the listing leaves the rows as listed; their checks are
/// asked for again on their own, where the failure shows.
#[tokio::test]
async fn a_failed_status_request_keeps_the_rest_listing() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v3/repos/contoso/app/pulls"))
        .respond_with(ok_json(json!([fixture("pull_request")])))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/graphql"))
        .and(body_string_contains("pr1234: pullRequest(number: 1234)"))
        .respond_with(ok_json(json!({ "data": null, "errors": [{
            "type": "FORBIDDEN", "message": "Resource not accessible by integration"
        }] })))
        .expect(2)
        .mount(&server)
        .await;
    let provider = provider(&server, &["contoso"], Some(TOKEN));
    let repository = in_repository("contoso/app", PullRequestScope::Repository);

    let rows = list(&provider, &repository).await.expect("the listing still answers");
    let listed: Vec<&str> =
        rows[0].reviewers.iter().map(|reviewer| reviewer.identity.id.as_str()).collect();
    assert_eq!(listed, ["3", "team:77"], "the reviewers the REST listing names");
    let error = provider.row_statuses("contoso/app", &[1234]).await.expect_err("asked again");
    assert_eq!(error.status(), Some(403));
}

#[tokio::test]
async fn anonymous_overview_asks_for_a_token_without_a_request() {
    let server = MockServer::start().await;
    let provider = provider(&server, &["contoso"], None);
    let error = list(&provider, &query(PullRequestScope::Visible))
        .await
        .expect_err("GraphQL needs a token");
    assert!(matches!(error, ProviderError::Unsupported(_)), "{error:?}");
    assert!(server.received_requests().await.expect("recorded").is_empty());
}

/// A pull request the batched status query names but GitHub does not know comes back as `null`
/// with a `NOT_FOUND` error next to the data: it is left out, the others still report. Any other
/// error still fails the batch.
#[tokio::test]
async fn a_missing_pull_request_in_the_status_batch_is_left_out() {
    let server = MockServer::start().await;
    let status_query = || {
        Mock::given(method("POST"))
            .and(path("/api/graphql"))
            .and(body_string_contains("pr7: pullRequest(number: 7)"))
            .and(body_string_contains("pr8: pullRequest(number: 8)"))
    };
    let data = json!({ "repository": {
        "pr7": { "number": 7, "reviewDecision": null,
            "commits": { "nodes": [{ "commit": { "statusCheckRollup": { "state": "SUCCESS" } } }] } },
        "pr8": null
    } });
    status_query()
        .respond_with(ok_json(json!({ "data": data, "errors": [{
            "type": "NOT_FOUND", "path": ["repository", "pr8"],
            "message": "Could not resolve to a PullRequest with the number of 8."
        }] })))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &["contoso"], Some(TOKEN));

    let statuses = provider.row_statuses("contoso/app", &[7, 8]).await.expect("the found one");
    assert_eq!(
        statuses.iter().map(|(number, status)| (*number, status.reported)).collect::<Vec<_>>(),
        [(7, Some(CheckState::Passed))]
    );

    server.reset().await;
    status_query()
        .respond_with(ok_json(json!({ "data": data, "errors": [{
            "type": "FORBIDDEN", "message": "Resource not accessible by integration"
        }] })))
        .expect(1)
        .mount(&server)
        .await;
    let error = provider.row_statuses("contoso/app", &[7, 8]).await.expect_err("not a missing row");
    assert_eq!(error.status(), Some(403));
}

/// Starred repositories with a token list through one search per ten of them (`batch`), and each
/// repository's rows answer its own unit; a row under another name stays in the list. A search
/// that fails fails each of its repositories.
#[tokio::test]
async fn a_grouped_repository_search_answers_each_repository_unit() {
    let server = MockServer::start().await;
    let search = r#""q":"is:pr is:open repo:acme/app repo:acme/site sort:updated-desc""#;
    graphql(search)
        .respond_with(results(&[
            node("acme/site", 8, "2026-10-03T10:00:00Z", None),
            node("acme/app", 3, "2026-10-02T10:00:00Z", None),
            node("Acme/App", 2, "2026-10-01T10:00:00Z", None),
            // Under a name neither unit asked for (moved since it was starred): kept by the first.
            node("acme/old-site", 1, "2026-09-30T10:00:00Z", None),
        ]))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &["acme"], Some(TOKEN));
    let ask = ListAsk {
        repositories: vec!["acme/app".to_owned(), "acme/site".to_owned()],
        ..query(PullRequestScope::Visible)
    };
    let units = provider.list_units(&ask).units;
    let batches: Vec<(Option<&str>, usize)> =
        units.iter().map(|unit| (unit.repository.as_deref(), unit.batch)).collect();
    assert_eq!(batches, [(Some("acme/app"), 10), (Some("acme/site"), 10)]);

    let answers = load(&provider, &ask).await;
    let numbers: Vec<Vec<u64>> = answers
        .iter()
        .map(|answer| {
            let rows = &answer.outcome.as_ref().expect("the search answered").rows;
            rows.iter().map(|row| row.number).collect()
        })
        .collect();
    assert_eq!(numbers, [vec![3, 2, 1], vec![8]], "each repository's rows, GitHub's case aside");

    server.reset().await;
    graphql(search).respond_with(ResponseTemplate::new(500)).expect(1).mount(&server).await;
    let answers = load(&provider, &ask).await;
    let failed: Vec<Option<u16>> = answers
        .iter()
        .map(|answer| answer.outcome.as_ref().err().and_then(ProviderError::status))
        .collect();
    assert_eq!(failed, [Some(500), Some(500)], "the failed search fails both units");
}

/// The overview's search stops at 100 rows by creation: a unit that had more says so.
#[tokio::test]
async fn the_overview_unit_says_it_was_cut_at_its_row_limit() {
    let server = MockServer::start().await;
    mount_organization(&server, "contoso").await;
    let nodes: Vec<Value> =
        (1..=100).map(|number| node("contoso/app", number, "2026-10-01T10:00:00Z", None)).collect();
    graphql(r#""q":"is:pr is:open org:contoso sort:created-desc""#)
        .respond_with(ok_json(json!({ "data": { "search": {
            "pageInfo": { "hasNextPage": true, "endCursor": "c100" }, "nodes": nodes
        } } })))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &["contoso"], Some(TOKEN));

    let answers = load(&provider, &query(PullRequestScope::Visible)).await;
    let unit = answers[0].outcome.as_ref().expect("overview");
    assert_eq!(unit.rows.len(), 100);
    assert_eq!(unit.truncated, Some(Truncated { shown: 100, total: None }));
}
