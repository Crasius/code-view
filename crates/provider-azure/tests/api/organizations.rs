//! A connection that names several organizations lists them at the same time and each on its own,
//! and a unit that fails fails alone; behind a 404 of the organization route an organization is
//! listed per project through documented requests (module doc of `pull_requests/units.rs`).

use std::time::Duration;

use review_core::PullRequestScope;
use review_core::listing::{AnswerKind, Truncated};
use tokio::sync::watch;
use wiremock::matchers::{path, path_regex, query_param};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

use crate::overview::{
    ME, Paged, ids, load, load_one, mount_me, mount_projects, organization_listing, page,
    project_listing, pull_request, query, received,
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
    Mock::given(path_regex(r"^/(north|south)/_apis/git/pullrequests$"))
        .respond_with(Held { arrived })
        .mount(&server)
        .await;
    let held = provider(&server, &["north", "south"], None);
    arrive_together(load(&held, &query(PullRequestScope::Visible)), watch, 2).await;
}

#[tokio::test]
async fn current_users_of_organizations_are_read_at_the_same_time() {
    let server = MockServer::start().await;
    let (arrived, watch) = watch::channel(0);
    Mock::given(path_regex(r"^/(north|south)/_apis/connectionData$"))
        .respond_with(Held { arrived })
        .mount(&server)
        .await;
    let provider = provider(&server, &["north", "south"], Some(TOKEN));

    arrive_together(load(&provider, &query(PullRequestScope::CreatedByMe)), watch, 2).await;
}

/// Regression (C18): an organization whose list fails (500) fails alone: each of its units fails
/// with the host's status, and the other organization's rows stay its answer.
#[tokio::test]
async fn one_failing_organization_keeps_the_others() {
    let server = MockServer::start().await;
    mount_me(&server, "north").await;
    mount_me(&server, "south").await;
    organization_listing("north").respond_with(ResponseTemplate::new(500)).mount(&server).await;
    organization_listing("south")
        .respond_with(page(&[pull_request("Api", 2, "grace", "linus")]))
        .mount(&server)
        .await;
    let provider = provider(&server, &["north", "south"], Some(TOKEN));

    let answers = load(&provider, &query(PullRequestScope::Visible)).await;
    assert_eq!(
        ids(&answers),
        [
            "org:north:created:open",
            "org:north:review:open",
            "org:north:all:open",
            "org:south:created:open",
            "org:south:review:open",
            "org:south:all:open"
        ]
    );
    for answer in &answers[..3] {
        let failed = answer.outcome.as_ref().err().and_then(review_core::ProviderError::status);
        assert_eq!(failed, Some(500), "{} fails", answer.unit);
    }
    for answer in &answers[3..] {
        let rows = answer.outcome.as_ref().expect("south still answers");
        assert_eq!(rows.rows.iter().map(|row| row.number).collect::<Vec<_>>(), [2]);
    }
}

/// A walk whose second page fails fails the deep unit; the page unit's rows stand.
#[tokio::test]
async fn a_failing_walk_keeps_the_first_page() {
    let server = MockServer::start().await;
    organization_listing("north")
        .and(query_param("$skip", "100"))
        .respond_with(ResponseTemplate::new(500))
        .with_priority(1)
        .mount(&server)
        .await;
    organization_listing("north")
        .respond_with(Paged { project: "Web", rows: 250 })
        .mount(&server)
        .await;
    let provider = provider(&server, &["north"], None);

    let answers = load(&provider, &query(PullRequestScope::Visible)).await;
    assert_eq!(ids(&answers), ["org:north:all:open", "org:north:deep:open"]);
    let rows = answers[0].outcome.as_ref().expect("the page stands");
    assert_eq!(rows.rows.len(), 100);
    let failed = answers[1].outcome.as_ref().err().and_then(review_core::ProviderError::status);
    assert_eq!(failed, Some(500), "the deep unit fails");
}

