//! The merge request overview against a mock GitLab REST API v4: one unit per group
//! (`GET /groups/:id/merge_requests`) or per role (`GET /merge_requests?scope=…`), each asked at
//! the same time as the others and answered alone, with the parameters documented on
//! <https://docs.gitlab.com/api/merge_requests/>. `.expect(n)` is verified when the server drops.

use std::time::Duration;

use provider_gitlab::GitLabProvider;
use review_core::listing::{ListAsk, Truncated, UnitAnswer};
use review_core::{
    Connection, DiffStat, Provider, ProviderError, PullRequestScope, PullRequestSummary,
    StateFilter,
};
use serde_json::{Value, json};
use wiremock::matchers::{
    body_partial_json, body_string_contains, header, method, path, query_param,
    query_param_is_missing,
};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::support::{self, TOKEN, load, merge_request};

/// The provider on a connection to `groups` (the connection's organizations).
fn provider(server: &MockServer, groups: &[&str], token: Option<&str>) -> GitLabProvider {
    support::provider_on(Connection {
        organizations: groups.iter().map(|group| (*group).to_owned()).collect(),
        ..support::connection(server, token)
    })
}

/// The overview's list of `scope`, open merge requests.
fn query(scope: PullRequestScope) -> ListAsk {
    ListAsk {
        scope,
        state: StateFilter::Open,
        repository: None,
        repositories: Vec::new(),
        window: None,
    }
}

/// The rows of every unit of `ask` in unit order, or the first failure.
async fn list(
    provider: &GitLabProvider,
    ask: &ListAsk,
) -> Result<Vec<PullRequestSummary>, ProviderError> {
    let mut rows = Vec::new();
    for answer in load(provider, ask).await {
        rows.extend(answer.outcome?.rows);
    }
    Ok(rows)
}

/// (unit id, (repository, number) of each row) of every answer.
fn by_unit(answers: &[UnitAnswer]) -> Vec<(String, Vec<(String, u64)>)> {
    answers
        .iter()
        .map(|answer| {
            let rows = answer.outcome.as_ref().map(|rows| rows.rows.as_slice()).unwrap_or_default();
            let keys = rows.iter().map(|row| (row.repository_key.clone(), row.number)).collect();
            (answer.unit.to_string(), keys)
        })
        .collect()
}

fn listing(rows: Vec<Value>) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(Value::Array(rows))
}

async fn mount_user(server: &MockServer, expected: u64) {
    Mock::given(method("GET"))
        .and(path("/api/v4/user"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({ "id": 1, "username": "ada", "name": "Ada" })),
        )
        .expect(expected)
        .mount(server)
        .await;
}

#[tokio::test]
async fn everything_in_a_group_is_one_listing_even_anonymously() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v4/groups/acme/merge_requests"))
        .and(query_param("state", "opened"))
        .and(query_param("scope", "all"))
        .and(query_param("with_labels_details", "true"))
        .respond_with(listing(vec![
            merge_request("acme/cli", 7, 3, 2),
            merge_request("acme/app", 9, 8, 5),
        ]))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &["acme"], None);

    let rows = list(&provider, &query(PullRequestScope::Visible)).await.expect("overview");
    let keys: Vec<(&str, u64)> =
        rows.iter().map(|row| (row.repository_key.as_str(), row.number)).collect();
    assert_eq!(keys, [("acme/cli", 3), ("acme/app", 8)], "in GitLab's order (`order_by`)");
    let requests = server.received_requests().await.expect("recorded");
    assert!(
        requests.iter().all(|request| request.url.path() != "/api/v4/user"),
        "a group listing needs no user"
    );
}

/// The bug: every listing asked `order_by=created_at` and stopped at 100 rows, so an old merge
/// request with new activity fell off the list. Group, role and repository units ask the newest
/// activity first, a full page at a time.
#[tokio::test]
async fn lists_by_last_update() {
    let server = MockServer::start().await;
    let mut old = merge_request("acme/cli", 7, 3, 1);
    old["updated_at"] = json!("2026-11-30T10:00:00Z");
    let in_repository =
        ListAsk { repository: Some("acme/cli".to_owned()), ..query(PullRequestScope::Repository) };
    let lists = [
        ("/api/v4/groups/acme/merge_requests", query(PullRequestScope::Visible)),
        ("/api/v4/merge_requests", query(PullRequestScope::CreatedByMe)),
        ("/api/v4/projects/acme%2Fcli/merge_requests", in_repository),
    ];
    for (route, _) in &lists {
        Mock::given(method("GET"))
            .and(path(*route))
            .and(query_param("order_by", "updated_at"))
            .and(query_param("sort", "desc"))
            .and(query_param("per_page", "100"))
            .respond_with(listing(vec![old.clone()]))
            .expect(1)
            .mount(&server)
            .await;
    }
    let provider = provider(&server, &["acme"], Some(TOKEN));

    for (route, ask) in &lists {
        let rows = list(&provider, ask).await.expect(route);
        assert_eq!(rows.iter().map(|row| row.number).collect::<Vec<_>>(), [3], "{route}");
    }
}

