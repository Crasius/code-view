//! The pull request lists against a mocked Azure DevOps REST API (7.1): an organization's projects
//! through "Repositories - List", then one project unit per project through "Pull Requests - Get
//! Pull Requests By Project" (learn.microsoft.com/rest/api/azure/devops/git/pull-requests/
//! get-pull-requests-by-project), never the organization-level list. `.expect(n)` is verified when
//! the server drops.

use std::collections::HashSet;

use provider_azure::AzureDevOpsProvider;
use review_core::listing::{ListAsk, ListUnit, UnitAnswer, UnitRequest};
use review_core::{Provider, ProviderError, PullRequestScope, PullRequestSummary, StateFilter};
use serde_json::{Value, json};
use wiremock::matchers::{header, method, path, query_param, query_param_is_missing};
use wiremock::{Mock, MockBuilder, MockServer, Request, Respond, ResponseTemplate};

use crate::support::{AUTHORIZATION, TOKEN, provider};

pub(crate) const ME: &str = "me-id";
/// The signed-in user's account, which the rows' `uniqueName` carries.
pub(crate) const ME_LOGIN: &str = "ada@north.example";

/// The overview's list of `scope`, open pull requests.
pub(crate) fn query(scope: PullRequestScope) -> ListAsk {
    ListAsk {
        scope,
        state: StateFilter::Open,
        repository: None,
        repositories: Vec::new(),
        window: None,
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

/// The rows `ask` shows: every unit's, kept by the list's rule, one per pull request; or the
/// first failure.
pub(crate) async fn list(
    provider: &AzureDevOpsProvider,
    ask: &ListAsk,
) -> Result<Vec<PullRequestSummary>, ProviderError> {
    let keep = provider.list_units(ask).keep;
    let mut rows: Vec<PullRequestSummary> = Vec::new();
    for answer in load(provider, ask).await {
        for row in answer.outcome?.rows {
            if keep.keeps(&row) && !rows.iter().any(|known| known.number == row.number) {
                rows.push(row);
            }
        }
    }
    Ok(rows)
}

pub(crate) fn numbers(rows: &[PullRequestSummary]) -> Vec<u64> {
    rows.iter().map(|row| row.number).collect()
}

/// "Repositories - List" of `organization` (`GET {organization}/_apis/git/repositories`): the
/// repository `site` in each project of `projects`.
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

/// `connectionData` of `organization`: the user [`ME`] with the account [`ME_LOGIN`].
pub(crate) async fn mount_me(server: &MockServer, organization: &str) {
    Mock::given(method("GET"))
        .and(path(format!("/{organization}/_apis/connectionData")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "authenticatedUser": {
            "id": ME, "providerDisplayName": "Ada", "properties": { "Account": { "$value": ME_LOGIN } }
        }})))
        .mount(server)
        .await;
}

/// The project-level list of `project`, active pull requests, signed in.
pub(crate) fn project_listing(organization: &str, project: &str) -> MockBuilder {
    Mock::given(method("GET"))
        .and(path(format!("/{organization}/{project}/_apis/git/pullrequests")))
        .and(query_param("api-version", "7.1"))
        .and(query_param("searchCriteria.status", "active"))
        .and(header("authorization", AUTHORIZATION))
}

/// An active pull request of `{project}/{repository}` by `author` (a `uniqueName`), asking
/// `reviewer`.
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
            .map(|id| pull_request(self.project, id, "grace@north.example", "linus@north.example"))
            .collect();
        page(&rows)
    }
}

/// The projects of an organization are its units: one project-level list each, read once per
/// load with `$top=100` and no `$skip` walk; the rows come with their votes.
#[tokio::test]
async fn a_project_is_asked_once_for_its_newest_hundred() {
    let server = MockServer::start().await;
    mount_projects(&server, "north", &["Web", "Api"]).await;
    project_listing("north", "Web")
        .and(query_param("$top", "100"))
        .and(query_param("$skip", "0"))
        .and(query_param_is_missing("searchCriteria.creatorId"))
        .respond_with(Paged { project: "Web", rows: 250 })
        .expect(1)
        .mount(&server)
        .await;
    project_listing("north", "Api")
        .respond_with(page(&[pull_request("Api", 7, "grace@north.example", ME_LOGIN)]))
        .expect(1)
        .mount(&server)
        .await;
    mount_me(&server, "north").await;
    let provider = provider(&server, &["north"], Some(TOKEN));

    let answers = load(&provider, &query(PullRequestScope::Visible)).await;
    let units: Vec<String> = answers.iter().map(|answer| answer.unit.to_string()).collect();
    assert_eq!(units, ["projects:north:open", "project:north/Web:open", "project:north/Api:open"]);
    let web = answers[1].outcome.as_ref().expect("Web answers");
    assert_eq!(web.rows.len(), 100, "one page");
    assert_eq!(web.rows[0].number, 250, "the newest first");
    let api = answers[2].outcome.as_ref().expect("Api answers");
    assert_eq!(numbers(&api.rows), [7]);
    assert_eq!(api.rows[0].reviewers.len(), 1, "votes come with the listing");
}