/// Behind a 404 of the organization route the same `org:` units answer no rows and find one
/// project unit each per project, asked through the documented project list (a role with
/// `creatorId`); the deep unit answers nothing, and the next load sends nothing to the
/// organization route.
#[tokio::test]
async fn an_organization_without_the_organization_list_is_listed_per_project() {
    let server = MockServer::start().await;
    Mock::given(path("/north/_apis/git/pullrequests"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;
    mount_projects(&server, "north", &["Web", "Api"]).await;
    mount_me(&server, "north").await;
    for project in ["Web", "Api"] {
        project_listing("north", project)
            .and(query_param("searchCriteria.creatorId", ME))
            .respond_with(page(&[pull_request(project, 9, "ada", "x")]))
            .with_priority(1)
            .mount(&server)
            .await;
        project_listing("north", project)
            .respond_with(page(&[pull_request(project, 3, "grace", "linus")]))
            .mount(&server)
            .await;
    }
    let provider = provider(&server, &["north"], Some(TOKEN));

    let answers = load(&provider, &query(PullRequestScope::Visible)).await;
    assert_eq!(
        ids(&answers),
        [
            "org:north:created:open",
            "org:north:review:open",
            "org:north:all:open",
            "project:north/Web:created:open",
            "project:north/Api:created:open",
            "project:north/Web:review:open",
            "project:north/Api:review:open",
            "project:north/Web:all:open",
            "project:north/Api:all:open"
        ]
    );
    let all = answers[2].outcome.as_ref().expect("the organization unit answers");
    assert!(all.rows.is_empty(), "no rows of its own");
    assert_eq!(all.kind, AnswerKind::Full, "the project units replace what it found");
    // Finding 3: the user's own project units come first, as the role units do on the route.
    let found = |at: usize| -> Vec<String> {
        let rows = answers[at].outcome.as_ref().expect("the organization unit answers");
        rows.found
            .iter()
            .map(|unit| format!("{} {:?} {:?}", unit.id, unit.rank, unit.kind))
            .collect()
    };
    assert_eq!(
        found(0),
        [
            "project:north/Web:created:open Mine Project",
            "project:north/Api:created:open Mine Project"
        ]
    );
    assert_eq!(
        found(1),
        [
            "project:north/Web:review:open Mine Project",
            "project:north/Api:review:open Mine Project"
        ]
    );
    assert_eq!(
        found(2),
        ["project:north/Web:all:open Rest Project", "project:north/Api:all:open Rest Project"]
    );
    let created = answers[3].outcome.as_ref().expect("a project role unit answers");
    assert_eq!(created.rows.iter().map(|row| row.number).collect::<Vec<_>>(), [9]);
    let deep = load_one(&provider, "org:north:deep:open").await;
    let deep = deep.outcome.expect("the deep unit answers");
    assert!(deep.rows.is_empty() && deep.found.is_empty(), "the deep unit answers nothing");

    let before = received(&server, "/north/_apis/git/pullrequests").await;
    load(&provider, &query(PullRequestScope::Visible)).await;
    assert_eq!(received(&server, "/north/_apis/git/pullrequests").await, before, "remembered");
}

/// Both routes answer 404: no such organization. The unit fails with the 404 and nothing is
/// remembered, so the next load asks the organization route again.
#[tokio::test]
async fn an_unknown_organization_is_not_found() {
    let server = MockServer::start().await;
    for route in ["/north/_apis/git/pullrequests", "/north/_apis/git/repositories"] {
        Mock::given(path(route)).respond_with(ResponseTemplate::new(404)).mount(&server).await;
    }
    let provider = provider(&server, &["north"], None);

    for _ in 0..2 {
        let answers = load(&provider, &query(PullRequestScope::Visible)).await;
        assert_eq!(ids(&answers), ["org:north:all:open"]);
        let failed = answers[0].outcome.as_ref().err().and_then(review_core::ProviderError::status);
        assert_eq!(failed, Some(404));
    }
    assert_eq!(received(&server, "/north/_apis/git/pullrequests").await, 2);
}

/// Regression (finding 5): the deep unit answered an empty full list to any 404 of the
/// organization route, without asking anything, so a removed organization or a 404 the page unit
/// had not confirmed dropped up to 900 rows. Before the organization is remembered without the
/// route, the deep unit's 404 is its failure; it asks no repository list and remembers nothing.
#[tokio::test]
async fn the_deep_unit_fails_on_a_404_the_page_did_not_confirm() {
    let server = MockServer::start().await;
    for route in ["/north/_apis/git/pullrequests", "/north/_apis/git/repositories"] {
        Mock::given(path(route)).respond_with(ResponseTemplate::new(404)).mount(&server).await;
    }
    mount_projects(&server, "south", &["Web"]).await;
    Mock::given(path("/south/_apis/git/pullrequests"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;
    let provider = provider(&server, &["north", "south"], None);

    for organization in ["north", "south"] {
        let deep = load_one(&provider, &format!("org:{organization}:deep:open")).await;
        let failed = deep.outcome.err().and_then(|error| error.status());
        assert_eq!(failed, Some(404), "{organization}: the deep unit fails");
        let repositories = format!("/{organization}/_apis/git/repositories");
        assert_eq!(received(&server, &repositories).await, 0, "{organization}: nothing asked");
    }
    load_one(&provider, "org:south:deep:open").await;
    assert_eq!(received(&server, "/south/_apis/git/pullrequests").await, 2, "nothing remembered");
}

/// Regression (finding 5): a 404 from a later page of a walk counted as "no organization route",
/// so an organization whose first page had just answered was listed per project for the rest of
/// the process. Only the first request decides: the walk's unit fails, and nothing is remembered.
#[tokio::test]
async fn a_404_after_the_first_page_fails_the_walk_alone() {
    let server = MockServer::start().await;
    mount_me(&server, "north").await;
    mount_projects(&server, "north", &["Web"]).await;
    organization_listing("north")
        .and(query_param("$skip", "100"))
        .respond_with(ResponseTemplate::new(404))
        .with_priority(1)
        .mount(&server)
        .await;
    organization_listing("north")
        .respond_with(Paged { project: "Web", rows: 150 })
        .mount(&server)
        .await;
    let provider = provider(&server, &["north"], Some(TOKEN));

    for id in ["org:north:created:open", "org:north:deep:open"] {
        let answer = load_one(&provider, id).await;
        let failed = answer.outcome.err().and_then(|error| error.status());
        assert_eq!(failed, Some(404), "{id} fails");
    }
    assert_eq!(received(&server, "/north/_apis/git/repositories").await, 0, "no switch");
    let page = load_one(&provider, "org:north:all:open").await;
    let page = page.outcome.expect("the organization route still lists");
    assert_eq!((page.rows.len(), page.kind), (100, AnswerKind::Full));
}

/// Behind the 404 a project unit that answers 404 (a project deleted, renamed or taken from the
/// token) drops the kept project names, so the next organization answer reads them anew.
#[tokio::test]
async fn a_missing_project_asks_the_repository_list_again() {
    let server = MockServer::start().await;
    Mock::given(path("/north/_apis/git/pullrequests"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;
    mount_projects(&server, "north", &["Web"]).await;
    project_listing("north", "Web").respond_with(ResponseTemplate::new(404)).mount(&server).await;
    let provider = provider(&server, &["north"], Some(TOKEN));

    let all = load_one(&provider, "org:north:all:open").await;
    assert_eq!(all.outcome.expect("found").found.len(), 1);
    let project = load_one(&provider, "project:north/Web:all:open").await;
    assert_eq!(project.outcome.err().and_then(|error| error.status()), Some(404));
    load_one(&provider, "org:north:all:open").await.outcome.expect("found again");
    assert_eq!(received(&server, "/north/_apis/git/repositories").await, 2, "read anew");
}

/// Behind the 404 a project whose page came back full says so: the host names no total, so a full
/// page is the sign of more; a short page is the whole project.
#[tokio::test]
async fn a_project_over_its_row_limit_says_truncated() {
    let server = MockServer::start().await;
    Mock::given(path("/north/_apis/git/pullrequests"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;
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

    let web = load_one(&provider, "project:north/Web:all:open").await.outcome.expect("Web");
    let api = load_one(&provider, "project:north/Api:all:open").await.outcome.expect("Api");
    assert_eq!(web.truncated, Some(Truncated { shown: 100, total: None }), "Web is cut at 100");
    assert_eq!(api.truncated, None, "Api is whole");
}
