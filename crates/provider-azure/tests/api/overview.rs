//! The pull request lists against a mocked Azure DevOps REST API (7.1): the organization-level
//! list (Q1 to Q3 of `pull_requests/units.rs`), a role as the host's answer by identity id, and a
//! repository's list. `.expect(n)` is verified when the server drops.

use std::collections::HashSet;

use provider_azure::AzureDevOpsProvider;
use review_core::listing::{
    AnswerKind, ListAsk, ListUnit, Rank, Truncated, UnitAnswer, UnitId, UnitKind, UnitRequest,
};
use review_core::{Provider, ProviderError, PullRequestScope, PullRequestSummary, StateFilter};
use serde_json::{Value, json};
use wiremock::matchers::{header, method, path, query_param, query_param_is_missing};
use wiremock::{Mock, MockBuilder, MockServer, Request, Respond, ResponseTemplate};

use crate::support::{AUTHORIZATION, TOKEN, provider};

pub(crate) const ME: &str = "me-id";

/// The overview's list of `scope`, open pull requests.
pub(crate) fn query(scope: PullRequestScope) -> ListAsk {
    ListAsk {
        scope,
        state: StateFilter::Open,
        repository: None,
        repositories: Vec::new(),
        reviewed_by: None,
    }
}

/// Every unit of `ask` loaded as the engine loads them: the planned units at the same time, then
/// the units their answers found, until none is new. One answer per unit, in that order.
pub(crate) async fn load(provider: &AzureDevOpsProvider, ask: &ListAsk) -> Vec<UnitAnswer> {
    let mut units: Vec<ListUnit> = provider.list_units(ask).units;
    let mut seen: HashSet<String> = HashSet::new();
    let mut answers = Vec::new();
    while !units.is_empty() {
        seen.extend(units.iter().map(|unit| unit.id.to_string()));
        let requests: Vec<UnitRequest> = units.into_iter().map(UnitRequest::full).collect();
        let answered = provider.load_units(&requests).await;
        units = answered
            .iter()
            .filter_map(|answer| answer.outcome.as_ref().ok())
            .flat_map(|rows| rows.found.clone())
            .filter(|unit| !seen.contains(unit.id.as_str()))
            .collect();
        answers.extend(answered);
    }
    answers
}

/// The answer of the unit `id` on `provider`, loaded alone.
pub(crate) async fn load_one(
    provider: &provider_azure::AzureDevOpsProvider,
    id: &str,
) -> review_core::listing::UnitAnswer {
    let unit = ListUnit {
        id: UnitId::new(id),
        label: id.to_owned(),
        rank: Rank::Mine,
        api: review_core::http::Api::Rest,
        kind: UnitKind::Owner,
        repository: None,
        batch: 1,
        reports: review_core::listing::Reports::NOTHING,
    };
    let answers = review_core::Provider::load_units(provider, &[UnitRequest::full(unit)]).await;
    answers.into_iter().next().expect("one answer")
}

/// The rows `ask` shows: every unit's, one per pull request; or the first failure.
pub(crate) async fn list(
    provider: &AzureDevOpsProvider,
    ask: &ListAsk,
) -> Result<Vec<PullRequestSummary>, ProviderError> {
    let mut rows: Vec<PullRequestSummary> = Vec::new();
    for answer in load(provider, ask).await {
        for row in answer.outcome?.rows {
            if !rows.iter().any(|known| known.number == row.number) {
                rows.push(row);
            }
        }
    }
    Ok(rows)
}

pub(crate) fn numbers(rows: &[PullRequestSummary]) -> Vec<u64> {
    rows.iter().map(|row| row.number).collect()
}

pub(crate) fn ids(answers: &[UnitAnswer]) -> Vec<String> {
    answers.iter().map(|answer| answer.unit.to_string()).collect()
}

/// How many requests `server` received for `url_path`.
pub(crate) async fn received(server: &MockServer, url_path: &str) -> usize {
    let requests = server.received_requests().await.unwrap_or_default();
    requests.iter().filter(|request| request.url.path() == url_path).count()
}

/// "Repositories - List" of an organization: the repository `site` in each project of `projects`.
pub(crate) fn repositories(projects: &[&str]) -> ResponseTemplate {
    let value: Vec<Value> = projects
        .iter()
        .map(|project| {
            json!({ "id": format!("{project}-site"), "name": "site", "project": { "id": project, "name": project } })
        })
        .collect();
    page(&value)
}

