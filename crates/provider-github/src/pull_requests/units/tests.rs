//! The list units of the GitHub provider against a mock GitHub Enterprise host: the role searches
//! (`involves:@me`, `review-requested:@me`), the reach lookup, one search per owner and one REST
//! list per repository, each answered on its own. `.expect(n)` is verified when the server drops.
//! They sit inside the crate, where the test build leaves out the owner searches' spacing, so no
//! test waits for it (`client::OWNER_SEARCH_SPACING`).

use std::time::Duration;

use review_core::listing::{
    Keep, ListAsk, ListUnit, Truncated, UnitAnswer, UnitId, UnitKind, UnitRequest, UnitRows, Window,
};
use review_core::{
    CheckState, Connection, DiffStat, Provider, ProviderError, ProviderKind, PullRequestScope,
    PullRequestSummary, ReviewVote, StateFilter, http,
};
use serde_json::{Value, json};
use wiremock::matchers::{
    body_string_contains, header, method, path, query_param, query_param_is_missing,
};
use wiremock::{Mock, MockBuilder, MockServer, Request, Respond, ResponseTemplate};

use super::{Role, Spec};
use crate::GitHubProvider;

const TOKEN: &str = "test-token";

/// A connection to the mock host `server` as a GitHub Enterprise Server.
fn mock_connection(server: &MockServer, token: Option<&str>) -> Connection {
    Connection {
        id: "mock".to_owned(),
        name: "Mock GitHub Enterprise".to_owned(),
        kind: ProviderKind::GitHub,
        base_url: server.uri(),
        organizations: Vec::new(),
        token: token.map(str::to_owned),
    }
}

/// The provider on the app's HTTP client. review-core keeps rate-limit pauses per origin for the
/// whole process, and wiremock hands a finished test's port out again: the origin starts unpaused.
fn provider_for(connection: Connection) -> GitHubProvider {
    http::resume(&connection.base_url);
    GitHubProvider::new(connection, http::build_client())
}

fn ok_json(body: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(body)
}

