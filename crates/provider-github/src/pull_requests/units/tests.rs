//! The list units of the GitHub provider against a mock GitHub Enterprise host: the role searches
//! (`involves:@me`, `review-requested:@me`), the reach lookup, the grouped owner searches and one
//! REST list per repository, each unit answered on its own. `.expect(n)` is verified when the server drops.
//! The tests of the fixes of the second review sit in the child modules: `batches.rs` (the grouped
//! searches, the chosen owners, the login unit), `walks.rs` (limits, cuts, page sizes, moved rows)
//! and `rows.rs` (what a row carries, the reach's access problem, restored cases).

use std::time::Duration;

use review_core::listing::{
    AnswerKind, Keep, ListAsk, ListUnit, Rank, Truncated, UnitAnswer, UnitId, UnitKind,
    UnitRequest, UnitRows, Window,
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
        Spec::Mine { role: Role::Involved, owners: Vec::new(), state: open },
        Spec::Mine { role: Role::Review, owners: Vec::new(), state: StateFilter::Merged },
        Spec::Mine { role: Role::Created, owners: vec!["acme".into(), "mona".into()], state: open },
        Spec::Login,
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
            "mine:created:acme,mona:open",
            "login",
            "reach:open",
            "owner:acme:all",
            "repo:acme/site:closed",
            format!("repo:acme/site:{}:open", PullRequestScope::CreatedByMe.name()).as_str(),
        ]
    );
    for spec in specs {
        assert_eq!(Spec::parse(&spec.id()), Some(spec));
    }
    for unknown in
        ["all:visible:open", "reach", "owner::open", "mine:nobody:open", "mine:involved:a,,b:open"]
    {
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

/// `role`'s part of the open pull requests of `repository`, as the app asks a repository's list
/// (`Listing::repository` of `cv-lists`): the repository page's own ask for "All", a starred
/// repository's ask under a role.
fn in_repository(repository: &str, role: PullRequestScope) -> ListAsk {
    match role.in_repository() {
        PullRequestScope::Repository => ListAsk {
            repository: Some(repository.to_owned()),
            ..query(PullRequestScope::Repository)
        },
        role => ListAsk { repositories: vec![repository.to_owned()], ..query(role) },
    }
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
    graphql(r#""q":"is:pr is:open involves:@me org:acme sort:updated""#)
        .respond_with(results(&[node("acme/app", 5, "2026-10-01T10:00:00Z", None)]))
        .expect(1)
        .mount(&server)
        .await;
    graphql(r#""q":"is:pr is:open review-requested:@me org:acme sort:updated""#)
        .respond_with(results(&[node("acme/app", 6, "2026-10-01T10:00:00Z", None)]))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &["acme"], Some(TOKEN));
    let all = query(PullRequestScope::Visible);
    assert_eq!(
        ids(&provider.list_units(&all).units),
        ["mine:involved:acme:open", "mine:review:acme:open", "reach:open", "owner:acme:open"]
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

    let roles = [request("mine:involved:acme:open"), request("mine:review:acme:open")];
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

/// Regression (one-failing-unit-fails-card): one search error failed the whole overview. The
/// owners of a batch share one search; when the host refuses it for one owner the token cannot
/// search (a validation error), each owner is asked alone in the same load and the others answer.
#[tokio::test]
async fn one_failing_owner_keeps_the_others() {
    let server = MockServer::start().await;
    mount_organization(&server, "acme").await;
    mount_organization(&server, "broken").await;
    graphql(r#""q":"is:pr is:open org:acme org:broken sort:updated""#)
        .respond_with(invalid_search())
        .expect(1)
        .mount(&server)
        .await;
    graphql(r#""q":"is:pr is:open org:acme sort:updated""#)
        .respond_with(results(&[node("acme/app", 12, "2026-10-02T10:00:00Z", Some("SUCCESS"))]))
        .expect(1)
        .mount(&server)
        .await;
    graphql(r#""q":"is:pr is:open org:broken sort:updated""#)
        .respond_with(invalid_search())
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
    assert_eq!(broken.status(), Some(422));
}

/// GitHub's answer to a search that names a repository or owner the token cannot see: a
/// validation error next to no data (\[untested\] the exact shape).
pub(super) fn invalid_search() -> ResponseTemplate {
    ok_json(json!({ "data": null, "errors": [{ "type": "INVALID",
        "message": "The listed users and repositories cannot be searched either because the resources do not exist or you do not have permission to view them." }] }))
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
        let named = "an organization single sign-on hides by name is a found unit";
        assert_eq!(found.kind, AnswerKind::Full, "{named}: refresh {refresh}");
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
        .expect(2)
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

/// A search of `served` results of `acme/app`, numbered from 1 and paged by an offset cursor: the
/// host names a next page until `served` and counts `matched`.
pub(super) struct Paged {
    pub served: u64,
    pub matched: u64,
}

impl Respond for Paged {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let body: Value = serde_json::from_slice(&request.body).unwrap_or_default();
        let first = body["variables"]["first"].as_u64().unwrap_or(100);
        let offset =
            body["variables"]["cursor"].as_str().and_then(|c| c.parse::<u64>().ok()).unwrap_or(0);
        let end = (offset + first).min(self.served);
        let nodes: Vec<Value> = (offset + 1..=end)
            .map(|number| node("acme/app", number, "2026-10-01T10:00:00Z", None))
            .collect();
        ok_json(json!({ "data": { "search": { "issueCount": self.matched,
            "pageInfo": { "hasNextPage": end < self.served, "endCursor": end.to_string() },
            "nodes": nodes } } }))
    }
}

/// A unit that reaches its row limit says so: the role search stops at the search maximum of
/// 1,000 rows. The host names no next page there although more matched; its `issueCount` tells,
/// and becomes the total. The walk read more than one page, so it reads the first once more.
#[tokio::test]
async fn a_unit_over_its_row_limit_says_truncated() {
    let server = MockServer::start().await;
    graphql(REVIEW)
        .respond_with(Paged { served: 1000, matched: 1500 })
        .expect(11)
        .mount(&server)
        .await;
    let provider = provider(&server, &[], Some(TOKEN));
    let ask = query(PullRequestScope::ReviewRequested);
    assert_eq!(ids(&provider.list_units(&ask).units), ["mine:review:open"]);

    let rows = answer(&provider, UnitRequest::full(unit(&provider, &ask, "mine:review:open")))
        .await
        .expect("the review requests");
    assert_eq!(rows.rows.len(), 1000);
    assert_eq!(rows.truncated, Some(Truncated { shown: 1000, total: Some(1500) }));
}

/// An owner unit stops at its own limit of 300 rows and says so; alone in its search, it takes
/// the search's count as its total.
#[tokio::test]
async fn an_owner_over_its_row_limit_says_truncated() {
    let server = MockServer::start().await;
    mount_organization(&server, "acme").await;
    graphql(r#""q":"is:pr is:open org:acme sort:updated""#)
        .respond_with(Paged { served: 400, matched: 400 })
        .expect(4)
        .mount(&server)
        .await;
    let provider = provider(&server, &["acme"], Some(TOKEN));
    let acme = unit(&provider, &query(PullRequestScope::Visible), "owner:acme:open");

    let rows = answer(&provider, UnitRequest::full(acme)).await.expect("acme");
    assert_eq!(rows.rows.len(), 300);
    assert_eq!(rows.truncated, Some(Truncated { shown: 300, total: Some(400) }));
}

/// `GET /repos/contoso/app/pulls` with 250 pull requests: page `n` lists up to 100 of them and
/// names page `n + 1` up to the third.
struct BusyRepository(String);

impl Respond for BusyRepository {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        const ROWS: u64 = 250;
        let page = page_number(request);
        let rows: Vec<Value> = ((page - 1) * 100 + 1..=(page * 100).min(ROWS))
            .map(|number| {
                let mut row = fixture("pull_request");
                row["number"] = json!(number);
                row
            })
            .collect();
        let answer = ok_json(Value::Array(rows));
        if page * 100 >= ROWS {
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

/// Regression (the lead's live check of 2026-12-02): a repository unit paged to 300 open rows and
/// read its first page once more before its rows showed. It reads one page of 100 in Open and in
/// All, says it is cut because the host names a further page (REST names no total), and asks no
/// status (entries 10, 22 of the second review): one request per load.
#[tokio::test]
async fn a_busy_repository_reads_one_page_and_says_truncated() {
    for (state, id) in
        [(StateFilter::Open, "repo:contoso/app:open"), (StateFilter::All, "repo:contoso/app:all")]
    {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v3/repos/contoso/app/pulls"))
            .respond_with(BusyRepository(server.uri()))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/graphql"))
            .respond_with(ok_json(json!({ "data": { "repository": {} } })))
            .expect(0)
            .mount(&server)
            .await;
        let provider = provider_with_token(&server);
        let repository =
            ListAsk { state, ..in_repository("contoso/app", PullRequestScope::Repository) };
        let busy = unit(&provider, &repository, id);

        let rows = answer(&provider, UnitRequest::full(busy)).await.expect("the repository");
        assert_eq!(numbers(&rows.rows), (1..=100).collect::<Vec<_>>(), "{state:?}");
        assert_eq!(rows.truncated, Some(Truncated { shown: 100, total: None }), "{state:?}");
        server.verify().await;
    }
}

fn timed_out() -> ResponseTemplate {
    ResponseTemplate::new(504).set_body_string(
        "<html>\r\n<head><title>504 Gateway Time-out</title></head>\r\n<body>nginx</body>\r\n</html>",
    )
}

/// Regression (gateway-timeout-ladder-relearned): a search page that ran out of time behind
/// GitHub's gateway was halved again on every load. The size that passed goes back with the
/// answer, and the unit's next load starts there. Regression (entries 2, 12, 21 of the second
/// review): the learned size never grew back. Once the trial wait passed, a load tries the double,
/// and the size that passed replaces the stored one.
#[tokio::test]
async fn a_page_size_learned_from_a_504_is_kept_and_grows_back() {
    let server = MockServer::start().await;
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
    let at =
        |page_size: Option<usize>| UnitRequest { page_size, ..UnitRequest::full(review.clone()) };

    let first = answer(&provider, at(None)).await.expect("50 passed");
    assert_eq!((numbers(&first.rows), first.page_size), (vec![5], Some(50)));
    let second = answer(&provider, at(first.page_size)).await.expect("starts at 50");
    assert_eq!((numbers(&second.rows), second.page_size), (vec![5], Some(50)));
    server.verify().await;

    server.reset().await;
    graphql(REVIEW)
        .and(body_string_contains(r#""first":100"#))
        .respond_with(results(&[node("acme/app", 5, "2026-10-01T10:00:00Z", None)]))
        .expect(1)
        .mount(&server)
        .await;
    graphql(REVIEW)
        .and(body_string_contains(r#""first":50"#))
        .respond_with(timed_out())
        .expect(0)
        .mount(&server)
        .await;
    provider.client.age_page_trials();
    let grown = answer(&provider, at(Some(50))).await.expect("tries 100 again");
    assert_eq!((numbers(&grown.rows), grown.page_size), (vec![5], Some(100)));
    server.verify().await;

    server.reset().await;
    graphql(REVIEW).respond_with(timed_out()).expect(4).mount(&server).await;
    let error = answer(&provider, at(None)).await.expect_err("every size");
    assert_eq!(error.to_string(), "504 Gateway Time-out (504 from /api/graphql)");
    server.verify().await;

    // Should-fix finding 1 of the fix review: a size the engine kept from an earlier start was
    // tried at its double on every start's first load. A fresh provider starts at it.
    server.reset().await;
    graphql(REVIEW)
        .and(body_string_contains(r#""first":50"#))
        .respond_with(results(&[node("acme/app", 5, "2026-10-01T10:00:00Z", None)]))
        .expect(1)
        .mount(&server)
        .await;
    graphql(REVIEW)
        .and(body_string_contains(r#""first":100"#))
        .respond_with(timed_out())
        .expect(0)
        .mount(&server)
        .await;
    let restarted = provider_with_token(&server);
    let request = UnitRequest { page_size: Some(50), ..UnitRequest::full(review) };
    let kept = answer(&restarted, request).await.expect("starts at 50");
    assert_eq!((numbers(&kept.rows), kept.page_size), (vec![5], Some(50)));
}

/// Each page of a repository's closed scan, the one list of a repository unit that reads more
/// than one page, is revalidated on its own: page 1 answered 304 brings its cached rows, and a
/// pull request reopened on page 2 leaves the list.
#[tokio::test]
async fn a_change_on_page_two_leaves_the_closed_scan_although_page_one_is_304() {
    let server = MockServer::start().await;
    let row = |number: u64| {
        let mut row = fixture("pull_request");
        row["number"] = json!(number);
        row["state"] = json!("closed");
        row["closed_at"] = json!("2026-10-01T10:00:00Z");
        row
    };
    let pulls = || Mock::given(method("GET")).and(path("/api/v3/repos/acme/app/pulls"));
    let next = format!(
        "<{}/api/v3/repos/acme/app/pulls?state=closed&sort=updated&direction=desc&per_page=100&page=2>; rel=\"next\"",
        server.uri()
    );
    // Each load reads page 1 once more after page 2: three revalidations in all.
    pulls()
        .and(query_param_is_missing("page"))
        .and(header("if-none-match", "\"p1\""))
        .respond_with(ResponseTemplate::new(304).insert_header("etag", "\"p1\""))
        .expect(3)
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
    let repository = ListAsk {
        state: StateFilter::Closed,
        ..in_repository("acme/app", PullRequestScope::Repository)
    };

    let first = list(&provider, &repository).await.expect("both pages");
    assert_eq!(numbers(&first), [1, 2, 3]);
    let second = list(&provider, &repository).await.expect("page 1 unchanged, page 2 not");
    assert_eq!(numbers(&second), [1, 2], "the reopened pull request left");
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
    assert_eq!(ids(&before.units), ["mine:created:open", "login"], "before the login is known");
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

/// A provider on a connection nothing answers for, with `owners` chosen: for plans, which send no
/// request.
fn offline(token: Option<&str>, owners: &[&str]) -> GitHubProvider {
    provider_for(Connection {
        id: "offline".to_owned(),
        name: "Offline".to_owned(),
        kind: ProviderKind::GitHub,
        base_url: "http://127.0.0.1:9".to_owned(),
        organizations: owners.iter().map(|owner| (*owner).to_owned()).collect(),
        token: token.map(str::to_owned),
    })
}

/// Regression (one description per unit id): the repository page planned its repository's unit
/// `Named` and a star planned the same id `Favorite`, so the two recipes rewrote each other's
/// record. Both plan it alike, field by field, with a token and without.
#[test]
fn the_page_and_a_star_plan_one_repository_unit_alike() {
    for token in [Some(TOKEN), None] {
        let provider = offline(token, &[]);
        for state in [StateFilter::Open, StateFilter::Merged, StateFilter::Closed, StateFilter::All]
        {
            let page = ListAsk { state, ..in_repository("acme/app", PullRequestScope::Repository) };
            let star = ListAsk {
                state,
                repositories: vec!["acme/app".to_owned()],
                ..query(PullRequestScope::Visible)
            };
            let (page, star) = (provider.list_units(&page), provider.list_units(&star));
            let [page_unit] = page.units.as_slice() else {
                panic!("one unit: {:?}", ids(&page.units));
            };
            let [star_unit] = star.units.as_slice() else {
                panic!("one unit: {:?}", ids(&star.units));
            };
            assert_eq!(page_unit, star_unit, "{token:?} {state:?}");
            assert_eq!(page.keep, star.keep, "{token:?} {state:?}");
        }
    }
}

/// No ask plans `Named`: it comes from the store alone, for the unit of a repository a shown lease
/// names. Every ask kind of the recipe table: the overview per role, the starred repositories per
/// role, the repository page, in each state.
#[test]
fn no_ask_plans_a_named_unit() {
    let roles = [
        PullRequestScope::Visible,
        PullRequestScope::CreatedByMe,
        PullRequestScope::ReviewRequested,
    ];
    let states = [StateFilter::Open, StateFilter::Merged, StateFilter::Closed, StateFilter::All];
    for (token, owners) in [(Some(TOKEN), &[][..]), (Some(TOKEN), &["acme"][..]), (None, &[][..])] {
        let provider = offline(token, owners);
        for state in states {
            let page = ListAsk { state, ..in_repository("acme/app", PullRequestScope::Repository) };
            let mut asks = vec![page];
            for role in roles {
                asks.push(ListAsk { state, ..query(role) });
                let starred = vec!["acme/app".to_owned(), "acme/site".to_owned()];
                asks.push(ListAsk { state, repositories: starred, ..query(role) });
            }
            for ask in asks {
                for unit in provider.list_units(&ask).units {
                    assert_ne!(unit.rank, Rank::Named, "{} of {ask:?}", unit.id);
                }
            }
        }
    }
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
    let provider = provider_with_token(&server);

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

/// The REST listing names only the reviewers still asked for (`cy` and a team). The rows'
/// statuses name everyone whose review is in, with their latest opinion: ann approved and
/// commented after, bob commented only. The listing itself asks no status.
#[tokio::test]
async fn row_statuses_name_everyone_whose_review_is_in() {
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
    let provider = provider_with_token(&server);
    let repository = in_repository("contoso/app", PullRequestScope::Repository);

    let rows = list(&provider, &repository).await.expect("REST listing");
    let listed: Vec<&str> =
        rows[0].reviewers.iter().map(|reviewer| reviewer.identity.id.as_str()).collect();
    assert_eq!(listed, ["3", "team:77"], "the reviewers the REST listing names");
    let statuses = provider.row_statuses("contoso/app", &[1234]).await.expect("checks");
    let reviewers: Vec<(&str, ReviewVote)> = statuses[0]
        .1
        .reviewers
        .as_deref()
        .unwrap_or_default()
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
    assert_eq!(statuses[0].1.reported, Some(CheckState::Passed));
}

/// A status request that fails leaves the listing as it is and shows its failure on the rows.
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
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider_with_token(&server);
    let repository = in_repository("contoso/app", PullRequestScope::Repository);

    let rows = list(&provider, &repository).await.expect("the listing answers");
    assert_eq!(numbers(&rows), [1234]);
    let error = provider.row_statuses("contoso/app", &[1234]).await.expect_err("its failure");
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

mod batches;
mod rows;
mod walks;
