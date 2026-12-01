//! A repository list's person filter, offline: a scripted platform lists three pull requests of
//! one repository, each with its author and reviewers. One control sets role and person: its list
//! opens with the search focused, the role switches without closing it, typing narrows the
//! people and Enter picks one. The rows narrow, the button names the filter and its X lifts it;
//! "Me" is the connection's signed-in user, an emptied list says why and clears the filter in one
//! click, a search without a hit says so, and the choice survives a restart.

use std::sync::Arc;

use async_trait::async_trait;
use egui::Key;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use review_core::{
    Connection, ProviderKind, PullRequestQuery, PullRequestScope, PullRequestSummary, Result,
    ReviewVote, Reviewer, UserIdentity,
};
use review_store::{AppPaths, ListPerson, PersonRole};

use super::ReviewApp;
use super::walkthrough::{
    app_with, has, press, saved_paths, saved_settings, shows, type_into, wait_until,
};
use cv_runtime::route::Route;
use cv_testkit::provider::{Script, Scripted};
use cv_testkit::{ScratchDir, samples};

const CONNECTION_ID: &str = "acme";
const REPOSITORY: &str = "acme/widgets";
/// The rows' accessible names: number and title.
const BY_GRACE: &str = "1 Faster startup";
const BY_LINUS: &str = "2 Docs for widgets";
const BY_ME: &str = "3 Own fix";
/// The open list's search field.
const SEARCH: &str = "Search people";
/// The button's X.
const CLEAR: &str = "Remove person filter";

#[test]
fn the_person_filter_narrows_a_repository_list_and_survives_a_restart() {
    let scratch = ScratchDir::new("repository-person");
    let paths = saved_paths(&scratch, &[connection()]);
    let mut harness = open_repository(&paths);
    assert!(shows(&harness, BY_LINUS) && shows(&harness, BY_ME), "anyone's rows at first");

    // One control: the role, a search that has the keyboard, and the people.
    press(&mut harness, "Person: Anyone");
    assert!(
        harness.get_by_label(SEARCH).is_focused(),
        "the search has the keyboard once the list opens"
    );
    press(&mut harness, "Reviewed by");
    assert!(shows(&harness, SEARCH), "switching the role keeps the list open");
    type_into(&mut harness, SEARCH, "hop");
    assert!(
        shows(&harness, "Grace Hopper") && !shows(&harness, "Linus Torvalds"),
        "the search narrows the people"
    );
    harness.key_press(Key::Enter);
    wait_until(&mut harness, "the pull requests Grace reviews", |harness| {
        shows(harness, BY_LINUS) && !shows(harness, BY_GRACE) && !shows(harness, BY_ME)
    });
    assert!(shows(&harness, "Person: Reviewed by Grace Hopper"), "the button names the filter");
    assert!(!shows(&harness, SEARCH), "picking a person closes the list");
    let saved = saved_settings(&harness).list_filters;
    assert_eq!(saved.repository_role, PersonRole::ReviewedBy);
    assert!(
        matches!(&saved.repository_person, Some(ListPerson::Someone { id, .. }) if id == "2"),
        "{saved:?}"
    );

    // The X lifts the filter in one click.
    press(&mut harness, CLEAR);
    wait_until(&mut harness, "anyone's rows again", |harness| {
        shows(harness, BY_GRACE) && shows(harness, BY_LINUS) && shows(harness, BY_ME)
    });
    assert!(shows(&harness, "Person: Anyone") && !shows(&harness, CLEAR));

    // The user reviews none of them: the list says why and lifts the filter in one click.
    pick(&mut harness, "Person: Anyone", "Me");
    wait_until(&mut harness, "the emptied list's note", |harness| {
        has(harness, "No pull requests reviewed by Ada Lovelace here.")
    });
    press(&mut harness, "Clear person filter");
    wait_until(&mut harness, "anyone's rows again", |harness| {
        shows(harness, BY_GRACE) && shows(harness, BY_LINUS) && shows(harness, BY_ME)
    });
    assert_eq!(saved_settings(&harness).list_filters.repository_person, None);

    // A search without a hit says so and offers the way back.
    press(&mut harness, "Person: Anyone");
    type_into(&mut harness, SEARCH, "nobody");
    assert!(has(&harness, "No one matches"), "an empty search result says so");
    press(&mut harness, "Clear search");
    press(&mut harness, "Linus Torvalds");
    wait_until(&mut harness, "the pull requests Linus reviews", |harness| {
        shows(harness, BY_GRACE) && shows(harness, BY_ME) && !shows(harness, BY_LINUS)
    });
    drop(harness);

    let harness = open_repository(&paths);
    assert!(
        shows(&harness, "Person: Reviewed by Linus Torvalds"),
        "the button shows the saved choice after the restart"
    );
    assert!(!shows(&harness, BY_LINUS), "the saved choice narrows the rows after the restart");
}

/// The app on `paths`, on the repository's list once Grace's row is listed (it shows under every
/// filter this test leaves behind).
fn open_repository(paths: &AppPaths) -> Harness<'static, ReviewApp> {
    let builder = Harness::builder().with_size([1440.0, 900.0]).with_step_dt(0.25);
    let mut harness = app_with(builder, paths.clone(), |_, _| Arc::new(Scripted(RepositoryScript)));
    harness.state_mut().navigator.go(Route::RepositoryPullRequests {
        connection_id: CONNECTION_ID.to_owned(),
        repository_key: REPOSITORY.to_owned(),
    });
    wait_until(&mut harness, "the repository's rows", |harness| shows(harness, BY_GRACE));
    harness
}

/// Opens the picker named `picker` and picks `choice`.
fn pick(harness: &mut Harness<'_, ReviewApp>, picker: &str, choice: &str) {
    press(harness, picker);
    press(harness, choice);
}

fn connection() -> Connection {
    Connection {
        name: "Acme GitHub".to_owned(),
        ..samples::connection(
            CONNECTION_ID,
            ProviderKind::GitHub,
            ProviderKind::GitHub.default_base_url(),
        )
    }
}

fn person(id: &str, name: &str) -> UserIdentity {
    UserIdentity {
        id: id.to_owned(),
        display_name: name.to_owned(),
        login: Some(name.split(' ').next().unwrap_or(name).to_lowercase()),
        avatar_url: None,
    }
}

fn row(
    number: u64,
    title: &str,
    author: UserIdentity,
    reviewer: UserIdentity,
) -> PullRequestSummary {
    PullRequestSummary {
        title: title.to_owned(),
        author,
        reviewers: vec![Reviewer {
            identity: reviewer,
            vote: ReviewVote::None,
            is_required: false,
            is_group: false,
        }],
        ..samples::summary(REPOSITORY, number)
    }
}

/// Lists the repository's pull requests; the user is `samples::author` (Ada Lovelace).
struct RepositoryScript;

#[async_trait]
impl Script for RepositoryScript {
    async fn list_pull_requests(
        &self,
        query: &PullRequestQuery,
    ) -> Result<Vec<PullRequestSummary>> {
        if query.scope != PullRequestScope::Repository {
            return Ok(Vec::new());
        }
        let (grace, linus) = (person("2", "Grace Hopper"), person("3", "Linus Torvalds"));
        Ok(vec![
            row(1, "Faster startup", grace.clone(), linus.clone()),
            row(2, "Docs for widgets", linus.clone(), grace),
            row(3, "Own fix", samples::author(), linus),
        ])
    }
}
