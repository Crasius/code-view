//! A connection that names several organizations, or an organization with several projects, lists
//! them at the same time and each on its own: one "Projects - List" per organization, one
//! project-level list per project, against a mock REST API. A unit that fails fails alone.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use review_core::PullRequestScope;
use serde_json::json;
use wiremock::matchers::path_regex;
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

use crate::overview::{load, mount_projects, page, project_listing, pull_request, query};
use crate::support::{TOKEN, provider};

/// Each request answers this long after it arrived; requests one after another could not arrive
/// closer together than that.
const ANSWER_DELAY: Duration = Duration::from_secs(2);

type Arrivals = Arc<Mutex<Vec<(String, Instant)>>>;

/// Answers with `answer` after [`ANSWER_DELAY`] and notes when each request for the organization
/// in its first path segment arrived.
struct Noted {
    arrived: Arrivals,
    answer: ResponseTemplate,
}

impl Respond for Noted {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let organization =
            request.url.path().trim_start_matches('/').split('/').next().unwrap_or_default();
        self.arrived
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((organization.to_owned(), Instant::now()));
        self.answer.clone().set_delay(ANSWER_DELAY)
    }
}

fn arrivals(arrived: &Arrivals) -> Vec<(String, Instant)> {
    arrived.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

#[tokio::test]
async fn organizations_are_listed_at_the_same_time() {
    let server = MockServer::start().await;
    let arrived = Arrivals::default();
    let projects = page(&[json!({ "id": "p", "name": "Shop" })]);
    Mock::given(path_regex(r"^/(north|south)/_apis/projects$"))
        .respond_with(Noted { arrived: Arc::clone(&arrived), answer: projects })
        .mount(&server)
        .await;
    Mock::given(path_regex(r"^/(north|south)/Shop/_apis/git/pullrequests$"))
        .respond_with(page(&[pull_request("Shop", 1, "grace", "linus")]))
        .mount(&server)
        .await;
    let provider = provider(&server, &["north", "south"], None);

    let answers = load(&provider, &query(PullRequestScope::Visible)).await;

    let units: Vec<String> = answers.iter().map(|answer| answer.unit.to_string()).collect();
    assert_eq!(
        units,
        [
            "projects:north:open",
            "projects:south:open",
            "project:north/Shop:open",
            "project:south/Shop:open"
        ]
    );
    assert!(answers.iter().all(|answer| answer.outcome.is_ok()), "every unit answers");
    let arrived = arrivals(&arrived);
    let [(_, first), (_, second)] = arrived.as_slice() else {
        panic!("one project list per organization: {arrived:?}");
    };
    assert!(
        second.duration_since(*first) < ANSWER_DELAY,
        "the second organization's projects went out before the first answered"
    );
}

#[tokio::test]
async fn current_users_of_organizations_are_read_at_the_same_time() {
    let server = MockServer::start().await;
    let users = Arrivals::default();
    let user = ResponseTemplate::new(200).set_body_json(
        json!({ "authenticatedUser": { "id": "me", "providerDisplayName": "Grace" } }),
    );
    Mock::given(path_regex(r"^/(north|south)/_apis/connectionData$"))
        .respond_with(Noted { arrived: Arc::clone(&users), answer: user })
        .mount(&server)
        .await;
    for organization in ["north", "south"] {
        mount_projects(&server, organization, &["Shop"]).await;
    }
    Mock::given(path_regex(r"^/(north|south)/Shop/_apis/git/pullrequests$"))
        .respond_with(page(&[]))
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

/// Each project is a unit of its own: one that fails (500) fails alone, and the other's rows stay
/// its answer.
#[tokio::test]
async fn one_failing_project_keeps_the_others() {
    let server = MockServer::start().await;
    mount_projects(&server, "north", &["Web", "Api"]).await;
    project_listing("north", "Web")
        .respond_with(ResponseTemplate::new(500))
        .expect(1)
        .mount(&server)
        .await;
    project_listing("north", "Api")
        .respond_with(page(&[pull_request("Api", 2, "grace", "linus")]))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &["north"], Some(TOKEN));

    let answers = load(&provider, &query(PullRequestScope::Visible)).await;
    let units: Vec<String> = answers.iter().map(|answer| answer.unit.to_string()).collect();
    assert_eq!(units, ["projects:north:open", "project:north/Web:open", "project:north/Api:open"]);
    let failed = answers[1].outcome.as_ref().err().and_then(review_core::ProviderError::status);
    assert_eq!(failed, Some(500), "Web fails");
    let api = answers[2].outcome.as_ref().expect("Api still answers");
    assert_eq!(api.rows.iter().map(|row| row.number).collect::<Vec<_>>(), [2]);
}
