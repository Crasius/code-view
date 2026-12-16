//! Pull request lists: GitBucket's fixed pages of 25, the state and role filters, and the reach
//! that turns the repositories a connection sees into units.

use provider_gitbucket::GitBucketProvider;
use review_core::listing::{ListAsk, UnitAnswer, UnitRequest, UnitRows};
use review_core::setup::ScopeKind;
use review_core::{Provider, ProviderError, PullRequestScope, PullRequestState, StateFilter};
use serde_json::{Value, json};
use wiremock::matchers::query_param;
use wiremock::{Mock, MockServer};

use crate::support::{self, LOGIN, REPO, api, fixture, ok_json, pull, rest, user};

fn ask(scope: PullRequestScope, state: StateFilter, repository: Option<&str>) -> ListAsk {
    ListAsk {
        scope,
        state,
        repository: repository.map(str::to_owned),
        repositories: Vec::new(),
        reviewed_by: None,
    }
}

/// Loads every unit `ask` names and returns their answers.
async fn load(provider: &GitBucketProvider, ask: &ListAsk) -> Vec<UnitAnswer> {
    let requests: Vec<UnitRequest> =
        provider.list_units(ask).units.into_iter().map(UnitRequest::full).collect();
    provider.load_units(&requests).await
}

fn rows(answer: &UnitAnswer) -> &UnitRows {
    answer.outcome.as_ref().expect("the unit answers")
}

/// `count` open pull requests numbered from `first`.
fn page(first: u64, count: u64) -> Value {
    Value::Array(
        (first..first + count).map(|number| pull(number, &format!("sha{number}"))).collect(),
    )
}

/// One page of the repository listing: `page` with the parameters every listing sends.
fn listing(page_number: u32, state: &str) -> wiremock::MockBuilder {
    rest("GET", "/pulls")
        .and(query_param("page", page_number.to_string()))
        .and(query_param("state", state))
        .and(query_param("sort", "updated"))
        .and(query_param("direction", "desc"))
}

/// GitBucket pages by 25 with no total and no links: a full page asks the next one, a short page
/// ends the walk, and the unit is whole.
#[tokio::test]
async fn a_repository_pages_by_25_until_a_short_page() {
    let (server, provider) = support::start().await;
    listing(1, "open").respond_with(ok_json(page(1, 25))).expect(1).mount(&server).await;
    listing(2, "open").respond_with(ok_json(page(26, 3))).expect(1).mount(&server).await;

    let answers =
        load(&provider, &ask(PullRequestScope::Repository, StateFilter::Open, Some(REPO))).await;
    let [answer] = answers.as_slice() else { panic!("one unit: {answers:?}") };
    let rows = rows(answer);
    assert_eq!(rows.rows.len(), 28);
    assert_eq!(rows.truncated, None, "a short page ends the unit");
    let first = &rows.rows[0];
    assert_eq!((first.repository_key.as_str(), first.state), (REPO, PullRequestState::Open));
    assert_eq!(first.author.login.as_deref(), Some(LOGIN));
    assert_eq!(first.labels[0].name, "bug");
    assert_eq!(first.reviewers, [] as [review_core::Reviewer; 0], "GitBucket has none");
}

/// Four full pages are our bound: the unit says it was cut.
#[tokio::test]
async fn a_repository_stops_after_four_full_pages() {
    let (server, provider) = support::start().await;
    for number in 1..=4 {
        let first = u64::from(number - 1) * 25 + 1;
        listing(number, "all").respond_with(ok_json(page(first, 25))).mount(&server).await;
    }
    let answers =
        load(&provider, &ask(PullRequestScope::Repository, StateFilter::All, Some(REPO))).await;
    let rows = rows(&answers[0]);
    assert_eq!(rows.rows.len(), 100);
    assert_eq!(rows.truncated.map(|cut| cut.shown), Some(100));
    let asked = server.received_requests().await.expect("recorded").len();
    assert_eq!(asked, 4, "no fifth page");
}

/// GitBucket has no merged filter: Merged and Closed ask `state=closed` and split by `merged`.
#[tokio::test]
async fn merged_and_closed_split_the_closed_listing() {
    let (server, provider) = support::start().await;
    let mut closed = pull(2, "b");
    closed["state"] = json!("closed");
    listing(1, "closed")
        .respond_with(ok_json(json!([fixture("pull_request_merged"), closed])))
        .mount(&server)
        .await;
    for (state, expected) in [
        (StateFilter::Merged, (1, PullRequestState::Merged)),
        (StateFilter::Closed, (2, PullRequestState::Closed)),
    ] {
        let answers = load(&provider, &ask(PullRequestScope::Repository, state, Some(REPO))).await;
        let listed: Vec<_> =
            rows(&answers[0]).rows.iter().map(|row| (row.number, row.state)).collect();
        assert_eq!(listed, [expected], "{state:?}");
    }
}

