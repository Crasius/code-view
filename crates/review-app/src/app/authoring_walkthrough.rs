//! Opening and editing pull requests, offline: a GitHub connection answered by a scripted provider
//! that keeps what it was sent, so a created pull request opens and an edit shows on the next read.
//!
//! Follows the keyboard path the form is built for: Ctrl+N on a repository's list opens the form
//! with the repository, the latest branch, the default branch and a title from the branch filled
//! in; Ctrl+Enter creates and the new pull request opens. On a pull request `E` opens the editor on
//! what the page shows; a new target picked by typing in the branch list and Ctrl+Enter save only
//! the changed parts, which the header shows. Esc leaves without a request.
//! `cargo test -p review-app --bin CodeView authoring`

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use egui::{Key, Modifiers, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use review_core::{
    Branch, Connection, NewPullRequest, ProviderKind, PullRequestDetail, PullRequestEdit, Result,
};
use time::macros::datetime;

use super::ReviewApp;
use super::walkthrough::{app_with, has, press_role, saved_paths, wait_until};
use cv_runtime::route::{PullRequestKey, Route};
use cv_testkit::provider::{Script, Scripted};
use cv_testkit::{ScratchDir, samples};

const CONNECTION: &str = "authoring";
const REPOSITORY: &str = "acme/app";
/// The number the scripted platform gives the first pull request it opens.
const CREATED: u64 = 42;
/// The open pull request the edit tests start on.
const OPEN: u64 = 7;

/// What the scripted platform holds and was asked to do.
#[derive(Default)]
struct Host {
    created: Mutex<Vec<NewPullRequest>>,
    edits: Mutex<Vec<PullRequestEdit>>,
    details: Mutex<Vec<PullRequestDetail>>,
}

struct AuthoringScript(Arc<Host>);

fn branch(name: &str, day: u8, is_default: bool) -> Branch {
    let committed_at = datetime!(2026-12-01 10:00 UTC).replace_day(day).ok();
    Branch { name: name.to_owned(), committed_at, is_default }
}

#[async_trait]
impl Script for AuthoringScript {
    async fn branches(&self, _repo: &str, search: Option<&str>) -> Result<Vec<Branch>> {
        let all = vec![
            branch("main", 9, true),
            branch("feature/add-login-page", 12, false),
            branch("fix/null-check", 10, false),
            branch("release", 3, false),
        ];
        Ok(all
            .into_iter()
            .filter(|branch| search.is_none_or(|search| branch.name.contains(search)))
            .collect())
    }

    async fn pull_request(&self, repo: &str, number: u64) -> Result<PullRequestDetail> {
        let details = self.0.details.lock().unwrap();
        Ok(details
            .iter()
            .find(|detail| detail.summary.number == number)
            .cloned()
            .unwrap_or_else(|| samples::detail(repo, number)))
    }

    async fn create_pull_request(&self, repo: &str, pull_request: &NewPullRequest) -> Result<u64> {
        let mut detail = samples::detail(repo, CREATED);
        detail.summary.title.clone_from(&pull_request.title);
        detail.summary.source_branch.clone_from(&pull_request.source_branch);
        detail.summary.target_branch.clone_from(&pull_request.target_branch);
        self.0.details.lock().unwrap().push(detail);
        self.0.created.lock().unwrap().push(pull_request.clone());
        Ok(CREATED)
    }

    async fn edit_pull_request(
        &self,
        repo: &str,
        number: u64,
        edit: &PullRequestEdit,
    ) -> Result<()> {
        let mut details = self.0.details.lock().unwrap();
        if !details.iter().any(|detail| detail.summary.number == number) {
            details.push(samples::detail(repo, number));
        }
        let detail = details.iter_mut().find(|detail| detail.summary.number == number).unwrap();
        if let Some(title) = &edit.title {
            detail.summary.title.clone_from(title);
        }
        if let Some(target) = &edit.target_branch {
            detail.summary.target_branch.clone_from(target);
        }
        if let Some(description) = &edit.description {
            detail.description.clone_from(description);
        }
        self.0.edits.lock().unwrap().push(edit.clone());
        Ok(())
    }
}

fn start(scratch: &ScratchDir) -> (Harness<'static, ReviewApp>, Arc<Host>) {
    let host = Arc::new(Host::default());
    let script_host = host.clone();
    let connection = Connection {
        name: "Acme".to_owned(),
        token: Some("scripted".to_owned()),
        ..samples::connection(CONNECTION, ProviderKind::GitHub, "https://github.com")
    };
    let builder = Harness::builder().with_size([1280.0, 860.0]).with_step_dt(1.0 / 30.0);
    let harness = app_with(builder, saved_paths(scratch, &[connection]), move |_, _| {
        Arc::new(Scripted(AuthoringScript(script_host.clone())))
    });
    (harness, host)
}

fn key(number: u64) -> PullRequestKey {
    PullRequestKey {
        connection_id: CONNECTION.to_owned(),
        repository_key: REPOSITORY.to_owned(),
        number,
    }
}

/// The value of the field named "Title", once it shows.
fn title(harness: &Harness<'_, ReviewApp>) -> Option<String> {
    harness.query_by_role_and_label(Role::TextInput, "Title").and_then(|field| field.value())
}

/// The combo box named `name` shows `value`.
fn picked(harness: &Harness<'_, ReviewApp>, name: &str, value: &str) -> bool {
    harness.query_by_role_and_label(Role::ComboBox, &format!("{name}: {value}")).is_some()
}

#[test]
fn authoring_ctrl_n_fills_in_everything_and_ctrl_enter_opens_the_new_pull_request() {
    let scratch = ScratchDir::new("authoring-create");
    let (mut harness, host) = start(&scratch);
    harness.state_mut().navigator.go(Route::RepositoryPullRequests {
        connection_id: CONNECTION.to_owned(),
        repository_key: REPOSITORY.to_owned(),
    });
    harness.step();

    harness.key_press_modifiers(Modifiers::COMMAND, Key::N);
    wait_until(&mut harness, "the form, filled in", |harness| {
        harness.state().route == Route::NewPullRequest
            && title(harness).as_deref() == Some("Add login page")
    });
    assert!(picked(&harness, "Repository", REPOSITORY), "the list's repository");
    assert!(picked(&harness, "Source branch", "feature/add-login-page"), "the latest branch");
    assert!(picked(&harness, "Target branch", "main"), "the default branch");
    assert!(
        !harness
            .get_by_role_and_label(Role::Button, "Create pull request")
            .accesskit_node()
            .is_disabled(),
        "a pull request needs no description"
    );

    // At the narrowest window the app allows (`main.rs`) the pickers shrink and keep one row.
    harness.set_size(egui::vec2(960.0, 600.0));
    harness.run_steps(3);
    let row =
        |name: &str| harness.get_by_role_and_label(Role::ComboBox, name).rect().center().y.round();
    assert_eq!(
        row("Source branch: feature/add-login-page"),
        row("Target branch: main"),
        "source and target on one row"
    );

    harness.key_press_modifiers(Modifiers::COMMAND, Key::Enter);
    wait_until(&mut harness, "the new pull request", |harness| {
        harness.state().route == Route::PullRequest(key(CREATED))
    });
    let created = host.created.lock().unwrap().clone();
    assert_eq!(created.len(), 1, "one request");
    assert_eq!(created[0].source_branch, "feature/add-login-page");
    assert_eq!(created[0].target_branch, "main");
    assert_eq!(created[0].title, "Add login page");
    assert!(!created[0].is_draft);
}

#[test]
fn authoring_names_a_missing_title_and_sends_nothing() {
    let scratch = ScratchDir::new("authoring-missing");
    let (mut harness, host) = start(&scratch);
    harness.state_mut().navigator.go(Route::RepositoryPullRequests {
        connection_id: CONNECTION.to_owned(),
        repository_key: REPOSITORY.to_owned(),
    });
    harness.step();
    harness.key_press_modifiers(Modifiers::COMMAND, Key::N);
    wait_until(&mut harness, "the derived title", |harness| {
        title(harness).is_some_and(|t| !t.is_empty())
    });

    // The title has the keyboard: select it all and delete it.
    harness.key_press_modifiers(Modifiers::COMMAND, Key::A);
    harness.key_press(Key::Backspace);
    harness.run_steps(2);
    harness.key_press_modifiers(Modifiers::COMMAND, Key::Enter);
    wait_until(&mut harness, "the missing title named", |harness| {
        has(harness, "A pull request needs a title.")
    });
    assert_eq!(harness.state().route, Route::NewPullRequest, "the form stays");
    assert!(host.created.lock().unwrap().is_empty(), "nothing was sent");

    // Esc leaves the form; the list shows again.
    harness.key_press(Key::Escape);
    wait_until(&mut harness, "back on the list", |harness| {
        matches!(harness.state().route, Route::RepositoryPullRequests { .. })
    });
}

#[test]
fn authoring_e_edits_title_and_target_and_saves_only_what_changed() {
    let scratch = ScratchDir::new("authoring-edit");
    let (mut harness, host) = start(&scratch);
    harness.state_mut().navigator.go(Route::PullRequest(key(OPEN)));
    harness.step();
    wait_until(&mut harness, "the pull request's title", |harness| has(harness, "Change 7"));

    harness.key_press(Key::E);
    wait_until(&mut harness, "the editor on the shown title", |harness| {
        title(harness).as_deref() == Some("Change 7")
    });
    harness.get_by_role_and_label(Role::TextInput, "Title").type_text(" v2");
    harness.run_steps(2);
    assert!(
        !harness.get_by_role_and_label(Role::Button, "Save").accesskit_node().is_disabled(),
        "an empty description does not block saving"
    );

    // The target by keyboard: open the list, type, Enter.
    press_role(&mut harness, Role::ComboBox, "Target branch: main");
    wait_until(&mut harness, "the branch search", |harness| {
        harness.query_by_role_and_label(Role::SearchInput, "Search branches").is_some()
    });
    harness.get_by_role_and_label(Role::SearchInput, "Search branches").type_text("rel");
    harness.run_steps(2);
    harness.key_press(Key::Enter);
    wait_until(&mut harness, "the new target", |harness| {
        picked(harness, "Target branch", "release")
    });

    harness.key_press_modifiers(Modifiers::COMMAND, Key::Enter);
    wait_until(&mut harness, "the editor closed after saving", |harness| {
        harness.query_by_role_and_label(Role::TextInput, "Title").is_none()
    });
    let edits = host.edits.lock().unwrap().clone();
    assert_eq!(edits.len(), 1, "one request");
    assert_eq!(edits[0].title.as_deref(), Some("Change 7 v2"));
    assert_eq!(edits[0].target_branch.as_deref(), Some("release"));
    assert_eq!(edits[0].description, None, "the untouched description is not sent");
    wait_until(&mut harness, "the header shows the new title", |harness| {
        has(harness, "Change 7 v2")
    });
}

#[test]
fn authoring_esc_leaves_the_editor_without_a_request() {
    let scratch = ScratchDir::new("authoring-esc");
    let (mut harness, host) = start(&scratch);
    harness.state_mut().navigator.go(Route::PullRequest(key(OPEN)));
    harness.step();
    wait_until(&mut harness, "the pull request's title", |harness| has(harness, "Change 7"));
    harness.key_press(Key::E);
    wait_until(&mut harness, "the editor", |harness| title(harness).is_some());
    harness.get_by_role_and_label(Role::TextInput, "Title").type_text(" draft");
    harness.run_steps(2);

    harness.key_press(Key::Escape);
    wait_until(&mut harness, "the editor closed", |harness| title(harness).is_none());
    assert!(host.edits.lock().unwrap().is_empty(), "nothing was sent");
    assert!(!has(&harness, "Change 7 draft"), "the typed title is dropped");

    // `E` typed into a text field is text, not the shortcut (rule egui): the editor's own field.
    harness.key_press(Key::E);
    wait_until(&mut harness, "the editor again", |harness| title(harness).is_some());
    harness.get_by_role_and_label(Role::TextInput, "Title").type_text("E");
    harness.run_steps(2);
    assert_eq!(title(&harness).as_deref(), Some("Change 7E"), "typed, not a shortcut");
}