/// The organization's projects are `projects`: each holds the repository `site`.
pub(crate) async fn mount_projects(server: &MockServer, organization: &str, projects: &[&str]) {
    Mock::given(method("GET"))
        .and(path(format!("/{organization}/_apis/git/repositories")))
        .and(query_param("api-version", "7.1"))
        .respond_with(repositories(projects))
        .mount(server)
        .await;
}

/// `connectionData` of `organization`: the user [`ME`].
pub(crate) async fn mount_me(server: &MockServer, organization: &str) {
    Mock::given(method("GET"))
        .and(path(format!("/{organization}/_apis/connectionData")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "authenticatedUser": {
            "id": ME, "providerDisplayName": "Ada", "properties": { "Account": { "$value": "ada" } }
        }})))
        .mount(server)
        .await;
}

/// The organization-level list of `organization` (Q1), active pull requests.
pub(crate) fn organization_listing(organization: &str) -> MockBuilder {
    Mock::given(method("GET"))
        .and(path(format!("/{organization}/_apis/git/pullrequests")))
        .and(query_param("api-version", "7.1"))
        .and(query_param("searchCriteria.status", "active"))
}

/// The project-level list of `project` (Q4), active pull requests, signed in.
pub(crate) fn project_listing(organization: &str, project: &str) -> MockBuilder {
    Mock::given(method("GET"))
        .and(path(format!("/{organization}/{project}/_apis/git/pullrequests")))
        .and(query_param("api-version", "7.1"))
        .and(query_param("searchCriteria.status", "active"))
        .and(header("authorization", AUTHORIZATION))
}

/// An active pull request of `{project}/site` by `author` (a `uniqueName`), asking `reviewer`.
pub(crate) fn pull_request(project: &str, id: u64, author: &str, reviewer: &str) -> Value {
    json!({
        "pullRequestId": id, "status": "active", "title": format!("Change {id}"),
        "repository": { "name": "site", "project": { "name": project } },
        "createdBy": { "id": author, "displayName": author, "uniqueName": author },
        "creationDate": format!("2026-10-01T{:02}:{:02}:00Z", id / 60 % 24, id % 60),
        "sourceRefName": format!("refs/heads/feature/{id}"), "targetRefName": "refs/heads/main",
        "reviewers": [{ "id": reviewer, "displayName": reviewer, "uniqueName": reviewer, "vote": 0 }],
    })
}

pub(crate) fn page(rows: &[Value]) -> ResponseTemplate {
    let count = rows.len();
    ResponseTemplate::new(200).set_body_json(json!({ "value": rows, "count": count }))
}

/// `rows` pull requests of `project`, newest (highest number) first, paged by `$top` and `$skip`
/// as the host pages them.
pub(crate) struct Paged {
    pub(crate) project: &'static str,
    pub(crate) rows: u64,
}

impl Respond for Paged {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let param = |name: &str| {
            request.url.query_pairs().find(|(key, _)| key == name).and_then(|(_, v)| v.parse().ok())
        };
        let (skip, top): (usize, usize) =
            (param("$skip").unwrap_or(0), param("$top").unwrap_or(100));
        let rows: Vec<Value> = (1..=self.rows)
            .rev()
            .skip(skip)
            .take(top)
            .map(|id| pull_request(self.project, id, "grace", "linus"))
            .collect();
        page(&rows)
    }
}

/// A quiet organization: one short page answers its rows, finds nothing and is not cut; nothing
/// goes to the repository list.
#[tokio::test]
async fn a_quiet_organization_is_one_list_request() {
    let server = MockServer::start().await;
    organization_listing("north")
        .and(query_param("$top", "100"))
        .and(query_param("$skip", "0"))
        .respond_with(Paged { project: "Web", rows: 7 })
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &["north"], None);

    let answers = load(&provider, &query(PullRequestScope::Visible)).await;
    assert_eq!(ids(&answers), ["org:north:all:open"]);
    let rows = answers[0].outcome.as_ref().expect("the page answers");
    assert_eq!(numbers(&rows.rows), [7, 6, 5, 4, 3, 2, 1]);
    assert_eq!((rows.kind, rows.truncated, rows.found.len()), (AnswerKind::Full, None, 0));
    assert_eq!(received(&server, "/north/_apis/git/repositories").await, 0);
}

