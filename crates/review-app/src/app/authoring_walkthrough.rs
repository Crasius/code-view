//! Opening and editing pull requests, offline: a GitHub connection answered by a scripted provider
//! that keeps what it was sent, so a created pull request opens and an edit shows on the next read.
//!
//! Follows the keyboard path the form is built for: Ctrl+N on a repository's list opens the form
//! with the repository, the latest branch, the default branch and a title from the branch filled
//! in; Ctrl+Enter creates and the new pull request opens. On a pull request the title, the target
//! branch and the description are each edited where they show, without moving the page, and each
//! save sends only its own part; Esc leaves without a request.
//! `cargo test -p review-app --bin CodeView authoring`

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use egui::{Key, Modifiers, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use review_core::{
    Branch, Connection, NewPullRequest, ProviderError, ProviderKind, PullRequestDetail,
    PullRequestEdit, Result,
};
use time::macros::datetime;

use super::ReviewApp;
use super::walkthrough::{app_with, has, press_role, saved_paths, saved_settings, wait_until};
use cv_runtime::route::{PullRequestKey, Route};
use cv_testkit::provider::{Script, Scripted};
use cv_testkit::{Clicks, Drags, ScratchDir, samples};

const CONNECTION: &str = "authoring";
const REPOSITORY: &str = "acme/app";
/// The number the scripted platform gives the first pull request it opens.
const CREATED: u64 = 42;
/// The open pull request the edit tests start on.
const OPEN: u64 = 7;
/// Its description as the platform holds it; the card leaves out the leading heading.
const DESCRIPTION: &str = "## Description\n\nCaches each widget once.";
/// What the card shows of it.
const BODY: &str = "Caches each widget once.";

/// What the scripted platform holds and was asked to do.
#[derive(Default)]
struct Host {
    created: Mutex<Vec<NewPullRequest>>,
    edits: Mutex<Vec<PullRequestEdit>>,
    details: Mutex<Vec<PullRequestDetail>>,
    /// The branch list fails while set.
    branches_fail: AtomicBool,
    /// How often the branches were asked for.
    branch_lists: AtomicUsize,
}

struct AuthoringScript(Arc<Host>);

fn branch(name: &str, day: u8, is_default: bool) -> Branch {
    let committed_at = datetime!(2026-12-01 10:00 UTC).replace_day(day).ok();
    Branch { name: name.to_owned(), committed_at, is_default }
}

/// A pull request the platform holds before any edit, with [`DESCRIPTION`].
fn shown(repo: &str, number: u64) -> PullRequestDetail {
    PullRequestDetail { description: DESCRIPTION.to_owned(), ..samples::detail(repo, number) }
}

#[async_trait]
impl Script for AuthoringScript {
    async fn branches(&self, _repo: &str, search: Option<&str>) -> Result<Vec<Branch>> {
        self.0.branch_lists.fetch_add(1, Ordering::SeqCst);
        cv_testkit::signal::notify();
        if self.0.branches_fail.load(Ordering::SeqCst) {
            return Err(ProviderError::Network("connection reset".to_owned()));
        }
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
            .unwrap_or_else(|| shown(repo, number)))
    }

    async fn create_pull_request(&self, repo: &str, pull_request: &NewPullRequest) -> Result<u64> {
        let mut detail = samples::detail(repo, CREATED);
        detail.summary.title.clone_from(&pull_request.title);
        detail.summary.source_branch.clone_from(&pull_request.source_branch);
        detail.summary.target_branch.clone_from(&pull_request.target_branch);
        self.0.details.lock().unwrap().push(detail);
        self.0.created.lock().unwrap().push(pull_request.clone());
        cv_testkit::signal::notify();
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
            details.push(shown(repo, number));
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
        cv_testkit::signal::notify();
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
    let create = harness.get_by_role_and_label(Role::Button, "Create pull request").rect();
    assert!(create.bottom() <= 600.0, "Create is in view without scrolling: {create:?}");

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
fn authoring_cancel_leaves_the_form_without_asking_and_keeps_the_draft() {
    let scratch = ScratchDir::new("authoring-cancel");
    let (mut harness, host) = start(&scratch);
    harness.state_mut().navigator.go(Route::RepositoryPullRequests {
        connection_id: CONNECTION.to_owned(),
        repository_key: REPOSITORY.to_owned(),
    });
    harness.step();
    harness.key_press_modifiers(Modifiers::COMMAND, Key::N);
    wait_until(&mut harness, "the form", |harness| title(harness).is_some_and(|t| !t.is_empty()));
    let editor = harness.get_by_role(Role::MultilineTextInput).rect();
    harness.click_at(editor);
    harness.run_steps(2);
    harness.get_by_role(Role::MultilineTextInput).type_text("Adds the login page.");
    harness.run_steps(2);

    press_role(&mut harness, Role::Button, "Cancel");
    wait_until(&mut harness, "back on the list", |harness| {
        matches!(harness.state().route, Route::RepositoryPullRequests { .. })
    });
    assert!(!has(&harness, "Discard draft?"), "leaving keeps the draft, so nothing to ask");
    assert!(host.created.lock().unwrap().is_empty(), "nothing was sent");

    harness.key_press_modifiers(Modifiers::COMMAND, Key::N);
    wait_until(&mut harness, "the draft again", |harness| {
        harness
            .query_by(|node| {
                node.role() == Role::MultilineTextInput
                    && node.value().is_some_and(|value| value.contains("Adds the login page."))
            })
            .is_some()
    });
}

/// The header's title field while it holds `text`.
fn title_field<'h>(
    harness: &'h Harness<'_, ReviewApp>,
    text: &'h str,
) -> Option<egui_kittest::Node<'h>> {
    harness.query_by(|node| node.role() == Role::TextInput && node.value().as_deref() == Some(text))
}