/// A project whose page came back full says so: the host names no total, so a full page is the
/// sign of more; a short page is the whole project.
#[tokio::test]
async fn a_project_over_its_row_limit_says_truncated() {
    let server = MockServer::start().await;
    mount_projects(&server, "north", &["Web", "Api"]).await;
    project_listing("north", "Web")
        .respond_with(Paged { project: "Web", rows: 101 })
        .mount(&server)
        .await;
    project_listing("north", "Api")
        .respond_with(Paged { project: "Api", rows: 99 })
        .mount(&server)
        .await;
    let provider = provider(&server, &["north"], Some(TOKEN));

    let answers = load(&provider, &query(PullRequestScope::Visible)).await;
    let truncated: Vec<_> = answers[1..]
        .iter()
        .map(|answer| answer.outcome.as_ref().expect("answers").truncated)
        .collect();
    assert_eq!(
        truncated,
        [Some(review_core::listing::Truncated { shown: 100, total: None }), None],
        "Web is cut at 100, Api is whole"
    );
}

/// With the login known, "Created by me" and "Review requested" keep their rows of the project
/// units "All" loads: a role switch asks no role of the host.
#[tokio::test]
async fn roles_are_derived_from_a_complete_project() {
    let server = MockServer::start().await;
    mount_projects(&server, "north", &["Web"]).await;
    mount_me(&server, "north").await;
    project_listing("north", "Web")
        .and(query_param_is_missing("searchCriteria.creatorId"))
        .and(query_param_is_missing("searchCriteria.reviewerId"))
        .respond_with(page(&[
            pull_request("Web", 3, ME_LOGIN, "linus@north.example"),
            pull_request("Web", 2, "grace@north.example", ME_LOGIN),
            pull_request("Web", 1, "grace@north.example", "linus@north.example"),
        ]))
        .expect(3)
        .mount(&server)
        .await;
    let provider = provider(&server, &["north"], Some(TOKEN));

    let all = list(&provider, &query(PullRequestScope::Visible)).await.expect("all");
    assert_eq!(numbers(&all), [3, 2, 1]);
    let created = query(PullRequestScope::CreatedByMe);
    assert_eq!(
        provider.list_units(&created).keep,
        review_core::listing::Keep::AuthoredBy(ME_LOGIN.to_owned())
    );
    let mine = list(&provider, &created).await.expect("created by me");
    assert_eq!(numbers(&mine), [3]);
    let review = list(&provider, &query(PullRequestScope::ReviewRequested)).await.expect("review");
    assert_eq!(numbers(&review), [2]);
}

/// A project cut at its page asks the host for the user's part of it: "Created by me" by
/// `creatorId`, "Review requested" by `reviewerId`, beside the shared project unit.
#[tokio::test]
async fn a_truncated_project_asks_the_role_by_creator_and_reviewer() {
    let server = MockServer::start().await;
    mount_projects(&server, "north", &["Web"]).await;
    mount_me(&server, "north").await;
    project_listing("north", "Web")
        .and(query_param("searchCriteria.creatorId", ME))
        .respond_with(page(&[pull_request("Web", 900, ME_LOGIN, "x")]))
        .expect(1)
        .mount(&server)
        .await;
    project_listing("north", "Web")
        .and(query_param("searchCriteria.reviewerId", ME))
        .respond_with(page(&[pull_request("Web", 901, "x", ME_LOGIN)]))
        .expect(1)
        .mount(&server)
        .await;
    project_listing("north", "Web")
        .and(query_param_is_missing("searchCriteria.creatorId"))
        .and(query_param_is_missing("searchCriteria.reviewerId"))
        .respond_with(Paged { project: "Web", rows: 300 })
        .mount(&server)
        .await;
    let provider = provider(&server, &["north"], Some(TOKEN));

    let all = load(&provider, &query(PullRequestScope::Visible)).await;
    assert!(all[1].outcome.as_ref().is_ok_and(|rows| rows.truncated.is_some()), "Web is cut");
    let created = query(PullRequestScope::CreatedByMe);
    let keep = provider.list_units(&created).keep;
    let answers = load(&provider, &created).await;
    let units: Vec<String> = answers.iter().map(|answer| answer.unit.to_string()).collect();
    assert_eq!(
        units,
        ["projects:north:created:open", "project:north/Web:open", "project:north/Web:created:open"]
    );
    let mine: Vec<PullRequestSummary> = answers
        .into_iter()
        .flat_map(|answer| answer.outcome.expect("answers").rows)
        .filter(|row| keep.keeps(row))
        .collect();
    assert_eq!(numbers(&mine), [900], "the role unit's row; the cut page holds none of mine");
    let review = list(&provider, &query(PullRequestScope::ReviewRequested)).await.expect("review");
    assert_eq!(numbers(&review), [901]);
}

