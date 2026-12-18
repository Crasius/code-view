//! List units: the request each unit sends (state, role, sort, fields), paging by `next`, the
//! reach that finds repositories, and the user's own pull requests across workspaces.

use provider_bitbucket::BitbucketProvider;
use review_core::listing::{ListAsk, UnitAnswer, UnitRequest, UnitRows};
use review_core::{Provider, PullRequestScope, PullRequestState, ReviewVote, StateFilter};
use serde_json::{Value, json};
use wiremock::MockServer;
use wiremock::matchers::{query_param, query_param_is_missing};

use crate::support::{
    ME, ME_IN_PATH, REPO, api, fixture, ok_json, page, provider, pull_request, repo, start, user,
};

const FIELDS: &str = "+values.reviewers,+values.participants,-values.links";

fn ask(scope: PullRequestScope, state: StateFilter, repositories: &[&str]) -> ListAsk {
    ListAsk {
        scope,
        state,
        repository: None,
        repositories: repositories.iter().map(|key| (*key).to_owned()).collect(),
        reviewed_by: None,
    }
}

async fn load(provider: &BitbucketProvider, ask: &ListAsk) -> Vec<UnitAnswer> {
    let units = provider.list_units(ask).units;
    provider.load_units(&units.into_iter().map(UnitRequest::full).collect::<Vec<_>>()).await
}

fn rows(answer: &UnitAnswer) -> &UnitRows {
    answer.outcome.as_ref().expect("the unit answers")
}

/// A pull request numbered `id`, updated at `updated`, in `repository`.
fn row(id: u64, updated: &str, repository: &str) -> Value {
    let mut pull = pull_request();
    pull["id"] = json!(id);
    pull["updated_on"] = json!(updated);
    pull["destination"]["repository"]["full_name"] = json!(repository);
    pull
}

/// A repository's review list asks its role by the user's uuid in BBQL, newest first, with the
/// reviewers and participants, and follows `next` to the last page.
#[tokio::test]
async fn a_repository_unit_asks_its_role_and_follows_the_next_pages() {
    let (server, provider) = start().await;
    user(&server).await;
    let second = format!("{}/2.0/repositories/{REPO}/pullrequests?page=2&opaque=x", server.uri());
    repo("GET", "/pullrequests")
        .and(query_param_is_missing("page"))
        .and(query_param("state", "OPEN"))
        .and(query_param("q", format!("reviewers.uuid = \"{ME}\"")))
        .and(query_param("sort", "-updated_on"))
        .and(query_param("fields", FIELDS))
        .respond_with(ok_json(page(
            json!([row(7, "2026-12-02T11:30:00+00:00", REPO)]),
            Some(second),
        )))
        .expect(1)
        .mount(&server)
        .await;
    repo("GET", "/pullrequests")
        .and(query_param("page", "2"))
        .respond_with(ok_json(page(json!([row(5, "2026-11-02T11:30:00+00:00", REPO)]), None)))
        .expect(1)
        .mount(&server)
        .await;

    let answers =
        load(&provider, &ask(PullRequestScope::ReviewRequested, StateFilter::Open, &[REPO])).await;

    assert_eq!(answers[0].unit.as_str(), "repo:acme/app:review:open");
    let listed = rows(&answers[0]);
    let numbers: Vec<u64> = listed.rows.iter().map(|row| row.number).collect();
    assert_eq!(numbers, [7, 5]);
    assert_eq!(listed.truncated, None, "the last page had no next");
    let first = &listed.rows[0];
    assert_eq!(first.author.display_name, "Ann Author");
    assert_eq!(first.author.login.as_deref(), Some("ann"));
    assert_eq!(first.web_url, "https://bitbucket.org/acme/app/pull-requests/7");
    assert_eq!(first.head_sha.as_deref(), Some("1a2b3c4d5e6f"));
    assert!(first.is_draft);
    let votes: Vec<(&str, ReviewVote)> = first
        .reviewers
        .iter()
        .map(|reviewer| (reviewer.identity.login.as_deref().unwrap_or(""), reviewer.vote))
        .collect();
    assert_eq!(
        votes,
        [
            ("bob", ReviewVote::Approved),
            ("cy", ReviewVote::ChangesRequested),
            ("dee", ReviewVote::Approved),
        ],
        "every reviewer with the vote, and a participant who voted; not one who only commented"
    );
    let unit = &provider
        .list_units(&ask(PullRequestScope::Repository, StateFilter::Open, &[REPO]))
        .units[0];
    assert_eq!(unit.reports.reviewers, review_core::listing::ReviewerReport::WithVotes);
    assert!(unit.reports.author_name && !unit.reports.checks && !unit.reports.line_counts);
}