/// The pull request the edit tests start on, its title and description shown.
fn open_pull_request(harness: &mut Harness<'_, ReviewApp>) {
    harness.state_mut().navigator.go(Route::PullRequest(key(OPEN)));
    harness.step();
    wait_until(harness, "the pull request", |harness| {
        has(harness, "Change 7") && has(harness, BODY)
    });
}

/// Where the header ends: the top of the tab bar under it.
fn header_bottom(harness: &Harness<'_, ReviewApp>) -> f32 {
    harness.get_by_role_and_label(Role::Tab, "Overview").rect().top()
}

#[test]
fn authoring_e_edits_the_title_where_it_shows() {
    let scratch = ScratchDir::new("authoring-title");
    let (mut harness, host) = start(&scratch);
    open_pull_request(&mut harness);
    let label = harness.get_by_role_and_label(Role::Label, "Change 7").rect();
    let bottom = header_bottom(&harness);

    harness.key_press(Key::E);
    wait_until(&mut harness, "the title's field", |harness| {
        title_field(harness, "Change 7").is_some()
    });
    let field = title_field(&harness, "Change 7").unwrap().rect();
    // The field's text starts where the label's did, on the same line; the header keeps its height.
    assert!((field.left() + 8.0 - label.left()).abs() < 1.0, "{field:?} against {label:?}");
    assert!((field.center().y - label.center().y).abs() < 1.0, "{field:?} against {label:?}");
    assert_eq!(header_bottom(&harness), bottom, "the header keeps its height");

    title_field(&harness, "Change 7").unwrap().type_text(" v2");
    harness.run_steps(2);
    harness.key_press(Key::Enter);
    wait_until(&mut harness, "the new title shown", |harness| {
        has(harness, "Change 7 v2") && title_field(harness, "Change 7 v2").is_none()
    });
    let edits = host.edits.lock().unwrap().clone();
    assert_eq!(
        edits,
        [PullRequestEdit { title: Some("Change 7 v2".to_owned()), ..PullRequestEdit::default() }],
        "only the title is sent"
    );
}