/// A busy organization in Open: a full page answers its hundred rows, says no cut and finds the
/// deep unit, which walks the rest; at its limit the deep unit says it is cut.
#[tokio::test]
async fn a_busy_organization_shows_its_first_page_and_walks_the_rest() {
    let server = MockServer::start().await;
    organization_listing("north")
        .respond_with(Paged { project: "Web", rows: 250 })
        .mount(&server)
        .await;
    organization_listing("south")
        .respond_with(Paged { project: "Api", rows: 1_200 })
        .mount(&server)
        .await;
    let provider = provider(&server, &["north", "south"], None);

    let answers = load(&provider, &query(PullRequestScope::Visible)).await;
    assert_eq!(
        ids(&answers),
        ["org:north:all:open", "org:south:all:open", "org:north:deep:open", "org:south:deep:open"]
    );
    let page = answers[0].outcome.as_ref().expect("the page answers");
    // Full: once the page is no longer full, its answer drops the deep unit with its rows.
    assert_eq!((page.rows.len(), page.kind, page.truncated), (100, AnswerKind::Full, None));
    let found: Vec<String> = page
        .found
        .iter()
        .map(|unit| format!("{} {:?} {:?}", unit.id, unit.rank, unit.kind))
        .collect();
    assert_eq!(found, ["org:north:deep:open Rest Owner"]);
    let deep = answers[2].outcome.as_ref().expect("the deep unit answers");
    assert_eq!((deep.rows.len(), deep.truncated), (250, None));
    let cut = answers[3].outcome.as_ref().expect("the deep unit answers");
    assert_eq!(
        (cut.rows.len(), cut.truncated),
        (1_000, Some(Truncated { shown: 1_000, total: None }))
    );
    // 250 rows: three pages and the first again.
    assert_eq!(received(&server, "/north/_apis/git/pullrequests").await, 1 + 4);
}

/// Outside Open the organization list is one page; a full one says it is cut and finds nothing.
#[tokio::test]
async fn a_settled_organization_list_is_one_page_and_says_so() {
    let server = MockServer::start().await;
    Mock::given(path("/north/_apis/git/pullrequests"))
        .and(query_param("searchCriteria.status", "completed"))
        .respond_with(Paged { project: "Web", rows: 250 })
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &["north"], None);

    let merged = ListAsk { state: StateFilter::Merged, ..query(PullRequestScope::Visible) };
    let answers = load(&provider, &merged).await;
    assert_eq!(ids(&answers), ["org:north:all:merged"]);
    let rows = answers[0].outcome.as_ref().expect("the page answers");
    assert_eq!((rows.rows.len(), rows.kind), (100, AnswerKind::Full));
    assert_eq!(
        (rows.truncated, rows.found.len()),
        (Some(Truncated { shown: 100, total: None }), 0)
    );
}

/// Regression (C1): a role list kept the rows whose `uniqueName` equalled `connectionData`'s
/// account, so a user whose rows carry `DOMAIN\account` saw none. The host answers the role by the
/// identity id.
#[tokio::test]
async fn a_role_list_is_the_hosts_answer_by_identity_id() {
    let server = MockServer::start().await;
    Mock::given(path("/north/_apis/connectionData"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "authenticatedUser": {
            "id": "u1", "providerDisplayName": "J Smith", "properties": { "Account": { "$value": "jsmith" } }
        }})))
        .mount(&server)
        .await;
    organization_listing("north")
        .and(query_param("searchCriteria.creatorId", "u1"))
        .and(header("authorization", AUTHORIZATION))
        .respond_with(page(&[pull_request("Web", 5, "CONTOSO\\jsmith", "x")]))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &["north"], Some(TOKEN));

    let created = query(PullRequestScope::CreatedByMe);
    let rows = list(&provider, &created).await.expect("created by me");
    assert_eq!(numbers(&rows), [5]);
}

