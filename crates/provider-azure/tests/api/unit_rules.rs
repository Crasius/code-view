//! The rules of the list units that the overview tests do not walk: the projects come from a
//! scope the token guide asks for, a role list names the role unit of every place not known whole,
//! and a walk keeps each pull request once.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};

use review_core::listing::{Keep, ListAsk, ListUnit, Truncated, UnitRequest};
use review_core::{Provider, PullRequestScope};
use serde_json::json;
use wiremock::matchers::{method, path, query_param, query_param_is_missing};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

use crate::overview::{
    ME, ME_LOGIN, Paged, list, load, mount_me, mount_projects, numbers, page, project_listing,
    pull_request, query,
};
use crate::support::{TOKEN, provider};

fn ids(units: &[ListUnit]) -> Vec<String> {
    units.iter().map(|unit| unit.id.to_string()).collect()
}

/// The projects come from "Repositories - List" (Code: Read), never from "Projects - List", whose
/// scope the token guide does not ask for: a token without it still lists the overview.
#[tokio::test]
async fn the_overview_needs_no_project_scope() {
    let server = MockServer::start().await;
    Mock::given(path("/north/_apis/projects"))
        .respond_with(ResponseTemplate::new(401))
        .expect(0)
        .mount(&server)
        .await;
    mount_projects(&server, "north", &["Web"]).await;
    project_listing("north", "Web")
        .respond_with(page(&[pull_request("Web", 4, "grace@north.example", "linus@north.example")]))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &["north"], Some(TOKEN));

    let rows = list(&provider, &query(PullRequestScope::Visible)).await.expect("the overview");
    assert_eq!(numbers(&rows), [4]);
}

/// A role list opened before "All", with the login known: the project's cut is not known yet, so
/// its role unit goes out beside its listing on the first load and finds the user's pull request
/// past the listing's first page.
#[tokio::test]
async fn a_role_list_opened_first_asks_the_role_of_a_project_not_known_whole() {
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
        .and(query_param_is_missing("searchCriteria.creatorId"))
        .and(query_param_is_missing("searchCriteria.reviewerId"))
        .respond_with(Paged { project: "Web", rows: 300 })
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &["north"], Some(TOKEN));
    provider.current_user().await.expect("the signed-in user");

    let created = query(PullRequestScope::CreatedByMe);
    assert_eq!(provider.list_units(&created).keep, Keep::AuthoredBy(ME_LOGIN.to_owned()));
    let mine = list(&provider, &created).await.expect("created by me");
    assert_eq!(numbers(&mine), [900], "the user's pull request past the first page");
}

/// Under a role with the login known, each repository names its listing, and its role unit while
/// the listing has not answered whole: a short page drops the role unit, a full one keeps it.
#[tokio::test]
async fn a_role_in_repositories_names_the_role_unit_until_the_listing_is_whole() {
    let server = MockServer::start().await;
    mount_me(&server, "north").await;
    let repository = |name: &str| {
        Mock::given(method("GET"))
            .and(path(format!("/north/Web/_apis/git/repositories/{name}/pullrequests")))
            .and(query_param_is_missing("searchCriteria.creatorId"))
    };
    repository("site").respond_with(page(&[pull_request("Web", 3, "x", "y")])).mount(&server).await;
    repository("app").respond_with(Paged { project: "Web", rows: 150 }).mount(&server).await;
    let provider = provider(&server, &["north"], Some(TOKEN));
    provider.current_user().await.expect("the signed-in user");

    let ask = ListAsk {
        repositories: vec!["north/Web/site".to_owned(), "north/Web/app".to_owned()],
        ..query(PullRequestScope::CreatedByMe)
    };
    let units = provider.list_units(&ask).units;
    assert_eq!(
        ids(&units),
        [
            "repo:north/Web/site:open",
            "repo:north/Web/site:created:open",
            "repo:north/Web/app:open",
            "repo:north/Web/app:created:open"
        ],
        "nothing is known whole yet"
    );
    let listings: Vec<UnitRequest> = units
        .into_iter()
        .filter(|unit| !unit.id.as_str().contains(":created:"))
        .map(UnitRequest::full)
        .collect();
    let answers = provider.load_units(&listings).await;
    assert!(answers.iter().all(|answer| answer.outcome.is_ok()), "both listings answer");
    assert_eq!(
        ids(&provider.list_units(&ask).units),
        ["repo:north/Web/site:open", "repo:north/Web/app:open", "repo:north/Web/app:created:open"],
        "site answered whole, app was cut"
    );
}

/// A project's pull requests newest first, and one more created once the walk asked past its first
/// page: the second page starts one row further back, so its first row repeats the first page's
/// last.
struct Shifting {
    walked: AtomicBool,
}

impl Respond for Shifting {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let is_later = request.url.query_pairs().any(|(key, value)| key == "$skip" && value != "0");
        if is_later {
            self.walked.store(true, Ordering::SeqCst);
        }
        let rows = if self.walked.load(Ordering::SeqCst) { 1_051 } else { 1_050 };
        Paged { project: "Web", rows }.respond(request)
    }
}

/// A role unit that walks its pages while a pull request is created keeps each pull request once,
/// and its cut counts the rows it shows.
#[tokio::test]
async fn a_role_walk_keeps_each_pull_request_once() {
    let server = MockServer::start().await;
    mount_projects(&server, "north", &["Web"]).await;
    Mock::given(method("GET"))
        .and(path("/north/_apis/connectionData"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({ "authenticatedUser": { "id": ME, "providerDisplayName": "Me" } }),
        ))
        .mount(&server)
        .await;
    project_listing("north", "Web")
        .and(query_param("searchCriteria.creatorId", ME))
        .respond_with(Shifting { walked: AtomicBool::new(false) })
        .expect(11)
        .mount(&server)
        .await;
    let provider = provider(&server, &["north"], Some(TOKEN));

    let answers = load(&provider, &query(PullRequestScope::CreatedByMe)).await;
    assert_eq!(
        ids_of(&answers),
        ["projects:north:created:each:open", "project:north/Web:created:open"]
    );
    let role = answers[1].outcome.as_ref().expect("the role unit answers");
    let unique: HashSet<u64> = role.rows.iter().map(|row| row.number).collect();
    assert_eq!(unique.len(), role.rows.len(), "each pull request once");
    // Ten pages of 100, the second one's first row a repeat (951), then the first page again
    // with the new one (1051): 1051 down to 52.
    assert_eq!(role.rows.len(), 1_000);
    assert_eq!(role.truncated, Some(Truncated { shown: 1_000, total: None }));
}

fn ids_of(answers: &[review_core::listing::UnitAnswer]) -> Vec<String> {
    answers.iter().map(|answer| answer.unit.to_string()).collect()
}