#[test]
fn authoring_a_double_click_edits_the_title_and_esc_leaves_it() {
    let scratch = ScratchDir::new("authoring-title-esc");
    let (mut harness, host) = start(&scratch);
    open_pull_request(&mut harness);
    let label = harness.get_by_role_and_label(Role::Label, "Change 7").rect();
    harness.click_at(label);
    harness.run_steps(2);
    harness.click_at(label);
    wait_until(&mut harness, "the title's field", |harness| {
        title_field(harness, "Change 7").is_some()
    });
    title_field(&harness, "Change 7").unwrap().type_text(" draft");
    harness.run_steps(2);

    harness.key_press(Key::Escape);
    wait_until(&mut harness, "the label again", |harness| {
        title_field(harness, "Change 7 draft").is_none()
    });
    assert!(host.edits.lock().unwrap().is_empty(), "nothing was sent");
    assert!(!has(&harness, "Change 7 draft"), "the typed title is dropped");
    assert_eq!(harness.state().route, Route::PullRequest(key(OPEN)), "Esc left only the field");

    // `E` typed into the field is text, not the shortcut (rule egui).
    harness.key_press(Key::E);
    wait_until(&mut harness, "the field again", |harness| {
        title_field(harness, "Change 7").is_some()
    });
    title_field(&harness, "Change 7").unwrap().type_text("E");
    harness.run_steps(2);
    assert!(title_field(&harness, "Change 7E").is_some(), "typed, not a shortcut");
}

#[test]
fn authoring_the_pencil_by_the_target_branch_retargets_in_place() {
    let scratch = ScratchDir::new("authoring-target");
    let (mut harness, host) = start(&scratch);
    open_pull_request(&mut harness);
    let bottom = header_bottom(&harness);

    press_role(&mut harness, Role::Button, "Change target branch");
    wait_until(&mut harness, "the branch search", |harness| {
        harness.query_by_role_and_label(Role::SearchInput, "Search branches").is_some()
    });
    assert_eq!(header_bottom(&harness), bottom, "the list opens over the page");
    let search = harness.get_by_role_and_label(Role::SearchInput, "Search branches");
    assert!(search.accesskit_node().is_focused(), "the search has the keyboard");
    // The list opens on "Loading…" and must grow once the branches arrive (it kept the
    // loading height and cut the rows off).
    wait_until(&mut harness, "the branches", |harness| {
        harness.query_all_by_role(Role::ListBoxOption).count() > 1
    });
    harness.run_steps(2);
    let search = harness.get_by_role_and_label(Role::SearchInput, "Search branches").rect();
    let list = harness.ctx.memory(|memory| {
        let areas = memory.areas();
        areas
            .visible_layer_ids()
            .into_iter()
            .filter(|layer| layer.order == egui::Order::Foreground)
            .filter_map(|layer| memory.area_rect(layer.id))
            .find(|rect| rect.contains_rect(search))
            .expect("the list's area")
    });
    for option in harness.query_all_by_role(Role::ListBoxOption) {
        let label = option.accesskit_node().label();
        assert!(option.rect().max.y <= list.max.y, "{label:?} is cut off");
    }
    harness.get_by_role_and_label(Role::SearchInput, "Search branches").type_text("rel");
    harness.run_steps(2);
    harness.key_press(Key::Enter);
    wait_until(&mut harness, "the request", |harness| {
        harness.state().route == Route::PullRequest(key(OPEN)) && has(harness, "release")
    });
    let edits = host.edits.lock().unwrap().clone();
    assert_eq!(
        edits,
        [PullRequestEdit {
            target_branch: Some("release".to_owned()),
            ..PullRequestEdit::default()
        }],
        "only the target is sent"
    );
}

#[test]
fn authoring_a_failed_branch_list_says_so_in_the_list_and_lists_again_on_retry() {
    let scratch = ScratchDir::new("authoring-branch-failure");
    let (mut harness, host) = start(&scratch);
    host.branches_fail.store(true, Ordering::SeqCst);
    open_pull_request(&mut harness);

    press_role(&mut harness, Role::Button, "Change target branch");
    wait_until(&mut harness, "the failure in the list", |harness| {
        harness.query_by_label_contains("Branches could not be listed").is_some()
            || harness.query_by_label_contains("connection reset").is_some()
    });
    harness.run_steps(10);
    assert_eq!(host.branch_lists.load(Ordering::SeqCst), 1, "a failed list is not asked again");

    host.branches_fail.store(false, Ordering::SeqCst);
    press_role(&mut harness, Role::Button, "Retry");
    wait_until(&mut harness, "the branches", |harness| {
        harness.query_all_by_role(Role::ListBoxOption).count() > 1
    });
    assert_eq!(host.branch_lists.load(Ordering::SeqCst), 2, "Retry asked once more");
}