/// The requests of "All": with a token the organization list (the page and the two roles) and
/// `connectionData`, without one the list alone.
#[tokio::test]
async fn the_requests_of_a_list_are_these() {
    for token in [Some(TOKEN), None] {
        let server = MockServer::start().await;
        mount_me(&server, "north").await;
        organization_listing("north")
            .respond_with(Paged { project: "Web", rows: 3 })
            .mount(&server)
            .await;
        let provider = provider(&server, &["north"], token);

        list(&provider, &query(PullRequestScope::Visible)).await.expect("all");
        let requests = server.received_requests().await.unwrap_or_default();
        let mut paths: Vec<String> =
            requests.iter().map(|request| request.url.path().to_owned()).collect();
        paths.sort();
        paths.dedup();
        let expected: &[&str] = match token {
            Some(_) => &["/north/_apis/connectionData", "/north/_apis/git/pullrequests"],
            None => &["/north/_apis/git/pullrequests"],
        };
        assert_eq!(paths, expected, "token {token:?}");
        let lists = received(&server, "/north/_apis/git/pullrequests").await;
        assert_eq!(lists, if token.is_some() { 3 } else { 1 }, "one list request per unit");
    }
}

/// Without a token "All" asks no role, and a role list fails with the token requirement before it
/// sends anything.
#[tokio::test]
async fn an_anonymous_overview_asks_no_role() {
    let server = MockServer::start().await;
    let provider = provider(&server, &["north"], None);

    let all = provider.list_units(&query(PullRequestScope::Visible));
    let units: Vec<String> = all.units.iter().map(|unit| unit.id.to_string()).collect();
    assert_eq!(units, ["org:north:all:open"]);
    let answers = load(&provider, &query(PullRequestScope::CreatedByMe)).await;
    assert_eq!(ids(&answers), ["org:north:created:open"]);
    assert!(answers[0].outcome.is_err(), "a role needs a token");
    assert!(server.received_requests().await.unwrap_or_default().is_empty(), "nothing is sent");
}

/// Regression (the lead's gate observation): the organization route answers an anonymous read
/// with a 302 to the sign-in page, or an HTML page. That is the sign-in state with its way out,
/// never a decode error and never the 404 switch: nothing goes to the repository list, and the
/// next load asks the organization route again.
#[tokio::test]
async fn an_organization_that_needs_sign_in_says_so() {
    let server = MockServer::start().await;
    let sign_in = format!("{}/_signin?realm=dev.azure.com", server.uri());
    Mock::given(path("/north/_apis/git/pullrequests"))
        .respond_with(ResponseTemplate::new(302).insert_header("location", sign_in.as_str()))
        .mount(&server)
        .await;
    Mock::given(path("/south/_apis/git/pullrequests"))
        .respond_with(ResponseTemplate::new(203).set_body_string("<!DOCTYPE html><html></html>"))
        .mount(&server)
        .await;
    Mock::given(path("/_signin"))
        .respond_with(ResponseTemplate::new(200).set_body_string("<html>Sign in</html>"))
        .mount(&server)
        .await;
    mount_projects(&server, "north", &["Web"]).await;
    mount_projects(&server, "south", &["Web"]).await;
    let provider = provider(&server, &["north", "south"], None);

    for _ in 0..2 {
        let answers = load(&provider, &query(PullRequestScope::Visible)).await;
        assert_eq!(ids(&answers), ["org:north:all:open", "org:south:all:open"]);
        for answer in &answers {
            let error = answer.outcome.as_ref().expect_err("the sign-in state");
            assert_eq!(error.status(), Some(401), "{}: {error}", answer.unit);
            assert!(error.to_string().contains("needs a token"), "{}: {error}", answer.unit);
        }
    }
    assert_eq!(received(&server, "/north/_apis/git/pullrequests").await, 2, "asked again");
    assert_eq!(received(&server, "/south/_apis/git/pullrequests").await, 2, "asked again");
    for organization in ["north", "south"] {
        let repositories = format!("/{organization}/_apis/git/repositories");
        assert_eq!(received(&server, &repositories).await, 0, "no 404 switch");
    }
}