/// A role inside a repository filters on the host by the signed-in login: `author` for "Created
/// by me", `assigned` for "Review requested" (GitBucket has no reviewers).
#[tokio::test]
async fn roles_filter_by_the_login() {
    let (server, provider) = support::start().await;
    user(&server).await;
    listing(1, "open")
        .and(query_param("author", "octo"))
        .respond_with(ok_json(page(7, 1)))
        .expect(1)
        .mount(&server)
        .await;
    listing(1, "open")
        .and(query_param("assigned", "octo"))
        .respond_with(ok_json(page(8, 1)))
        .expect(1)
        .mount(&server)
        .await;
    for (scope, number) in
        [(PullRequestScope::CreatedByMe, 7), (PullRequestScope::ReviewRequested, 8)]
    {
        let starred =
            ListAsk { repositories: vec![REPO.to_owned()], ..ask(scope, StateFilter::Open, None) };
        let answers = load(&provider, &starred).await;
        let numbers: Vec<u64> = rows(&answers[0]).rows.iter().map(|row| row.number).collect();
        assert_eq!(numbers, [number], "{scope:?}");
    }
    let asked = server.received_requests().await.expect("recorded");
    let logins = asked.iter().filter(|request| request.url.path().ends_with("/user")).count();
    assert_eq!(logins, 1, "the login is asked once and kept");
}

/// Without chosen owners the overview walks every owner the host names (no route lists a user's
/// collaborations) and reaches, each once and closest first, the user's own repositories, those of
/// the user's groups and other private ones (`root/x`, a collaboration); another owner's public
/// repository is left to the repository search.
#[tokio::test]
async fn the_overview_finds_own_group_and_collaboration_repositories() {
    let (server, provider) = support::start().await;
    user(&server).await;
    let repository = |full_name: &str, private: bool| {
        json!({ "name": full_name.rsplit('/').next(), "full_name": full_name, "private": private,
                "html_url": format!("https://example.com/{full_name}"), "default_branch": "main" })
    };
    api("GET", "/organizations")
        .respond_with(ok_json(json!([{ "login": "acme", "description": "Acme" }])))
        .mount(&server)
        .await;
    api("GET", &format!("/users/{LOGIN}/orgs"))
        .respond_with(ok_json(json!([{ "login": "acme", "description": "Acme" }])))
        .mount(&server)
        .await;
    api("GET", "/users")
        .respond_with(ok_json(json!([{ "id": 1, "login": "root" }, { "id": 2, "login": LOGIN }, { "id": 3, "login": "bob" }])))
        .mount(&server)
        .await;
    let owners = [
        ("octo", json!([repository("octo/tools", true), repository("acme/app", true)])),
        ("acme", json!([repository("acme/app", true), repository("acme/site", false)])),
        ("root", json!([repository("root/x", true), repository("root/demo", false)])),
        ("bob", json!([])),
    ];
    for (owner, repositories) in owners {
        api("GET", &format!("/users/{owner}/repos"))
            .respond_with(ok_json(repositories))
            .mount(&server)
            .await;
    }

    let answers =
        load(&provider, &ask(PullRequestScope::CreatedByMe, StateFilter::Open, None)).await;
    let [answer] = answers.as_slice() else { panic!("the reach alone: {answers:?}") };
    let found: Vec<String> = rows(answer).found.iter().map(|unit| unit.id.to_string()).collect();
    assert_eq!(
        found,
        [
            "found:octo/tools:created:open",
            "found:acme/app:created:open",
            "found:acme/site:created:open",
            "found:root/x:created:open",
        ]
    );
    assert_eq!(rows(answer).rows, [] as [review_core::PullRequestSummary; 0]);

    let listed: Vec<String> = provider
        .list_repositories(Some("x"))
        .await
        .expect("listed")
        .into_iter()
        .map(|repository| repository.key)
        .collect();
    assert_eq!(listed, ["root/x"], "a collaboration is found by name");
    let public = provider.list_repositories(Some("demo")).await.expect("listed");
    assert_eq!(public.len(), 1, "the search finds another owner's public repository too");

    let scopes: Vec<(String, ScopeKind)> = provider
        .discover_scopes()
        .await
        .expect("discovered")
        .into_iter()
        .map(|scope| (scope.key, scope.kind))
        .collect();
    assert_eq!(
        scopes,
        [
            (LOGIN.to_owned(), ScopeKind::Account),
            ("acme".to_owned(), ScopeKind::Organization),
            ("root".to_owned(), ScopeKind::User),
        ],
        "the owner of a collaboration is offered; owners of public repositories only are not"
    );
}

/// A role needs the login, so without a token its unit fails alone and sends nothing.
#[tokio::test]
async fn a_role_without_a_token_fails_without_a_request() {
    let server = MockServer::start().await;
    let provider = support::provider(&server, None, &[]);
    let answers =
        load(&provider, &ask(PullRequestScope::CreatedByMe, StateFilter::Open, None)).await;
    assert!(matches!(answers[0].outcome, Err(ProviderError::Unsupported(_))), "{answers:?}");
    assert!(server.received_requests().await.expect("recorded").is_empty());
    // Chosen owners are listed by their own listing, also anonymously.
    let provider = support::provider(&server, None, &["acme"]);
    Mock::given(wiremock::matchers::path(format!("{}/users/acme/repos", support::API)))
        .respond_with(ok_json(json!([])))
        .expect(1)
        .mount(&server)
        .await;
    let answers = load(&provider, &ask(PullRequestScope::Visible, StateFilter::Open, None)).await;
    assert_eq!(rows(&answers[0]).found, [] as [review_core::listing::ListUnit; 0]);
}
