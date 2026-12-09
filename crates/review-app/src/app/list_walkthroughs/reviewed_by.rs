//! A GitHub repository page's "Reviewed by" filter finds the pull requests whose review is in, on
//! the scripted GitHub host: its REST listing names only the pending requests, and no other list
//! of the app names these reviews, so before the page's plan searched `reviewed-by:` they never
//! matched (the owner's report: "reviewed by filter funktioniert bei github nicht richtig").
//!
//! The world: one repository, four open pull requests by Ada (the user), Grace, Alan and Edsger,
//! each asking the next author. Grace's review of Alan's #3 and Ada's of Edsger's #4 are in, so
//! neither is asked any more, and neither row involves the user's own searches.

use review_store::{ListPerson, PersonRole};

use super::super::walkthrough::{shows, wait_until};
use super::hosts::{GitHubListHost, World};
use cv_runtime::route::Route;
use cv_testkit::ScratchDir;

const REPOSITORY: &str = "org-01/repo-01";
/// The host's GraphQL searches, as the request log names them.
const SEARCH: &str = "/api/graphql#search";

/// A row's accessible name: number and title.
fn row(number: u64) -> String {
    format!("{number} Change {number} of {REPOSITORY}")
}

/// Which of the four rows show.
fn shown(harness: &egui_kittest::Harness<'_, super::super::ReviewApp>) -> Vec<u64> {
    (1..=4).filter(|number| shows(harness, &row(*number))).collect()
}

/// Regression: "Reviewed by" a person or "Me" on a GitHub repository page shows the pull requests
/// whose review by them is in, beside the ones still asking them.
#[test]
fn reviewed_by_finds_reviews_that_are_in_on_a_github_repository_page() {
    let host = GitHubListHost::start(World::generated(1, 1, 4));
    host.script().change(|world| {
        for row in &mut world.rows {
            let reviewer = match row.summary.number {
                3 => "grace",
                4 => world.me.as_str(),
                _ => continue,
            };
            row.requested.clear();
            row.reviewed = vec![reviewer.to_owned()];
        }
    });
    let scratch = ScratchDir::new("reviewed-by-github");
    let mut harness = host.harness(&scratch);
    harness.state_mut().navigator.go(Route::RepositoryPullRequests {
        connection_id: "github".to_owned(),
        repository_key: REPOSITORY.to_owned(),
    });
    wait_until(&mut harness, "every row of the repository", |harness| {
        shown(harness) == [1, 2, 3, 4]
    });

    let filters = &mut harness.state_mut().services.settings.list_filters;
    filters.repository_role = PersonRole::ReviewedBy;
    filters.repository_person = Some(ListPerson::Someone {
        id: "2".to_owned(),
        login: Some("grace".to_owned()),
        display_name: "Grace Hopper".to_owned(),
    });
    // #1 still asks Grace; her review of #3 is in.
    wait_until(&mut harness, "the pull requests Grace reviews", |harness| shown(harness) == [1, 3]);

    harness.state_mut().services.settings.list_filters.repository_person = Some(ListPerson::Me);
    wait_until(&mut harness, "the pull request the user reviewed", |harness| shown(harness) == [4]);
    let log = host.script().log();
    for person in ["reviewed-by:grace repo:org-01/repo-01", "reviewed-by:@me repo:org-01/repo-01"] {
        assert!(!log.with_query(SEARCH, person).is_empty(), "the page searched {person}");
    }
}