/// The user's part of one repository (the Favorites card under a role filter): one request, the
/// repository's own listing with the same `searchCriteria`.
#[tokio::test]
async fn the_users_part_of_one_repository_is_that_repositorys_listing() {
    let server = MockServer::start().await;
    mount_me(&server, "north").await;
    let repository = || {
        Mock::given(method("GET"))
            .and(path("/north/Web/_apis/git/repositories/site/pullrequests"))
            .and(query_param("searchCriteria.status", "active"))
            .and(header("authorization", AUTHORIZATION))
    };
    repository()
        .and(query_param("searchCriteria.creatorId", ME))
        .respond_with(page(&[pull_request("Web", 5, "x", "y")]))
        .expect(1)
        .mount(&server)
        .await;
    repository()
        .and(query_param("searchCriteria.reviewerId", ME))
        .respond_with(page(&[pull_request("Web", 6, "x", "y")]))
        .expect(1)
        .mount(&server)
        .await;
    repository()
        .and(query_param_is_missing("searchCriteria.creatorId"))
        .and(query_param_is_missing("searchCriteria.reviewerId"))
        .respond_with(page(&[]))
        .expect(0)
        .mount(&server)
        .await;
    let provider = provider(&server, &["north"], Some(TOKEN));

    for (role, number) in
        [(PullRequestScope::CreatedByMe, 5), (PullRequestScope::ReviewRequested, 6)]
    {
        let query = ListAsk { repositories: vec!["north/Web/site".to_owned()], ..query(role) };
        let rows = list(&provider, &query).await.expect("the user's part of the repository");
        assert_eq!(numbers(&rows), [number], "{role:?}");
    }
}

/// A row's changed files: the iterations (without their commits), then the latest iteration's
/// changes against the common commit, folders left out. Two requests, no line counts.
#[tokio::test]
async fn diff_stats_count_the_latest_iterations_changed_files() {
    let server = MockServer::start().await;
    let pull_request = "/north/Web/_apis/git/repositories/site/pullrequests/11";
    Mock::given(method("GET"))
        .and(path(format!("{pull_request}/iterations")))
        .and(query_param("includeCommits", "false"))
        .and(header("authorization", AUTHORIZATION))
        .respond_with(page(&[json!({ "id": 1 }), json!({ "id": 3 }), json!({ "id": 2 })]))
        .expect(1)
        .mount(&server)
        .await;
    let entries: Vec<Value> = (1..=4)
        .map(|index| json!({ "changeTrackingId": index, "changeId": index, "item": { "path": format!("/src/f{index}.rs") }, "changeType": "edit" }))
        .chain(std::iter::once(json!({ "changeTrackingId": 9, "changeId": 9, "item": { "path": "/src", "isFolder": true }, "changeType": "add" })))
        .collect();
    Mock::given(method("GET"))
        .and(path(format!("{pull_request}/iterations/3/changes")))
        .and(query_param("$top", "2000"))
        .and(query_param("$skip", "0"))
        .and(query_param_is_missing("$compareTo"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "changeEntries": entries })))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &["north"], Some(TOKEN));

    let stats = provider.diff_stats("north/Web/site", &[11]).await.expect("diff stats");
    assert_eq!(stats, [(11, review_core::DiffStat { lines: None, files: Some(4) })]);
}

/// The policy evaluations name a pull request by its project's GUID: one repository lookup per
/// project finds it and is kept for later row requests.
#[tokio::test]
async fn row_statuses_look_up_the_project_once() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/north/Web/_apis/git/repositories/site"))
        .and(header("authorization", AUTHORIZATION))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({ "id": "repo-guid", "name": "site", "project": { "id": "web-guid", "name": "Web" } }),
        ))
        .expect(1)
        .mount(&server)
        .await;
    for number in [11, 12, 13] {
        Mock::given(method("GET"))
            .and(path("/north/Web/_apis/policy/evaluations"))
            .and(query_param(
                "artifactId",
                format!("vstfs:///CodeReview/CodeReviewId/web-guid/{number}"),
            ))
            .respond_with(page(&[]))
            .expect(1)
            .mount(&server)
            .await;
    }
    let provider = provider(&server, &["north"], Some(TOKEN));

    let first = provider.row_statuses("north/Web/site", &[11]).await;
    let second = provider.row_statuses("north/Web/site", &[12]).await;
    let later = provider.row_statuses("north/Web/site", &[13]).await;

    for (statuses, number) in [(first, 11), (second, 12), (later, 13)] {
        let numbers: Vec<u64> =
            statuses.expect("row statuses").iter().map(|(number, _)| *number).collect();
        assert_eq!(numbers, [number]);
    }
}