#[test]
fn authoring_the_description_is_edited_in_its_card_and_keeps_the_heading_it_hides() {
    let scratch = ScratchDir::new("authoring-description");
    let (mut harness, host) = start(&scratch);
    open_pull_request(&mut harness);
    let card_title = harness.get_by_role_and_label(Role::Label, "Description").rect();
    let body = harness.get_by_role_and_label(Role::Label, BODY).rect();

    press_role(&mut harness, Role::Button, "Edit description");
    // The editor holds what the card showed: the heading that repeats the card's title stays out.
    let source = |node: &egui_kittest::kittest::AccessKitNode<'_>| {
        node.role() == Role::MultilineTextInput
            && node.value().is_some_and(|value| value.starts_with(BODY))
    };
    wait_until(&mut harness, "the editor on the whole description", |harness| {
        harness.query_by(source).is_some()
    });
    let editor = harness.get_by(source).rect();
    assert_eq!(
        harness.get_by_role_and_label(Role::Label, "Description").rect(),
        card_title,
        "the card stays"
    );
    assert!(editor.top() > card_title.bottom(), "the editor sits in the card");
    // The text moves down by the editor's toolbar row only, and not sideways.
    assert!(editor.top() - body.top() < 48.0, "{body:?} against {editor:?}");
    assert!((editor.left() - body.left()).abs() < 1.0, "{body:?} against {editor:?}");

    harness.get_by(source).type_text(" Twice.");
    harness.run_steps(2);
    harness.key_press_modifiers(Modifiers::COMMAND, Key::Enter);
    wait_until(&mut harness, "the editor closed", |harness| harness.query_by(source).is_none());
    let edits = host.edits.lock().unwrap().clone();
    assert_eq!(edits.len(), 1, "one request");
    let sent = edits[0].description.as_deref().expect("the description");
    assert!(sent.starts_with("## Description\n\n"), "the hidden heading is put back: {sent:?}");
    assert!(sent.contains(BODY) && sent.trim_end().ends_with("Twice."), "{sent:?}");
    assert_eq!((&edits[0].title, &edits[0].target_branch), (&None, &None), "only the description");
}

#[test]
fn authoring_the_description_editor_keeps_the_height_its_grip_is_dragged_to() {
    let scratch = ScratchDir::new("authoring-description-height");
    let (mut harness, _host) = start(&scratch);
    open_pull_request(&mut harness);
    let source = |node: &egui_kittest::kittest::AccessKitNode<'_>| {
        node.role() == Role::MultilineTextInput
            && node.value().is_some_and(|value| value.starts_with(BODY))
    };
    let text_area = |harness: &Harness<'_, ReviewApp>| harness.get_by(source).rect().height();
    let open = |harness: &mut Harness<'_, ReviewApp>| {
        press_role(harness, Role::Button, "Edit description");
        wait_until(harness, "the editor", |harness| harness.query_by(source).is_some());
    };
    open(&mut harness);
    let grown = text_area(&harness);

    let grip = harness.get_by_role_and_label(Role::Splitter, "Resize text area").rect().center();
    harness.drag(grip, grip + egui::vec2(0.0, 120.0), 2);
    wait_until(&mut harness, "the height saved", |harness| {
        saved_settings(harness).panes.description_editor.is_some()
    });
    let dragged = text_area(&harness);
    assert!((dragged - (grown + 120.0)).abs() < 2.0, "{grown} dragged to {dragged}");
    let saved = saved_settings(&harness).panes.description_editor.expect("the height");
    assert!((saved - dragged).abs() < 2.0, "saved {saved}, shown {dragged}");

    // Closed and opened again, the editor keeps the height.
    harness.key_press(Key::Escape);
    wait_until(&mut harness, "the editor closed", |harness| harness.query_by(source).is_none());
    open(&mut harness);
    assert!((text_area(&harness) - dragged).abs() < 2.0, "the height holds");

    // A double-click on the grip lets it grow with the text again.
    let grip = harness.get_by_role_and_label(Role::Splitter, "Resize text area").rect().center();
    harness.hover_at(grip);
    harness.step();
    for _ in 0..2 {
        for pressed in [true, false] {
            harness.event(egui::Event::PointerButton {
                pos: grip,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
        }
        harness.step();
    }
    wait_until(&mut harness, "the reset saved", |harness| {
        saved_settings(harness).panes.description_editor.is_none()
    });
    assert!((text_area(&harness) - grown).abs() < 2.0, "back to {grown}");
}