/// Without a known login (no account in `connectionData`) a role asks the host in each project.
#[tokio::test]
async fn an_unknown_login_asks_the_role_in_each_project() {
    let server = MockServer::start().await;
    mount_projects(&server, "north", &["Web", "Api"]).await;
    Mock::given(method("GET"))
        .and(path("/north/_apis/connectionData"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({ "authenticatedUser": { "id": ME, "providerDisplayName": "Me" } }),
        ))
        .expect(1)
        .mount(&server)
        .await;
    for project in ["Web", "Api"] {
        project_listing("north", project)
            .and(query_param("searchCriteria.creatorId", ME))
            .respond_with(page(&[pull_request(project, 5, "x", "y")]))
            .expect(1)
            .mount(&server)
            .await;
    }
    let provider = provider(&server, &["north"], Some(TOKEN));

    let created = query(PullRequestScope::CreatedByMe);
    assert_eq!(provider.list_units(&created).keep, review_core::listing::Keep::All);
    let answers = load(&provider, &created).await;
    let units: Vec<String> = answers.iter().map(|answer| answer.unit.to_string()).collect();
    assert_eq!(
        units,
        [
            "projects:north:created:each:open",
            "project:north/Web:created:open",
            "project:north/Api:created:open"
        ]
    );
    assert!(answers.iter().all(|answer| answer.outcome.is_ok()));
}

/// The user's part of one repository (the Favorites card under a role filter) while the login is
/// unknown: the repository's own listing with the same `searchCriteria`, not the organization's.
#[tokio::test]
async fn the_users_part_of_one_repository_is_that_repositorys_listing() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/north/_apis/connectionData"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({ "authenticatedUser": { "id": ME, "providerDisplayName": "Me" } }),
        ))
        .expect(1)
        .mount(&server)
        .await;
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
    let provider = provider(&server, &["north"], Some(TOKEN));

    for (role, number) in
        [(PullRequestScope::CreatedByMe, 5), (PullRequestScope::ReviewRequested, 6)]
    {
        let query = ListAsk { repository: Some("north/Web/site".to_owned()), ..query(role) };
        let rows = list(&provider, &query).await.expect("the user's part of the repository");
        assert_eq!(numbers(&rows), [number], "{role:?}");
    }
}

/// Every list, every role, a repository and a favorite: nothing goes to the organization-level
/// `{org}/_apis/git/pullrequests`, which is not documented (the mock fails it).
#[tokio::test]
async fn no_request_goes_to_the_organisation_level_list() {
    let server = MockServer::start().await;
    Mock::given(path("/north/_apis/git/pullrequests"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&server)
        .await;
    mount_projects(&server, "north", &["Web"]).await;
    mount_me(&server, "north").await;
    project_listing("north", "Web").respond_with(page(&[])).mount(&server).await;
    Mock::given(path("/north/Web/_apis/git/repositories/site/pullrequests"))
        .respond_with(page(&[]))
        .mount(&server)
        .await;
    let provider = provider(&server, &["north"], Some(TOKEN));

    let repository = Some("north/Web/site".to_owned());
    let favorites = vec!["north/Web/site".to_owned()];
    let mut asks = Vec::new();
    for scope in [
        PullRequestScope::Visible,
        PullRequestScope::CreatedByMe,
        PullRequestScope::ReviewRequested,
    ] {
        asks.push(query(scope));
        asks.push(ListAsk { repository: repository.clone(), ..query(scope) });
        asks.push(ListAsk { repositories: favorites.clone(), ..query(scope) });
    }
    asks.push(ListAsk { repository, ..query(PullRequestScope::Repository) });
    for ask in &asks {
        list(&provider, ask).await.unwrap_or_else(|error| panic!("{ask:?}: {error}"));
    }
    let requests = server.received_requests().await.unwrap_or_default();
    assert!(
        requests.iter().all(|request| request.url.path() != "/north/_apis/git/pullrequests"),
        "no organization-level list"
    );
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