/// `tests/fixtures/{name}.json`.
fn fixture(name: &str) -> Value {
    let file = format!("{}/tests/fixtures/{name}.json", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(file).expect("the fixture file reads");
    serde_json::from_str(&text).expect("the fixture is JSON")
}

fn provider(server: &MockServer, organizations: &[&str], token: Option<&str>) -> GitHubProvider {
    let mut connection = mock_connection(server, token);
    connection.organizations = organizations.iter().map(|owner| (*owner).to_owned()).collect();
    provider_for(connection)
}

#[test]
fn unit_ids_name_their_request() {
    let open = StateFilter::Open;
    let specs = [
        Spec::Mine { role: Role::Involved, state: open },
        Spec::Mine { role: Role::Review, state: StateFilter::Merged },
        Spec::Reach { state: open },
        Spec::Owner { name: "acme".into(), state: StateFilter::All },
        Spec::Repository { key: "acme/site".into(), state: StateFilter::Closed },
        Spec::RepositoryRole {
            key: "acme/site".into(),
            role: PullRequestScope::CreatedByMe,
            state: open,
        },
    ];
    let ids: Vec<String> = specs.iter().map(|spec| spec.id().to_string()).collect();
    assert_eq!(
        ids,
        [
            "mine:involved:open",
            "mine:review:merged",
            "reach:open",
            "owner:acme:all",
            "repo:acme/site:closed",
            format!("repo:acme/site:{}:open", PullRequestScope::CreatedByMe.name()).as_str(),
        ]
    );
    for spec in specs {
        assert_eq!(Spec::parse(&spec.id()), Some(spec));
    }
    for unknown in ["all:visible:open", "reach", "owner::open", "mine:nobody:open"] {
        assert_eq!(Spec::parse(&UnitId::new(unknown)), None, "{unknown}");
    }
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

/// `role`'s part of the open pull requests of `repository`, as a repository's list asks it.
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

/// The unit `id` among the units of `ask`.
fn unit(provider: &GitHubProvider, ask: &ListAsk, id: &str) -> ListUnit {
    let units = provider.list_units(ask).units;
    let named = units.iter().position(|unit| unit.id.as_str() == id);
    assert!(named.is_some(), "{id} is one of {:?}", ids(&units));
    units[named.unwrap_or_default()].clone()
}

/// The answer of `request` alone.
async fn answer(
    provider: &GitHubProvider,
    request: UnitRequest,
) -> Result<UnitRows, ProviderError> {
    let mut answers = provider.load_units(&[request]).await;
    assert_eq!(answers.len(), 1, "{answers:?}");
    answers.remove(0).outcome
}

fn ids(units: &[ListUnit]) -> Vec<&str> {
    units.iter().map(|unit| unit.id.as_str()).collect()
}

fn numbers(rows: &[PullRequestSummary]) -> Vec<u64> {
    rows.iter().map(|row| row.number).collect()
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

fn results(nodes: &[Value]) -> ResponseTemplate {
    page_of(nodes, false)
}

fn page_of(nodes: &[Value], has_next: bool) -> ResponseTemplate {
    ok_json(json!({
        "data": { "search": { "pageInfo": { "hasNextPage": has_next, "endCursor": "c" }, "nodes": nodes } }
    }))
}

/// A search page of `nodes` from `matched` results in all (`issueCount`).
fn counted_page(nodes: &[Value], has_next: bool, matched: u64) -> ResponseTemplate {
    ok_json(json!({
        "data": { "search": { "issueCount": matched,
            "pageInfo": { "hasNextPage": has_next, "endCursor": "c" }, "nodes": nodes } }
    }))
}

/// 100 search nodes of `acme/app`, numbered from `first`.
fn hundred_nodes(first: u64) -> Vec<Value> {
    (first..first + 100)
        .map(|number| node("acme/app", number, "2026-10-01T10:00:00Z", None))
        .collect()
}

/// The `page` query parameter of `request`; 1 without one.
fn page_number(request: &Request) -> u64 {
    request
        .url
        .query_pairs()
        .find(|(name, _)| name == "page")
        .and_then(|(_, value)| value.parse::<u64>().ok())
        .unwrap_or(1)
}

/// The signed-in user `mona`, asked for once.
async fn mount_user(server: &MockServer) {
    Mock::given(method("GET"))
        .and(path("/api/v3/user"))
        .respond_with(ok_json(json!({ "id": 1, "login": "mona" })))
        .expect(1)
        .mount(server)
        .await;
}

/// `mona` and her organizations (`organizations` answers `/user/orgs`), each asked for once.
async fn mount_reach(server: &MockServer, organizations: ResponseTemplate) {
    mount_user(server).await;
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

const INVOLVED: &str = r#""q":"is:pr is:open involves:@me sort:updated""#;
const REVIEW: &str = r#""q":"is:pr is:open review-requested:@me sort:updated""#;

/// Regression (github-overview-serial-monolithic): the owner lookup and every search ran one
/// after the other and answered as one. The role searches need nothing before them: they are
/// answered while the reach and the owner searches still wait at the host.
#[tokio::test]
async fn own_rows_arrive_after_one_round_trip() {
    let server = MockServer::start().await;
    let held = |body: Value| ok_json(body).set_delay(Duration::from_secs(60));
    Mock::given(method("GET"))
        .and(path("/api/v3/user"))
        .respond_with(held(json!({ "id": 1, "login": "mona" })))
        .mount(&server)
        .await;
    graphql(r#""q":"is:pr is:open org:acme sort:updated""#)
        .respond_with(held(json!({ "data": null })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v3/users/acme"))
        .respond_with(ok_json(json!({ "login": "acme", "type": "Organization" })))
        .mount(&server)
        .await;
    graphql(INVOLVED)
        .respond_with(results(&[node("acme/app", 5, "2026-10-01T10:00:00Z", None)]))
        .expect(1)
        .mount(&server)
        .await;
    graphql(REVIEW)
        .respond_with(results(&[node("acme/app", 6, "2026-10-01T10:00:00Z", None)]))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &["acme"], Some(TOKEN));
    let all = query(PullRequestScope::Visible);
    assert_eq!(
        ids(&provider.list_units(&all).units),
        ["mine:involved:open", "mine:review:open", "reach:open", "owner:acme:open"]
    );
    let request = |id: &str| UnitRequest::full(unit(&provider, &all, id));
    let reach = tokio::spawn({
        let provider = provider_for(mock_connection(&server, Some(TOKEN)));
        let request = request("reach:open");
        async move { provider.load_units(&[request]).await }
    });
    let owner_provider = provider_with_owner(&server);
    let owner_request = request("owner:acme:open");
    let owner = tokio::spawn(async move { owner_provider.load_units(&[owner_request]).await });

    let roles = [request("mine:involved:open"), request("mine:review:open")];
    let answers = tokio::time::timeout(Duration::from_secs(10), provider.load_units(&roles))
        .await
        .expect("the role searches wait for nothing else");
    let rows: Vec<Vec<u64>> = answers
        .iter()
        .map(|answer| numbers(&answer.outcome.as_ref().expect("own rows").rows))
        .collect();
    assert_eq!(rows, [vec![5], vec![6]]);
    assert!(!reach.is_finished() && !owner.is_finished(), "the others are still at the host");
    reach.abort();
    owner.abort();
}

/// A second provider on the host whose connection chose the owner `acme`.
fn provider_with_owner(server: &MockServer) -> GitHubProvider {
    provider(server, &["acme"], Some(TOKEN))
}

/// Regression (one-failing-unit-fails-card): one search error failed the whole overview. Each
/// owner answers alone.
#[tokio::test]
async fn one_failing_owner_keeps_the_others() {
    let server = MockServer::start().await;
    mount_organization(&server, "acme").await;
    mount_organization(&server, "broken").await;
    graphql(r#""q":"is:pr is:open org:acme sort:updated""#)
        .respond_with(results(&[node("acme/app", 12, "2026-10-02T10:00:00Z", Some("SUCCESS"))]))
        .expect(1)
        .mount(&server)
        .await;
    graphql(r#""q":"is:pr is:open org:broken sort:updated""#)
        .respond_with(ResponseTemplate::new(500))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &["acme", "broken"], Some(TOKEN));
    let all = query(PullRequestScope::Visible);
    let owners = ["owner:acme:open", "owner:broken:open"]
        .map(|id| UnitRequest::full(unit(&provider, &all, id)));

    let answers = provider.load_units(&owners).await;
    let acme = answers[0].outcome.as_ref().expect("acme answers");
    assert_eq!(numbers(&acme.rows), [12]);
    let broken = answers[1].outcome.as_ref().expect_err("broken fails");
    assert_eq!(broken.status(), Some(500));
}

/// Regression: while an organization was blocked by single sign-on, every refresh asked
/// `GET /user`, `GET /user/orgs` and `GET /organizations/{id}` again. The reach is reused, and the
/// blocked organization's own unit says what hides it.
#[tokio::test]
async fn an_sso_blocked_org_does_not_repeat_the_owner_lookup_each_refresh() {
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
    graphql_as(CLI_TOKEN, r#""q":"is:pr is:open org:secure-corp sort:updated""#)
        .respond_with(ResponseTemplate::new(200).insert_header("x-github-sso", partial).set_body_json(json!({
            "data": { "search": { "pageInfo": { "hasNextPage": false, "endCursor": null }, "nodes": [null] } },
            "errors": [{ "type": "FORBIDDEN", "path": ["search", "nodes", 0],
                "message": "Resource protected by organization SAML enforcement. You must grant your OAuth token access to this organization." }]
        })))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &[], Some(CLI_TOKEN));
    let all = query(PullRequestScope::Visible);
    let reach = || UnitRequest::full(unit(&provider, &all, "reach:open"));

    for refresh in 0..3 {
        let found = answer(&provider, reach()).await.expect("the reach answers");
        assert!(found.rows.is_empty() && found.access.is_none(), "refresh {refresh}");
        assert_eq!(
            ids(&found.found),
            ["owner:mona:open", "owner:acme:open", "owner:secure-corp:open"],
            "refresh {refresh}"
        );
        assert!(found.found.iter().all(|owner| owner.kind == UnitKind::Owner));
    }
    let blocked = answer(&provider, reach()).await.expect("found").found[2].clone();
    let hidden = answer(&provider, UnitRequest::full(blocked)).await.expect("an answer");
    assert_eq!(hidden.rows, []);
    let problem = hidden.access.expect("the organization's access problem");
    assert!(problem.title.contains("secure-corp"), "{}", problem.title);
    assert!(problem.fix.contains("gh auth refresh"), "{}", problem.fix);
    assert_eq!(problem.actions[0].label, "Authorize for secure-corp");
    assert_eq!(problem.actions[0].url, format!("{}/orgs/secure-corp/sso", server.uri()));
}

/// Regression (truncate-100-by-creation): the overview kept the 100 newest created rows, so a
/// pull request opened long ago with new activity fell out. The searches ask the most recently
/// updated first and keep every row up to their limit; a repository lists by update too.
#[tokio::test]
async fn an_old_pull_request_with_new_activity_is_listed() {
    let server = MockServer::start().await;
    let mut old = node("acme/app", 3, "2019-01-01T10:00:00Z", None);
    old["updatedAt"] = json!("2026-11-30T10:00:00Z");
    let newer: Vec<Value> =
        (100..=250).map(|number| node("acme/app", number, "2026-11-01T10:00:00Z", None)).collect();
    let first_page: Vec<Value> = std::iter::once(old).chain(newer[..99].iter().cloned()).collect();
    graphql(INVOLVED)
        .and(body_string_contains(r#""cursor":null"#))
        .respond_with(page_of(&first_page, true))
        .expect(1)
        .mount(&server)
        .await;
    graphql(INVOLVED)
        .and(body_string_contains(r#""cursor":"c""#))
        .respond_with(results(&newer[99..]))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v3/repos/acme/app/pulls"))
        .and(query_param("sort", "updated"))
        .and(query_param("direction", "desc"))
        .and(query_param("per_page", "100"))
        .and(query_param("state", "open"))
        .respond_with(ok_json(json!([fixture("pull_request")])))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &[], None);
    let mine = provider_with_token(&server);
    let all = query(PullRequestScope::Visible);

    let involved = answer(&mine, UnitRequest::full(unit(&mine, &all, "mine:involved:open")))
        .await
        .expect("the role search");
    assert_eq!(involved.rows.len(), 152, "every row, not the newest 100 by creation");
    assert_eq!(involved.rows[0].number, 3, "the most recent activity first");
    assert_eq!(involved.truncated, None);
    let rows = list(&provider, &in_repository("acme/app", PullRequestScope::Repository))
        .await
        .expect("the repository by update");
    assert_eq!(numbers(&rows), [1234]);
}

fn provider_with_token(server: &MockServer) -> GitHubProvider {
    provider(server, &[], Some(TOKEN))
}

/// A unit that reaches its row limit says so: the role search stops at the search maximum of
/// 1,000 rows. The host may name no next page there although more matched; its `issueCount`
/// tells, and becomes the total.
#[tokio::test]
async fn a_unit_over_its_row_limit_says_truncated() {
    let server = MockServer::start().await;
    let nodes = hundred_nodes(1);
    graphql(REVIEW)
        .respond_with(counted_page(&nodes, true, 1500))
        .up_to_n_times(9)
        .with_priority(1)
        .expect(9)
        .mount(&server)
        .await;
    graphql(REVIEW).respond_with(counted_page(&nodes, false, 1500)).expect(1).mount(&server).await;
    let provider = provider(&server, &[], Some(TOKEN));
    let ask = query(PullRequestScope::ReviewRequested);
    assert_eq!(ids(&provider.list_units(&ask).units), ["mine:review:open"]);

    let rows = answer(&provider, UnitRequest::full(unit(&provider, &ask, "mine:review:open")))
        .await
        .expect("the review requests");
    assert_eq!(rows.rows.len(), 1000);
    assert_eq!(rows.truncated, Some(Truncated { shown: 1000, total: Some(1500) }));
}

/// An owner unit stops at its own limit of 300 rows and says so.
#[tokio::test]
async fn an_owner_over_its_row_limit_says_truncated() {
    let server = MockServer::start().await;
    mount_organization(&server, "acme").await;
    graphql(r#""q":"is:pr is:open org:acme sort:updated""#)
        .respond_with(counted_page(&hundred_nodes(1), true, 400))
        .expect(3)
        .mount(&server)
        .await;
    let provider = provider(&server, &["acme"], Some(TOKEN));
    let acme = unit(&provider, &query(PullRequestScope::Visible), "owner:acme:open");

    let rows = answer(&provider, UnitRequest::full(acme)).await.expect("acme");
    assert_eq!(rows.rows.len(), 300);
    assert_eq!(rows.truncated, Some(Truncated { shown: 300, total: Some(400) }));
}

/// `GET /repos/contoso/app/pulls` with 1,100 open pull requests: page `n` lists 100 of them and
/// names page `n + 1` up to the eleventh.
struct BusyRepository(String);

impl Respond for BusyRepository {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let page = page_number(request);
        let rows: Vec<Value> = (1..=100)
            .map(|index| {
                let mut row = fixture("pull_request");
                row["number"] = json!((page - 1) * 100 + index);
                row
            })
            .collect();
        let answer = ok_json(Value::Array(rows));
        if page == 11 {
            return answer;
        }
        let next = format!(
            "<{}/api/v3/repos/contoso/app/pulls?state=open&sort=updated&direction=desc&per_page=100&page={}>; rel=\"next\"",
            self.0,
            page + 1
        );
        answer.insert_header("link", next.as_str())
    }
}

/// A repository unit stops at its limit of 1,000 rows and says so. Only its first page, the rows a
/// card shows first, has its statuses asked with the listing: four batches of 25, not forty.
#[tokio::test]
async fn a_repository_over_its_row_limit_says_truncated_and_asks_one_pages_statuses() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v3/repos/contoso/app/pulls"))
        .respond_with(BusyRepository(server.uri()))
        .expect(10)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/graphql"))
        .and(body_string_contains(": pullRequest(number: "))
        .respond_with(ok_json(json!({ "data": { "repository": {} } })))
        .expect(4)
        .mount(&server)
        .await;
    let provider = provider_with_token(&server);
    let repository = in_repository("contoso/app", PullRequestScope::Repository);
    let busy = unit(&provider, &repository, "repo:contoso/app:open");

    let rows = answer(&provider, UnitRequest::full(busy)).await.expect("the repository");
    assert_eq!(rows.rows.len(), 1000);
    assert_eq!(rows.truncated, Some(Truncated { shown: 1000, total: None }));
}

/// Regression (gateway-timeout-ladder-relearned): a search page that ran out of time behind
/// GitHub's gateway was halved again on every load. The size that passed goes back with the
/// answer, and the unit's next load starts there.
#[tokio::test]
async fn a_page_size_learned_from_a_504_is_kept_for_the_unit() {
    let server = MockServer::start().await;
    let timed_out = || {
        ResponseTemplate::new(504).set_body_string(
            "<html>\r\n<head><title>504 Gateway Time-out</title></head>\r\n<body>nginx</body>\r\n</html>",
        )
    };
    graphql(REVIEW)
        .and(body_string_contains(r#""first":100"#))
        .respond_with(timed_out())
        .expect(1)
        .mount(&server)
        .await;
    graphql(REVIEW)
        .and(body_string_contains(r#""first":50"#))
        .respond_with(results(&[node("acme/app", 5, "2026-10-01T10:00:00Z", None)]))
        .expect(2)
        .mount(&server)
        .await;
    let provider = provider(&server, &[], Some(TOKEN));
    let review = unit(&provider, &query(PullRequestScope::ReviewRequested), "mine:review:open");

    let first = answer(&provider, UnitRequest::full(review.clone())).await.expect("50 passed");
    assert_eq!(numbers(&first.rows), [5]);
    assert_eq!(first.page_size, Some(50));
    let again = UnitRequest { page_size: first.page_size, ..UnitRequest::full(review) };
    let second = answer(&provider, again).await.expect("starts at 50");
    assert_eq!((numbers(&second.rows), second.page_size), (vec![5], Some(50)));
    server.verify().await;

    server.reset().await;
    graphql(REVIEW).respond_with(timed_out()).expect(4).mount(&server).await;
    let review = unit(&provider, &query(PullRequestScope::ReviewRequested), "mine:review:open");
    let error = answer(&provider, UnitRequest::full(review)).await.expect_err("every size");
    assert_eq!(error.to_string(), "504 Gateway Time-out (504 from /api/graphql)");
}

/// Each page of a repository's list is revalidated on its own: page 1 answered 304 brings its
/// cached rows, and a pull request closed on page 2 leaves the list.
#[tokio::test]
async fn a_close_on_page_two_leaves_the_list_although_page_one_is_304() {
    let server = MockServer::start().await;
    let row = |number: u64| {
        let mut row = fixture("pull_request");
        row["number"] = json!(number);
        row
    };
    let pulls = || Mock::given(method("GET")).and(path("/api/v3/repos/acme/app/pulls"));
    let next = format!(
        "<{}/api/v3/repos/acme/app/pulls?state=open&sort=updated&direction=desc&per_page=100&page=2>; rel=\"next\"",
        server.uri()
    );
    pulls()
        .and(query_param_is_missing("page"))
        .and(header("if-none-match", "\"p1\""))
        .respond_with(ResponseTemplate::new(304).insert_header("etag", "\"p1\""))
        .expect(1)
        .with_priority(1)
        .mount(&server)
        .await;
    pulls()
        .and(query_param_is_missing("page"))
        .respond_with(
            ok_json(json!([row(1), row(2)]))
                .insert_header("etag", "\"p1\"")
                .insert_header("link", next.as_str()),
        )
        .expect(1)
        .mount(&server)
        .await;
    pulls()
        .and(query_param("page", "2"))
        .respond_with(ok_json(json!([row(3)])).insert_header("etag", "\"p2\""))
        .up_to_n_times(1)
        .with_priority(1)
        .expect(1)
        .mount(&server)
        .await;
    pulls()
        .and(query_param("page", "2"))
        .respond_with(ok_json(json!([])).insert_header("etag", "\"p2-closed\""))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &[], None);
    let repository = in_repository("acme/app", PullRequestScope::Repository);

    let first = list(&provider, &repository).await.expect("both pages");
    assert_eq!(numbers(&first), [1, 2, 3]);
    let second = list(&provider, &repository).await.expect("page 1 unchanged, page 2 not");
    assert_eq!(numbers(&second), [1, 2], "the closed pull request left");
}

/// Regression: only the first page of `/user/orgs` was read, so an account in more than 100
/// organizations lost the others.
#[tokio::test]
async fn user_orgs_are_read_to_the_last_page() {
    let server = MockServer::start().await;
    mount_user(&server).await;
    let next = format!("<{}/api/v3/user/orgs?per_page=100&page=2>; rel=\"next\"", server.uri());
    Mock::given(method("GET"))
        .and(path("/api/v3/user/orgs"))
        .and(query_param_is_missing("page"))
        .respond_with(ok_json(json!([{ "login": "acme" }])).insert_header("link", next.as_str()))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v3/user/orgs"))
        .and(query_param("page", "2"))
        .respond_with(ok_json(json!([{ "login": "tools" }])))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &[], Some(TOKEN));
    let reach = unit(&provider, &query(PullRequestScope::Visible), "reach:open");

    let found = answer(&provider, UnitRequest::full(reach)).await.expect("the reach");
    assert_eq!(ids(&found.found), ["owner:mona:open", "owner:acme:open", "owner:tools:open"]);
}

/// `GET /user/orgs` that names a next page on every page: page `n` lists `org-n`.
struct EndlessOrganizations(String);

impl Respond for EndlessOrganizations {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let page = page_number(request);
        let next =
            format!("<{}/api/v3/user/orgs?per_page=100&page={}>; rel=\"next\"", self.0, page + 1);
        ok_json(json!([{ "login": format!("org-{page}") }])).insert_header("link", next.as_str())
    }
}

/// Regression: a host that names a next page on every page of `/user/orgs` held the reach lookup
/// forever. It stops after 50 pages with the organizations read so far.
#[tokio::test]
async fn user_orgs_stop_at_their_page_bound() {
    let server = MockServer::start().await;
    mount_user(&server).await;
    Mock::given(method("GET"))
        .and(path("/api/v3/user/orgs"))
        .respond_with(EndlessOrganizations(server.uri()))
        .expect(50)
        .mount(&server)
        .await;
    let provider = provider(&server, &[], Some(TOKEN));
    let reach = unit(&provider, &query(PullRequestScope::Visible), "reach:open");

    let lookup = answer(&provider, UnitRequest::full(reach));
    let found = tokio::time::timeout(Duration::from_secs(30), lookup)
        .await
        .expect("the lookup ends")
        .expect("the reach");
    assert_eq!(found.found.len(), 51, "mona and fifty organizations");
    assert_eq!(found.found[50].id.as_str(), "owner:org-50:open");
}

/// Regression: once the login was known, "Review requested" inside a repository kept the REST rows
/// that named the login as a reviewer. Those include pull requests the user already reviewed and
/// miss requests through a team. It searches the repository with `review-requested:@me`, which
/// the host answers without the one mona approved and with the one asked of her team.
#[tokio::test]
async fn review_requested_in_a_repository_asks_the_search_also_with_the_login_known() {
    let server = MockServer::start().await;
    mount_reach(&server, ok_json(json!([]))).await;
    let mut team_asked = node("contoso/app", 21, "2026-10-01T10:00:00Z", None);
    team_asked["reviewRequests"] = json!({ "nodes": [{ "requestedReviewer": {
        "__typename": "Team", "databaseId": 77, "name": "Maintainers", "slug": "maintainers" } }] });
    graphql(r#""q":"is:pr is:open review-requested:@me repo:contoso/app sort:updated""#)
        .respond_with(results(&[team_asked]))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v3/repos/contoso/app/pulls"))
        .respond_with(ok_json(json!([fixture("pull_request")])))
        .expect(0)
        .mount(&server)
        .await;
    let provider = provider_with_token(&server);
    let all = query(PullRequestScope::Visible);
    answer(&provider, UnitRequest::full(unit(&provider, &all, "reach:open"))).await.expect("reach");
    let review = in_repository("contoso/app", PullRequestScope::ReviewRequested);

    let listed = provider.list_units(&review);
    let role = PullRequestScope::ReviewRequested.name();
    assert_eq!(ids(&listed.units), [format!("repo:contoso/app:{role}:open").as_str()]);
    assert_eq!(listed.keep, Keep::All, "the host answers the role");
    let rows = list(&provider, &review).await.expect("the search");
    let kept: Vec<u64> =
        rows.iter().filter(|row| listed.keep.keeps(row)).map(|row| row.number).collect();
    assert_eq!(kept, [21]);
    let created = provider.list_units(&in_repository("contoso/app", PullRequestScope::CreatedByMe));
    assert_eq!(ids(&created.units), ["repo:contoso/app:open"], "REST, kept by the login");
    assert_eq!(created.keep, Keep::AuthoredBy("mona".to_owned()));
}

/// "Created by me" and "Review requested" read the units of "All": once the login is known,
/// a role switch names no unit "All" does not load already.
#[tokio::test]
async fn a_role_list_is_kept_from_the_shared_units() {
    let server = MockServer::start().await;
    mount_user(&server).await;
    Mock::given(method("GET"))
        .and(path("/api/v3/user/orgs"))
        .respond_with(ok_json(json!([])))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &[], Some(TOKEN));
    let created = query(PullRequestScope::CreatedByMe);
    let before = provider.list_units(&created);
    assert_eq!(ids(&before.units), ["mine:created:open"], "before the login is known");
    assert_eq!(before.keep, Keep::All);
    let all = query(PullRequestScope::Visible);
    answer(&provider, UnitRequest::full(unit(&provider, &all, "reach:open"))).await.expect("reach");

    let shared =
        ids(&provider.list_units(&all).units).iter().map(|id| (*id).to_owned()).collect::<Vec<_>>();
    let mine = provider.list_units(&created);
    assert_eq!(ids(&mine.units), ["mine:involved:open"]);
    assert_eq!(mine.keep, Keep::AuthoredBy("mona".to_owned()));
    let review = provider.list_units(&query(PullRequestScope::ReviewRequested));
    assert_eq!((ids(&review.units), review.keep), (vec!["mine:review:open"], Keep::All));
    for id in ids(&mine.units).into_iter().chain(ids(&review.units)) {
        assert!(shared.iter().any(|known| known == id), "{id} is a unit of All: {shared:?}");
    }
}

/// An owner unit asks within the window its load carries and says which one it applied; without
/// one it asks every pull request.
#[tokio::test]
async fn an_owner_unit_says_which_window_it_applied() {
    let server = MockServer::start().await;
    mount_organization(&server, "acme").await;
    let first = time::OffsetDateTime::now_utc().date() - time::Duration::days(30);
    let since =
        format!("updated:>={:04}-{:02}-{:02}", first.year(), u8::from(first.month()), first.day());
    graphql(&format!(r#""q":"is:pr is:open org:acme {since} sort:updated""#))
        .and(body_string_contains("statusCheckRollup { state } }"))
        .respond_with(results(&[node("acme/app", 7, "2026-10-01T10:00:00Z", None)]))
        .expect(1)
        .mount(&server)
        .await;
    graphql(r#""q":"is:pr is:open org:acme sort:updated""#)
        .respond_with(results(&[node("acme/app", 8, "2026-01-01T10:00:00Z", None)]))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &["acme"], Some(TOKEN));
    let acme = unit(&provider, &query(PullRequestScope::Visible), "owner:acme:open");
    let window = Some(Window { days: 30 });

    let recent = UnitRequest { window, ..UnitRequest::full(acme.clone()) };
    let recent = answer(&provider, recent).await.expect("within 30 days");
    assert_eq!((numbers(&recent.rows), recent.window), (vec![7], window));
    let every = answer(&provider, UnitRequest::full(acme)).await.expect("no window");
    assert_eq!((numbers(&every.rows), every.window), (vec![8], None));
}

/// Without a token search is closed: repositories list through REST alone, and the overview's one
/// unit fails with the search's refusal without a request.
#[tokio::test]
async fn without_a_token_only_repository_units_are_named() {
    let server = MockServer::start().await;
    let provider = provider(&server, &["acme"], None);
    let favorites = ListAsk {
        repositories: vec!["acme/app".to_owned(), "acme/site".to_owned()],
        ..query(PullRequestScope::CreatedByMe)
    };
    for ask in [favorites, in_repository("acme/app", PullRequestScope::Repository)] {
        let listed = provider.list_units(&ask);
        assert!(
            listed
                .units
                .iter()
                .all(|unit| unit.kind == UnitKind::Repository
                    && unit.id.as_str().starts_with("repo:")),
            "{:?}",
            ids(&listed.units)
        );
        assert_eq!(listed.keep, Keep::All, "REST cannot tell the role without the login");
    }
    let overview = provider.list_units(&query(PullRequestScope::Visible));
    assert_eq!(ids(&overview.units), ["mine:involved:open"], "no reach and no owner units");
    let error = list(&provider, &query(PullRequestScope::Visible))
        .await
        .expect_err("GraphQL needs a token");
    assert!(matches!(error, ProviderError::Unsupported(_)), "{error:?}");
    assert!(server.received_requests().await.expect("recorded").is_empty());
}

/// Line and file counts are fields of the search's pull requests: the rows have them without a
/// request of their own.
#[tokio::test]
async fn the_search_brings_line_and_file_counts() {
    let server = MockServer::start().await;
    let mut counted = node("contoso/app", 12, "2026-10-02T10:00:00Z", None);
    counted["additions"] = json!(1240);
    counted["deletions"] = json!(312);
    counted["changedFiles"] = json!(18);
    graphql(INVOLVED)
        .and(body_string_contains("additions deletions changedFiles"))
        .respond_with(results(&[counted]))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &[], Some(TOKEN));
    let involved = unit(&provider, &query(PullRequestScope::Visible), "mine:involved:open");

    let rows = answer(&provider, UnitRequest::full(involved)).await.expect("involved").rows;
    assert_eq!(rows[0].diff_stat, DiffStat::new(1240, 312, 18));
    assert_eq!(server.received_requests().await.expect("recorded").len(), 1, "nothing per row");
}

/// A row a search listed and the repository's REST listing lists again: its checks come from the
/// listing's own status request, not from what the earlier search saw.
#[tokio::test]
async fn a_rest_listing_asks_for_checks_an_earlier_search_listed() {
    let server = MockServer::start().await;
    graphql(INVOLVED)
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

    let involved = unit(&provider, &query(PullRequestScope::Visible), "mine:involved:open");
    answer(&provider, UnitRequest::full(involved)).await.expect("search");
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