/// A group unit pages to its row limit (300, ours) and no further; one that stopped there says so,
/// and one whose last page links no further page is whole.
#[tokio::test]
async fn a_group_over_its_row_limit_says_truncated() {
    let server = MockServer::start().await;
    for (group, project, more) in [("acme", "acme/cli", true), ("tidy", "tidy/app", false)] {
        let route = format!("/api/v4/groups/{group}/merge_requests");
        support::mount_pages(&server, &route, project, 3, more, None).await;
    }
    let provider = provider(&server, &["acme", "tidy"], Some(TOKEN));

    let answers = load(&provider, &query(PullRequestScope::Visible)).await;
    let units: Vec<String> = answers.iter().map(|answer| answer.unit.to_string()).collect();
    assert_eq!(units, ["group:acme:all:open", "group:tidy:all:open"]);
    let cuts: Vec<(usize, Option<Truncated>)> = answers
        .iter()
        .map(|answer| {
            let rows = answer.outcome.as_ref().expect("the group's rows");
            (rows.rows.len(), rows.truncated)
        })
        .collect();
    let cut = Truncated { shown: 300, total: None };
    assert_eq!(cuts, [(300, Some(cut)), (300, None)], "stopped at the limit, and whole");
}

/// Without groups "All" is what the user takes part in: created, assigned and to review, one
/// unit each; "to review" is its own scope, so no `/user` lookup comes first.
#[tokio::test]
async fn without_groups_everything_is_what_involves_the_user() {
    let server = MockServer::start().await;
    mount_user(&server, 0).await;
    for (scope, rows) in [
        ("created_by_me", vec![merge_request("a/one", 1, 1, 1), merge_request("b/two", 2, 2, 3)]),
        ("assigned_to_me", vec![merge_request("b/two", 2, 2, 3)]),
        ("reviews_for_me", vec![merge_request("c/three", 3, 9, 2)]),
    ] {
        Mock::given(method("GET"))
            .and(path("/api/v4/merge_requests"))
            .and(query_param("scope", scope))
            .and(query_param("state", "opened"))
            .and(query_param_is_missing("reviewer_id"))
            .respond_with(listing(rows))
            .expect(1)
            .mount(&server)
            .await;
    }
    let provider = provider(&server, &[], Some(TOKEN));

    let answers = load(&provider, &query(PullRequestScope::Visible)).await;
    let key = |key: &str, number| (key.to_owned(), number);
    assert_eq!(
        by_unit(&answers),
        [
            ("mine:created:open".to_owned(), vec![key("a/one", 1), key("b/two", 2)]),
            ("mine:assigned:open".to_owned(), vec![key("b/two", 2)]),
            ("mine:review:open".to_owned(), vec![key("c/three", 9)]),
        ],
        "one unit per listing, each as GitLab answered it"
    );
}

/// "Review requested" is one listing with `scope=reviews_for_me` (GitLab 18.4 and later), on a
/// connection with groups as on one without, and asks no `/user` first.
#[tokio::test]
async fn review_requests_use_the_reviews_scope_without_a_user_lookup() {
    let server = MockServer::start().await;
    mount_user(&server, 0).await;
    Mock::given(method("GET"))
        .and(path("/api/v4/merge_requests"))
        .and(query_param("scope", "reviews_for_me"))
        .and(query_param("state", "opened"))
        .and(query_param_is_missing("reviewer_id"))
        .respond_with(listing(vec![merge_request("team/app", 4, 5, 4)]))
        .expect(2)
        .mount(&server)
        .await;
    for groups in [&["team"][..], &[]] {
        let provider = provider(&server, groups, Some(TOKEN));
        let answers = load(&provider, &query(PullRequestScope::ReviewRequested)).await;
        assert_eq!(
            by_unit(&answers),
            [("mine:review:open".to_owned(), vec![("team/app".to_owned(), 5)])],
            "{groups:?}"
        );
    }
}

