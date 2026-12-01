//! A repository list's person filter, offline: a scripted platform lists three pull requests of
//! one repository, each with its author and reviewers. Picking "Created by" or "Reviewed by" and a
//! person narrows the rows, "Me" is the connection's signed-in user, an emptied list says why and
//! clears the filter in one click, and the choice survives a restart.

use std::sync::Arc;

use async_trait::async_trait;
use egui_kittest::Harness;
use review_core::{
    Connection, ProviderKind, PullRequestQuery, PullRequestScope, PullRequestSummary, Result,
    ReviewVote, Reviewer, UserIdentity,
};
use review_store::{AppPaths, ListPerson, PersonRole};

use super::ReviewApp;
use super::walkthrough::{app_with, has, press, saved_paths, saved_settings, shows, wait_until};
use cv_runtime::route::Route;
use cv_testkit::provider::{Script, Scripted};
use cv_testkit::{ScratchDir, samples};

const CONNECTION_ID: &str = "acme";
const REPOSITORY: &str = "acme/widgets";
/// The rows' accessible names: number and title.
const BY_GRACE: &str = "1 Faster startup";
const BY_LINUS: &str = "2 Docs for widgets";
const BY_ME: &str = "3 Own fix";

#[test]
fn the_person_filter_narrows_a_repository_list_and_survives_a_restart() {
    let scratch = ScratchDir::new("repository-person");
    let paths = saved_paths(&scratch, &[connection()]);
    let mut harness = open_repository(&paths);
    assert!(shows(&harness, BY_LINUS) && shows(&harness, BY_ME), "anyone's rows at first");

    pick(&mut harness, "Person: Anyone", "Grace Hopper");
    wait_until(&mut harness, "Grace's own pull requests", |harness| {
        shows(harness, BY_GRACE) && !shows(harness, BY_LINUS) && !shows(harness, BY_ME)
    });
    pick(&mut harness, "Role: Created by", "Reviewed by");
    wait_until(&mut harness, "the pull requests Grace reviews", |harness| {
        shows(harness, BY_LINUS) && !shows(harness, BY_GRACE) && !shows(harness, BY_ME)
    });
    let saved = saved_settings(&harness).list_filters;
    assert_eq!(saved.repository_role, PersonRole::ReviewedBy);
    assert!(
        matches!(&saved.repository_person, Some(ListPerson::Someone { id, .. }) if id == "2"),
        "{saved:?}"
    );

    // The user reviews none of them: the list says why and lifts the filter in one click.
    pick(&mut harness, "Person: Grace Hopper", "Me");
    wait_until(&mut harness, "the emptied list's note", |harness| {
        has(harness, "No pull requests reviewed by Ada Lovelace here.")
    });
    press(&mut harness, "Clear person filter");
    wait_until(&mut harness, "anyone's rows again", |harness| {
        shows(harness, BY_GRACE) && shows(harness, BY_LINUS) && shows(harness, BY_ME)
    });
    assert_eq!(saved_settings(&harness).list_filters.repository_person, None);
    assert!(shows(&harness, "Person: Anyone"));

    pick(&mut harness, "Person: Anyone", "Linus Torvalds");
    wait_until(&mut harness, "the pull requests Linus reviews", |harness| {
        shows(harness, BY_GRACE) && shows(harness, BY_ME) && !shows(harness, BY_LINUS)
    });
    drop(harness);

    let harness = open_repository(&paths);
    assert!(
        shows(&harness, "Role: Reviewed by") && shows(&harness, "Person: Linus Torvalds"),
        "the pickers show the saved choice after the restart"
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
