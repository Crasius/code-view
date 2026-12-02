//! A connection that names several organizations lists their pull requests at the same time:
//! one organization-wide listing each, against a mock REST API. The user's own listings also read
//! the current user of every organization at the same time, and once per organization.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use review_core::PullRequestScope;
use serde_json::{Value, json};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

use crate::overview::{load, query};
use crate::support::{TOKEN, provider};

/// Each listing answers this long after it arrived; listings one after another could not arrive
/// closer together than that.
const ANSWER_DELAY: Duration = Duration::from_secs(2);

type Arrivals = Arc<Mutex<Vec<(String, Instant)>>>;

/// Notes that a request for the organization in `request`'s first path segment arrived now.
fn note_arrival(arrived: &Arrivals, request: &Request) -> String {
    let organization =
        request.url.path().trim_start_matches('/').split('/').next().unwrap_or_default();
    arrived
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push((organization.to_owned(), Instant::now()));
    organization.to_owned()
}

/// Answers an organization's listing with one pull request after [`ANSWER_DELAY`], and notes when
/// each listing arrived.
struct Listings {
    arrived: Arrivals,
}

impl Respond for Listings {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let organization = note_arrival(&self.arrived, request);
        let id = if organization == "north" { 1 } else { 2 };
        let body = json!({ "count": 1, "value": [pull_request(id)] });
        ResponseTemplate::new(200).set_body_json(body).set_delay(ANSWER_DELAY)
    }
}

/// Answers an organization's `connectionData` with its user after [`ANSWER_DELAY`], and notes
/// when each request arrived.
struct ConnectionDatas {
    arrived: Arrivals,
}

impl Respond for ConnectionDatas {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let organization = note_arrival(&self.arrived, request);
        let body = json!({ "authenticatedUser": {
            "id": format!("me-{organization}"), "providerDisplayName": "Grace",
        }});
        ResponseTemplate::new(200).set_body_json(body).set_delay(ANSWER_DELAY)
    }
}

fn pull_request(id: u64) -> Value {
    json!({
        "pullRequestId": id, "status": "active", "title": format!("Change {id}"),
        "repository": { "name": "web", "project": { "name": "Shop" } },
        "createdBy": { "id": "author", "displayName": "Grace" },
        "creationDate": format!("2026-01-0{id}T10:00:00Z"),
        "sourceRefName": "refs/heads/feature", "targetRefName": "refs/heads/main", "reviewers": [],
    })
}

fn arrivals(arrived: &Arrivals) -> Vec<(String, Instant)> {
    arrived.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

#[tokio::test]
async fn organizations_are_listed_at_the_same_time() {
    let server = MockServer::start().await;
    let arrived = Arrivals::default();
    Mock::given(wiremock::matchers::path_regex(r"^/(north|south)/_apis/git/pullrequests$"))
        .respond_with(Listings { arrived: Arc::clone(&arrived) })
        .mount(&server)
        .await;
    let provider = provider(&server, &["north", "south"], Some(TOKEN));

    let answers = load(&provider, &query(PullRequestScope::Visible)).await;

    let numbers: Vec<Vec<u64>> = answers
        .iter()
        .map(|answer| {
            let rows = &answer.outcome.as_ref().expect("both organizations answer").rows;
            rows.iter().map(|pull_request| pull_request.number).collect()
        })
        .collect();
    assert_eq!(numbers, [vec![1], vec![2]], "each organization's rows in its own unit");
    let arrived = arrivals(&arrived);
    let [(_, first), (_, second)] = arrived.as_slice() else {
        panic!("one listing per organization: {arrived:?}");
    };
    assert!(
        second.duration_since(*first) < ANSWER_DELAY,
        "the second listing went out before the first was answered"
    );
}

#[tokio::test]
async fn current_users_of_organizations_are_read_at_the_same_time() {
    let server = MockServer::start().await;
    let users = Arrivals::default();
    Mock::given(wiremock::matchers::path_regex(r"^/(north|south)/_apis/connectionData$"))
        .respond_with(ConnectionDatas { arrived: Arc::clone(&users) })
        .mount(&server)
        .await;
    Mock::given(wiremock::matchers::path_regex(r"^/(north|south)/_apis/git/pullrequests$"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "count": 0, "value": [] })))
        .mount(&server)
        .await;
    let provider = provider(&server, &["north", "south"], Some(TOKEN));

    let answers = load(&provider, &query(PullRequestScope::CreatedByMe)).await;
    assert!(answers.iter().all(|answer| answer.outcome.is_ok()), "both organizations answer");

    let users = arrivals(&users);
    let [(_, first), (_, second)] = users.as_slice() else {
        panic!("one user lookup per organization: {users:?}");
    };
    assert!(
        second.duration_since(*first) < ANSWER_DELAY,
        "the second organization's user lookup went out before the first was answered"
    );
}

/// Each organization is a unit of its own: one that fails (500) fails alone, and the other's rows
/// stay its answer.
#[tokio::test]
async fn one_failing_azure_organisation_keeps_the_others() {
    let server = MockServer::start().await;
    Mock::given(wiremock::matchers::path("/north/_apis/git/pullrequests"))
        .respond_with(ResponseTemplate::new(500))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(wiremock::matchers::path("/south/_apis/git/pullrequests"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({ "count": 1, "value": [pull_request(2)] })),
        )
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &["north", "south"], Some(TOKEN));

    let answers = load(&provider, &query(PullRequestScope::Visible)).await;
    let units: Vec<String> = answers.iter().map(|answer| answer.unit.to_string()).collect();
    assert_eq!(units, ["org:north:all:open", "org:south:all:open"]);
    let failed = answers[0].outcome.as_ref().err().and_then(review_core::ProviderError::status);
    assert_eq!(failed, Some(500), "north fails");
    let south = answers[1].outcome.as_ref().expect("south still answers");
    assert_eq!(south.rows.iter().map(|row| row.number).collect::<Vec<_>>(), [2]);
}