/// A host before GitLab 18.4 rejects the scope (400): the review list asks by the user's id after
/// `/user` instead, and the next load goes there at once.
#[tokio::test]
async fn an_older_host_is_asked_for_reviews_by_the_users_id() {
    let server = MockServer::start().await;
    mount_user(&server, 1).await;
    Mock::given(method("GET"))
        .and(path("/api/v4/merge_requests"))
        .and(query_param("scope", "reviews_for_me"))
        .respond_with(
            ResponseTemplate::new(400)
                .set_body_json(json!({ "error": "scope does not have a valid value" })),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v4/merge_requests"))
        .and(query_param("scope", "all"))
        .and(query_param("reviewer_id", "1"))
        .respond_with(listing(vec![merge_request("team/app", 4, 5, 4)]))
        .expect(2)
        .mount(&server)
        .await;
    let provider = provider(&server, &[], Some(TOKEN));
    for _ in 0..2 {
        let rows = list(&provider, &query(PullRequestScope::ReviewRequested))
            .await
            .expect("review requested");
        assert_eq!(rows.iter().map(|row| row.number).collect::<Vec<_>>(), [5]);
    }
}

/// Only a 400 marks a host as older: a review list that failed otherwise (here 500) asks the
/// scope again on the next load, and no load asks `/user`.
#[tokio::test]
async fn a_failed_review_list_asks_the_reviews_scope_again() {
    let server = MockServer::start().await;
    mount_user(&server, 0).await;
    Mock::given(method("GET"))
        .and(path("/api/v4/merge_requests"))
        .and(query_param("scope", "reviews_for_me"))
        .respond_with(ResponseTemplate::new(500))
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v4/merge_requests"))
        .and(query_param("scope", "reviews_for_me"))
        .and(query_param_is_missing("reviewer_id"))
        .respond_with(listing(vec![merge_request("team/app", 4, 5, 4)]))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &[], Some(TOKEN));

    let failed = list(&provider, &query(PullRequestScope::ReviewRequested)).await;
    assert!(
        matches!(failed, Err(ProviderError::Status { status: 500, .. })),
        "the failure stays the unit's own: {failed:?}"
    );
    let rows =
        list(&provider, &query(PullRequestScope::ReviewRequested)).await.expect("review requested");
    assert_eq!(rows.iter().map(|row| row.number).collect::<Vec<_>>(), [5]);
}

/// "Created by me" is the user's own listing across GitLab, not one listing per group.
#[tokio::test]
async fn created_by_me_is_the_users_own_listing() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v4/merge_requests"))
        .and(query_param("scope", "created_by_me"))
        .respond_with(listing(vec![merge_request("team/app", 4, 6, 4)]))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v4/groups/team/merge_requests"))
        .respond_with(listing(Vec::new()))
        .expect(0)
        .mount(&server)
        .await;
    let provider = provider(&server, &["team"], Some(TOKEN));
    let rows = list(&provider, &query(PullRequestScope::CreatedByMe)).await.expect("created by me");
    assert_eq!(rows.iter().map(|row| row.number).collect::<Vec<_>>(), [6]);
}

/// A connection with one group asks one listing per load and nothing else, as before units.
#[tokio::test]
async fn a_one_group_connection_sends_one_listing() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v4/groups/team/merge_requests"))
        .respond_with(listing(vec![merge_request("team/app", 4, 5, 4)]))
        .mount(&server)
        .await;
    let provider = provider(&server, &["team"], Some(TOKEN));
    for _ in 0..2 {
        list(&provider, &query(PullRequestScope::Visible)).await.expect("overview");
    }
    let requests = server.received_requests().await.expect("recorded");
    let paths: Vec<&str> = requests.iter().map(|request| request.url.path()).collect();
    assert_eq!(paths, ["/api/v4/groups/team/merge_requests"; 2], "one listing per load");
}

/// The user's part of one project (the Favorites card under a role filter): the project's own
/// listing with the role's parameters, not the group's.
#[tokio::test]
async fn the_users_part_of_one_project_is_that_projects_listing() {
    let server = MockServer::start().await;
    mount_user(&server, 1).await;
    Mock::given(method("GET"))
        .and(path("/api/v4/projects/team%2Fapp/merge_requests"))
        .and(query_param("scope", "created_by_me"))
        .and(query_param("state", "opened"))
        .respond_with(listing(vec![merge_request("team/app", 4, 6, 4)]))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v4/projects/team%2Fapp/merge_requests"))
        .and(query_param("scope", "all"))
        .and(query_param("reviewer_id", "1"))
        .respond_with(listing(vec![merge_request("team/app", 4, 5, 3)]))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &["team"], Some(TOKEN));
    for (role, number) in
        [(PullRequestScope::CreatedByMe, 6), (PullRequestScope::ReviewRequested, 5)]
    {
        let ask = ListAsk { repository: Some("team/app".to_owned()), ..query(role) };
        let rows = list(&provider, &ask).await.expect("the user's part of team/app");
        assert_eq!(rows.iter().map(|row| row.number).collect::<Vec<_>>(), [number], "{role:?}");
    }
}