/// Closed lists declined and superseded pull requests; All lists every state.
#[tokio::test]
async fn closed_asks_declined_and_superseded() {
    let (server, provider) = start().await;
    repo("GET", "/pullrequests").respond_with(ok_json(page(json!([]), None))).mount(&server).await;

    for (state, expected) in [
        (StateFilter::Closed, vec!["DECLINED", "SUPERSEDED"]),
        (StateFilter::All, vec!["OPEN", "MERGED", "DECLINED", "SUPERSEDED"]),
        (StateFilter::Merged, vec!["MERGED"]),
    ] {
        let answers = load(&provider, &ask(PullRequestScope::Visible, state, &[REPO])).await;
        rows(&answers[0]);
        let requests = server.received_requests().await.unwrap_or_default();
        let last = requests.last().expect("a request");
        let states: Vec<String> = last
            .url
            .query_pairs()
            .filter(|(name, _)| name == "state")
            .map(|(_, value)| value.into_owned())
            .collect();
        assert_eq!(states, expected, "{state:?}");
        assert!(last.url.query_pairs().all(|(name, _)| name != "q"), "All asks no role");
    }
}

/// The overview's reach asks the workspaces, then their newest repositories, and names one unit
/// per repository; it lists no rows of its own.
#[tokio::test]
async fn the_reach_finds_the_repositories_of_every_workspace() {
    let (server, provider) = start().await;
    let workspaces = json!([
        { "type": "workspace_access", "administrator": false, "workspace": { "type": "workspace", "slug": "acme", "uuid": "{w1}" } }
    ]);
    api("GET", "/user/workspaces")
        .respond_with(ok_json(page(workspaces, None)))
        .mount(&server)
        .await;
    api("GET", "/repositories/acme")
        .and(query_param("role", "member"))
        .and(query_param("sort", "-updated_on"))
        .respond_with(ok_json(page(fixture("repositories"), None)))
        .mount(&server)
        .await;

    let answers =
        load(&provider, &ask(PullRequestScope::ReviewRequested, StateFilter::Open, &[])).await;

    assert_eq!(answers[0].unit.as_str(), "reach:review:open");
    let reach = rows(&answers[0]);
    assert_eq!(reach.rows, [] as [review_core::PullRequestSummary; 0]);
    let found: Vec<&str> = reach.found.iter().map(|unit| unit.id.as_str()).collect();
    assert_eq!(found, ["found:acme/app:review:open", "found:acme/site:review:open"]);
    assert_eq!(reach.found[0].repository.as_deref(), Some("acme/app"));
}

/// "Created by me" lists each chosen workspace by the user's uuid and puts the newest first.
#[tokio::test]
async fn created_by_me_lists_every_workspace_newest_first() {
    let server = MockServer::start().await;
    let provider = provider(&server, Some(crate::support::TOKEN), &["acme", "octo"]);
    user(&server).await;
    for (workspace, rows) in [
        ("acme", json!([row(3, "2026-11-01T00:00:00+00:00", "acme/app")])),
        ("octo", json!([row(9, "2026-12-01T00:00:00+00:00", "octo/tool")])),
    ] {
        api("GET", &format!("/workspaces/{workspace}/pullrequests/{ME_IN_PATH}"))
            .and(query_param("state", "OPEN"))
            .and(query_param("fields", FIELDS))
            .respond_with(ok_json(page(rows, None)))
            .mount(&server)
            .await;
    }

    let answers =
        load(&provider, &ask(PullRequestScope::CreatedByMe, StateFilter::Open, &[])).await;

    assert_eq!(answers[0].unit.as_str(), "mine:created:open");
    let listed: Vec<(String, u64)> =
        rows(&answers[0]).rows.iter().map(|row| (row.repository_key.clone(), row.number)).collect();
    assert_eq!(listed, [("octo/tool".to_owned(), 9), ("acme/app".to_owned(), 3)]);
    assert_eq!(rows(&answers[0]).rows[0].state, PullRequestState::Open);
}

/// A `next` page on another origin is asked without the token.
#[tokio::test]
async fn a_next_page_elsewhere_gets_no_token() {
    let (server, provider) = start().await;
    let elsewhere = MockServer::start().await;
    let next = format!("{}/2.0/repositories/{REPO}/pullrequests?page=2", elsewhere.uri());
    repo("GET", "/pullrequests")
        .respond_with(ok_json(page(json!([row(7, "2026-12-02T11:30:00+00:00", REPO)]), Some(next))))
        .mount(&server)
        .await;
    wiremock::Mock::given(wiremock::matchers::method("GET"))
        .respond_with(ok_json(page(json!([row(5, "2026-11-02T11:30:00+00:00", REPO)]), None)))
        .expect(1)
        .mount(&elsewhere)
        .await;

    let answers =
        load(&provider, &ask(PullRequestScope::Repository, StateFilter::Open, &[REPO])).await;

    assert_eq!(rows(&answers[0]).rows.len(), 2);
    let asked = elsewhere.received_requests().await.unwrap_or_default();
    assert!(asked.iter().all(|request| !request.headers.contains_key("authorization")));
}
