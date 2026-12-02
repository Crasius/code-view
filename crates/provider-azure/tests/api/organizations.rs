//! A connection that names several organizations, or an organization with several projects, lists
//! them at the same time and each on its own: one "Repositories - List" per organization, one
//! project-level list per project, against a mock REST API. A unit that fails fails alone.

use std::time::Duration;

use review_core::PullRequestScope;
use tokio::sync::watch;
use wiremock::matchers::path_regex;
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

use crate::overview::{
    load, mount_projects, page, project_listing, pull_request, query, repositories,
};
use crate::support::{TOKEN, provider};

/// How long a held answer waits before the mock sends it: far past [`ARRIVAL_BOUND`], so no held
/// answer reaches the provider while the test watches. The test never waits for it; the held
/// requests keep flying (the client shares identical GETs in flight) until nextest ends the
/// test's process, so nothing after the hold may ask the same URL.
const HOLD: Duration = Duration::from_mins(5);

/// How long a test waits for the requests it expects to arrive: a bound for a failing run only.
const ARRIVAL_BOUND: Duration = Duration::from_secs(30);

/// Counts each request that arrives and holds its answer ([`HOLD`]). The mock server answers on
/// one thread, so the hold cannot wait on a signal; instead the test ends the load as soon as the
/// arrivals it expects are counted.
struct Held {
    arrived: watch::Sender<usize>,
}

impl Respond for Held {
    fn respond(&self, _request: &Request) -> ResponseTemplate {
        self.arrived.send_modify(|count| *count += 1);
        ResponseTemplate::new(200).set_delay(HOLD)
    }
}

/// Runs `load` until `count` requests reached [`Held`] while none of them was answered, which
/// proves they were in flight together; a load that ends first or a missing arrival fails.
async fn arrive_together(
    load: impl Future<Output = Vec<review_core::listing::UnitAnswer>>,
    mut arrived: watch::Receiver<usize>,
    count: usize,
) {
    let together = tokio::time::timeout(ARRIVAL_BOUND, arrived.wait_for(|seen| *seen >= count));
    tokio::select! {
        answers = load => panic!("the load ended before its requests were in flight together: {answers:?}"),
        waited = together => {
            let seen = waited.map(|seen| seen.map(|seen| *seen));
            assert!(matches!(seen, Ok(Ok(_))), "{count} requests in flight together: {seen:?}");
        }
    }
}

#[tokio::test]
async fn organizations_are_listed_at_the_same_time() {
    let server = MockServer::start().await;
    let (arrived, watch) = watch::channel(0);
    Mock::given(path_regex(r"^/(north|south)/_apis/git/repositories$"))
        .respond_with(Held { arrived })
        .mount(&server)
        .await;
    let held = provider(&server, &["north", "south"], None);
    arrive_together(load(&held, &query(PullRequestScope::Visible)), watch, 2).await;

    // A server of its own: the held requests still fly, and identical GETs in flight are shared.
    let server = MockServer::start().await;
    Mock::given(path_regex(r"^/(north|south)/_apis/git/repositories$"))
        .respond_with(repositories(&["Shop"]))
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
}

#[tokio::test]
async fn current_users_of_organizations_are_read_at_the_same_time() {
    let server = MockServer::start().await;
    let (arrived, watch) = watch::channel(0);
    Mock::given(path_regex(r"^/(north|south)/_apis/connectionData$"))
        .respond_with(Held { arrived })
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

    arrive_together(load(&provider, &query(PullRequestScope::CreatedByMe)), watch, 2).await;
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