/// The listing has no line counts; one GraphQL request asks `diffStatsSummary` of every listed
/// merge request of a project, and nothing else.
#[tokio::test]
async fn diff_stats_of_a_project_are_one_graphql_request() {
    let server = MockServer::start().await;
    let nodes = json!([
        { "iid": "5", "diffStatsSummary": { "additions": 1240, "deletions": 312, "fileCount": 18 } },
        { "iid": "6", "diffStatsSummary": null },
        null,
        { "iid": "9", "diffStatsSummary": { "additions": 0, "deletions": 4, "fileCount": 1 } },
    ]);
    Mock::given(method("POST"))
        .and(path("/api/graphql"))
        .and(header("authorization", "Bearer test-token"))
        .and(body_partial_json(
            json!({ "variables": { "project": "team/app", "iids": ["5", "6", "9"] } }),
        ))
        .and(body_string_contains("diffStatsSummary { additions deletions fileCount }"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({ "data": { "project": { "mergeRequests": { "nodes": nodes } } } }),
        ))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &["team"], Some(TOKEN));

    let stats = provider.diff_stats("team/app", &[5, 6, 9]).await.expect("diff stats");
    assert_eq!(
        stats,
        [(5, DiffStat::new(1240, 312, 18)), (9, DiffStat::new(0, 4, 1))],
        "a merge request without a diff yet and a null node are left out"
    );
}

/// Listed rows name their head commit (`sha`), which keys the counts kept for them.
#[tokio::test]
async fn listed_rows_name_their_head_commit() {
    let server = MockServer::start().await;
    let mut listed = merge_request("team/app", 4, 5, 4);
    listed["sha"] = json!("abc123");
    Mock::given(method("GET"))
        .and(path("/api/v4/groups/team/merge_requests"))
        .respond_with(listing(vec![listed]))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &["team"], None);
    let rows = list(&provider, &query(PullRequestScope::Visible)).await.expect("overview");
    assert_eq!(rows[0].head_sha.as_deref(), Some("abc123"));
    assert_eq!(rows[0].diff_stat, DiffStat::default(), "REST lists no line counts");
}

/// Each group is a unit of its own: one that fails (500) fails alone, and the other group's rows
/// stay its answer. Both are asked, in the connection's order.
#[tokio::test]
async fn one_failing_group_keeps_the_others() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v4/groups/broken/merge_requests"))
        .respond_with(ResponseTemplate::new(500))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v4/groups/team/merge_requests"))
        .and(query_param("scope", "all"))
        .respond_with(listing(vec![merge_request("team/app", 4, 5, 4)]))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &["broken", "team"], Some(TOKEN));

    let answers = load(&provider, &query(PullRequestScope::Visible)).await;
    let failed = answers[0].outcome.as_ref().err().and_then(ProviderError::status);
    assert_eq!(failed, Some(500), "{}", answers[0].unit);
    assert_eq!(
        by_unit(&answers[1..]),
        [("group:team:all:open".to_owned(), vec![("team/app".to_owned(), 5)])],
        "the other group answered"
    );
}

/// Longer than any test runs: an answer held this long never arrives within one.
const HELD: Duration = Duration::from_secs(3600);

/// The bug: units were asked one after another, so a slow group held back every group after it.
/// Both groups are held on the mock; both requests arrive before either is answered.
#[tokio::test]
async fn groups_are_asked_at_the_same_time() {
    let server = MockServer::builder().start().await;
    for group in ["acme", "tidy"] {
        Mock::given(method("GET"))
            .and(path(format!("/api/v4/groups/{group}/merge_requests")))
            .respond_with(listing(Vec::new()).set_delay(HELD))
            .mount(&server)
            .await;
    }
    let provider = provider(&server, &["acme", "tidy"], Some(TOKEN));
    let ask = query(PullRequestScope::Visible);
    let both_arrived = async {
        while server.received_requests().await.map_or(0, |requests| requests.len()) < 2 {
            tokio::task::yield_now().await;
        }
    };
    // The bound only ends a run in which the second request never comes.
    tokio::select! {
        _ = load(&provider, &ask) => panic!("a held answer arrived"),
        arrived = tokio::time::timeout(Duration::from_secs(20), both_arrived) => {
            arrived.expect("both groups were asked while neither had answered");
        }
    }
}
