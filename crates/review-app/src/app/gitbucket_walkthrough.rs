//! A GitBucket pull request, offline: a GitBucket connection with a path prefix answered by a
//! scripted provider with GitBucket's capabilities (no votes, no resolving, its assignees as the
//! reviewers, merge, squash and rebase) and a local git origin. Comments on diff lines, the merge
//! state, marking a draft ready and changing the assignees go through GitBucket's web pages, which
//! need the connection's password: the script declares them as the provider does with and without
//! one. Pull request 1 has one general comment, is assigned to dave, and merges; GitBucket refuses
//! to merge 2, which has conflicts; 5 has two commit statuses, one failed.
//!
//! Without the password, checks that the page offers only what GitBucket can do: no vote button,
//! the Assignees card names the assignee read only (no vote, no add, no remove, no "Assign me")
//! and leads to the password, no thread status, Resolve or Active/Resolved filter,
//! no draft entries in the header menu, no auto-merge and no "Add comment" on diff lines, where a
//! quiet strip leads to the password instead; while a general comment posts, the labels can be
//! edited, the header offers "Close" and the merge button merges. The merge card says the merge
//! state needs the password and leads to it, and a refused merge shows on the button. With the
//! password, a comment written on a diff line posts with its anchor and shows as a thread on the
//! line, the card tells the merge state, and a draft offers "Publish" only; the list row names the
//! assignee, and the Assignees card assigns and unassigns. GitBucket runs no CI of its own: the
//! commit statuses show as checks in a "Checks" tab, and nothing names a pipeline, a job, a log or
//! a rerun. Pull request 3 embeds an attachment GitBucket shows to signed-in browsers only: with
//! no password saved, its card says why in full, leading with the browser, and offers "Add
//! password", which opens the sign-in step at the password field. Pull request 4 embeds two
//! whose sign-in GitBucket refused: the access banner says so once, and its fix opens the step at the password too.
//! `cargo test -p review-app --bin CodeView app::gitbucket_walkthrough`

use std::sync::{Arc, LazyLock, Mutex};

use async_trait::async_trait;
use egui::{Role, pos2};
use egui_kittest::Harness;
use egui_kittest::kittest::{AccessKitNode, NodeT, Queryable};
use review_core::http::image::{Body, Validators};
use review_core::listing::ListAsk;
use review_core::{
    AccessProblem, Capabilities, Connection, DraftToggle, GitRemote, MergeOptions, MergeStatus,
    MergeStrategy, NewThread, PipelineRun, ProblemAction, ProviderError, ProviderKind,
    PullRequestDetail, PullRequestSummary, Result, ReviewThread, ReviewVote, Reviewer, RunStatus,
    RunningLogs, ThreadComment, ThreadStatus, UserIdentity,
};

use super::ReviewApp;
use super::scripted_platforms::{Origin, origin};
use super::walkthrough::{
    app_with, files_tab, has, hover_until_add_comment, open_in_tree, press, press_button,
    press_role, pump, reads_whole, reads_whole_at, saved_paths, shows, type_into, wait_for_diff,
    wait_until,
};
use cv_runtime::route::{PullRequestKey, Route};
use cv_services::self_review;
use cv_testkit::provider::{Script, Scripted};
use cv_testkit::{Clicks, ScratchDir, samples};

const CONNECTION: &str = "gb";
const BASE_URL: &str = "https://git.example.com/gitbucket";
const REPOSITORY: &str = "acme/site";
const COMMENT: &str = "Please keep the old name working.";
const ATTACHMENT: &str =
    "https://git.example.com/gitbucket/acme/site/_attached/179741190734233a55d3pUq";
/// Two attachments whose sign-in GitBucket refused.
const REFUSED: [&str; 2] = [
    "https://git.example.com/gitbucket/acme/site/_attached/1797412251781Kz1tof5Zyr",
    "https://git.example.com/gitbucket/acme/site/_attached/1797412704352oTUkKiqjIE",
];
const REFUSED_TITLE: &str = "GitBucket refused the password saved for this connection.";

/// What GitBucket can do on a connection without its password, as the provider declares it.
static WITHOUT_PASSWORD: LazyLock<Capabilities> = LazyLock::new(|| Capabilities {
    votes: Vec::new(),
    merge_strategies: vec![MergeStrategy::Merge, MergeStrategy::Squash, MergeStrategy::Rebase],
    labels: review_core::LabelSupport::Catalog,
    running_logs: RunningLogs::WhenFinished,
    line_comments: false,
    thread_status: false,
    reviewers: false,
    reopen: true,
    draft_toggle: DraftToggle::None,
    needs_password: true,
});

/// What GitBucket can do with the password, through its web pages.
static WITH_PASSWORD: LazyLock<Capabilities> = LazyLock::new(|| Capabilities {
    line_comments: true,
    reviewers: true,
    reopen: true,
    draft_toggle: DraftToggle::PublishOnly,
    needs_password: false,
    ..WITHOUT_PASSWORD.clone()
});

/// The comments, merges, draft toggles and assignee changes the scripted provider was asked for,
/// and the line comments and assignees of pull request 1 it keeps.
#[derive(Default)]
struct Calls {
    comments: Mutex<Vec<NewThread>>,
    merges: Mutex<Vec<MergeOptions>>,
    drafts: Mutex<Vec<bool>>,
    line_threads: Mutex<Vec<ReviewThread>>,
    assignees: Mutex<Vec<String>>,
    assignee_changes: Mutex<Vec<String>>,
}

#[test]
fn gitbucket_pull_request_offers_only_what_gitbucket_can_do() {
    let scratch = ScratchDir::new("gitbucket-page");
    let (mut harness, calls) = start(&scratch);
    open(&mut harness, 1);
    wait_until(&mut harness, "the overview with its comment", |harness| {
        has(harness, "Rename the login page") && has(harness, "Ship it once the build passes.")
    });
    wait_until(&mut harness, "the merge button", |harness| button(harness, "Merge commit"));

    // What GitBucket lacks is not offered.
    for label in ["Approve", "More votes", self_review::LABEL, "Assign me", "Resolve", "Reopen"] {
        assert!(!button(&harness, label), "no {label:?} on GitBucket");
    }
    // The assignee is GitBucket's reviewer, named so: without a vote, changed only with the
    // password, which the card leads to.
    assert!(shows(&harness, "Assignees") && shows(&harness, "Assignee dave"), "the assignee shows");
    assert!(!has(&harness, "Reviewers") && !has(&harness, "Optional"), "no reviewer words");
    assert!(!has(&harness, "No vote"), "GitBucket's assignees vote on nothing");
    for label in ["Add assignee", "Remove assignee", "Add reviewer", "Remove reviewer"] {
        assert!(!button(&harness, label), "no {label:?} without the password");
    }
    assert!(has(&harness, ASSIGNEES_NEED), "the card says what changing assignees needs");
    assert!(names_no_pipeline(&harness), "the overview names no pipeline");
    assert!(!has(&harness, "All 1"), "no Active/Resolved filter without resolving");
    assert!(
        harness.query_by_label("Status: Active").is_none(),
        "no thread status without resolving"
    );

    // What it has is.
    assert!(shows(&harness, "Labels") && button(&harness, "Edit labels"), "labels can be edited");
    press(&mut harness, "More actions");
    assert!(menu_item(&harness, "Close"), "the header closes the pull request");
    assert!(
        !menu_item(&harness, "Mark as draft") && !menu_item(&harness, "Publish"),
        "GitBucket sets a draft only when a pull request is opened"
    );
    harness.key_press(egui::Key::Escape);
    harness.run_steps(3);

    type_into(&mut harness, "Leave a comment", COMMENT);
    press_button(&mut harness, "Comment");
    wait_until(&mut harness, "the general comment", |_| !calls.comments.lock().unwrap().is_empty());
    let posted = calls.comments.lock().unwrap()[0].clone();
    assert_eq!((posted.body.as_str(), posted.anchor), (COMMENT, None), "a general comment");

    press(&mut harness, "Merge commit");
    press(&mut harness, "Click again to merge");
    wait_until(&mut harness, "the merge", |_| !calls.merges.lock().unwrap().is_empty());
    let merged = calls.merges.lock().unwrap()[0].clone();
    assert_eq!(merged.strategy, MergeStrategy::Merge);

    // A pull request GitBucket refuses merges now or not at all: GitBucket has no auto-merge.
    open(&mut harness, 2);
    wait_until(&mut harness, "the refused pull request", |harness| {
        has(harness, "Blocked change") && button(harness, "Merge options")
    });
    assert!(!button(&harness, "Enable auto-merge"), "no auto-merge on GitBucket");
    press(&mut harness, "Merge options");
    assert!(!has(&harness, "Merge automatically"), "the dropdown offers no auto-merge");
    harness.key_press(egui::Key::Escape);
    harness.run_steps(3);
}

#[test]
fn gitbucket_diff_lines_offer_no_comment() {
    let scratch = ScratchDir::new("gitbucket-diff");
    let (mut harness, _calls) = start(&scratch);
    open(&mut harness, 1);
    wait_until(&mut harness, "the pull request", |harness| has(harness, "Rename the login page"));
    files_tab(&mut harness);
    open_in_tree(&mut harness, "README.md");

    // The Markdown preview opens first: its gutter leads to the text diff instead of a comment.
    wait_until(&mut harness, "the rendered change", |harness| has(harness, "Fast now."));
    let added = harness.get_all_by_label("Fast now.").map(|node| node.rect()).collect::<Vec<_>>();
    let gutter = added.iter().find_map(|block| {
        let mut x = block.left() - 60.0;
        while x < block.right() {
            harness.hover_at(pos2(x, block.center().y));
            harness.step();
            assert!(!has(&harness, "Comment on"), "the preview takes no comment on GitBucket");
            if has(&harness, "in the text diff") {
                return Some(());
            }
            x += 4.0;
        }
        None
    });
    assert!(gutter.is_some(), "hovering the added paragraph shows its way to the text diff");

    press(&mut harness, "Preview");
    wait_for_diff(&mut harness, "README.md");
    let diff = harness.get_by_label("Diff of README.md").rect();
    // Down both panes over the changed lines: a line's "Add comment" shows only while hovered.
    for column in [0.25, 0.75] {
        let x = diff.left() + diff.width() * column;
        let mut y = diff.top() + 2.0;
        while y < diff.top() + 120.0 {
            harness.hover_at(pos2(x, y));
            harness.step();
            assert!(
                harness.query_by_label("Add comment").is_none() && !has(&harness, "Comment on"),
                "GitBucket takes no comment on a diff line"
            );
            y += 3.0;
        }
    }

    // A quiet strip leads to the password instead, and "Not now" puts it away.
    assert!(has(&harness, PASSWORD_LINE), "the diff says what comments on lines need");
    press(&mut harness, "Not now");
    assert!(!has(&harness, PASSWORD_LINE), "dismissed");
}

/// The diff's strip reads whole in the smallest window and opens the connection's sign-in step at
/// the password field.
#[test]
fn the_diff_leads_to_the_password() {
    let scratch = ScratchDir::new("gitbucket-diff-password");
    let (mut harness, _calls) = start_sized(&scratch, MIN_SIZE);
    open(&mut harness, 1);
    wait_until(&mut harness, "the pull request", |harness| has(harness, "Rename the login page"));
    files_tab(&mut harness);
    open_in_tree(&mut harness, "README.md");
    wait_until(&mut harness, "the rendered change", |harness| has(harness, "Fast now."));
    press(&mut harness, "Preview");
    wait_for_diff(&mut harness, "README.md");
    let line = harness.get_by_label(PASSWORD_LINE).rect();
    reads_whole_at(&harness, PASSWORD_LINE, line, &egui::FontId::proportional(BODY_SIZE));
    press(&mut harness, "Add password");
    wait_until(&mut harness, "the password field, focused and in view", |harness| {
        harness.state().route == Route::Settings && password_field_ready(harness)
    });
}

/// With the password, a comment written on a diff line posts with its anchor and shows as a
/// thread on that line; the diff shows no password strip.
#[test]
fn a_line_comment_posts_and_shows_on_its_line() {
    let scratch = ScratchDir::new("gitbucket-line-comment");
    let (mut harness, calls) = start_with(&scratch, [1280.0, 860.0], &WITH_PASSWORD);
    open(&mut harness, 1);
    wait_until(&mut harness, "the pull request", |harness| has(harness, "Rename the login page"));
    files_tab(&mut harness);
    open_in_tree(&mut harness, "README.md");
    wait_until(&mut harness, "the rendered change", |harness| has(harness, "Fast now."));
    press(&mut harness, "Preview");
    wait_for_diff(&mut harness, "README.md");
    assert!(!has(&harness, PASSWORD_LINE), "no strip with the password");
    let diff = harness.get_by_label("Diff of README.md").rect();
    hover_until_add_comment(&mut harness, diff, &[0.75]);
    harness.click_at(harness.get_by_label("Add comment").rect());
    wait_until(&mut harness, "the line composer", |harness| {
        harness.query_by_label_contains("Comment on line").is_some()
    });
    type_into(&mut harness, "Leave a comment", LINE_COMMENT);
    press_button(&mut harness, "Comment");
    wait_until(&mut harness, "the line comment", |_| !calls.comments.lock().unwrap().is_empty());
    let posted = calls.comments.lock().unwrap()[0].clone();
    let anchor = posted.anchor.expect("a comment on a line");
    assert_eq!((posted.body.as_str(), anchor.path.as_str()), (LINE_COMMENT, "README.md"));
    assert!(anchor.new_line.is_some() || anchor.old_line.is_some(), "{anchor:?}");

    wait_until(&mut harness, "the thread in the diff", |harness| {
        harness.query_by_label(LINE_COMMENT).is_some_and(|node| diff.contains_rect(node.rect()))
    });

    // A second comment on the same line joins the thread there, as GitBucket groups them: one
    // card shows both, while the post is on its way and after the threads load again.
    hover_until_add_comment(&mut harness, diff, &[0.75]);
    harness.click_at(harness.get_by_label("Add comment").rect());
    wait_until(&mut harness, "the second composer", |harness| {
        harness.query_by_label_contains("Comment on line").is_some()
    });
    type_into(&mut harness, "Leave a comment", JOINED);
    press_button(&mut harness, "Comment");
    let one_card = |harness: &Harness<'_, ReviewApp>| {
        let cards = harness.query_all_by_label(LINE_COMMENT).count();
        assert!(cards <= 1, "one card for the line's thread, not {cards}");
        cards == 1 && has(harness, JOINED)
    };
    wait_until(&mut harness, "both comments in one card", one_card);
    pump(&mut harness, 2.0);
    assert!(one_card(&harness), "still one card once the threads loaded again");
    assert_eq!(calls.comments.lock().unwrap().len(), 2);
}

/// With the password, the card tells GitBucket's merge state, and a draft offers "Publish" but
/// never "Mark as draft".
#[test]
fn with_the_password_the_merge_state_shows_and_a_draft_can_be_published() {
    let scratch = ScratchDir::new("gitbucket-merge-state");
    let (mut harness, calls) = start_with(&scratch, MIN_SIZE, &WITH_PASSWORD);
    open(&mut harness, 1);
    wait_until(&mut harness, "the merge state", |harness| has(harness, "No merge conflicts"));
    assert!(!has(&harness, NOT_CHECKED), "the state is known");
    press(&mut harness, "More actions");
    assert!(menu_item(&harness, "Publish"), "a draft is marked ready");
    assert!(!menu_item(&harness, "Mark as draft"), "GitBucket sets a draft only when opened");
    press_role(&mut harness, Role::MenuItem, "Publish");
    wait_until(&mut harness, "the draft toggle", |_| !calls.drafts.lock().unwrap().is_empty());
    assert_eq!(*calls.drafts.lock().unwrap(), [false]);

    open(&mut harness, 2);
    wait_until(&mut harness, "the conflicts", |harness| has(harness, "Merge conflicts"));
}

/// GitBucket's assignees are its reviewers: the list row names the assignee, and with the password
/// the Reviewers card assigns a login typed into it and unassigns with a row's remove button.
#[test]
fn with_the_password_assignees_show_in_the_list_and_change_on_the_page() {
    let scratch = ScratchDir::new("gitbucket-assignees");
    let (mut harness, calls) = start_with(&scratch, [1280.0, 860.0], &WITH_PASSWORD);
    harness.state_mut().navigator.go(Route::RepositoryPullRequests {
        connection_id: CONNECTION.to_owned(),
        repository_key: REPOSITORY.to_owned(),
    });
    harness.step();
    wait_until(&mut harness, "the row's assignee", |harness| {
        harness.query_by_role_and_label(Role::Button, "Assignees of #1\ndave").is_some()
    });
    assert!(!has(&harness, "Approvals of #1"), "GitBucket's assignees vote on nothing");
    assert!(
        harness.query_by_label_contains("Reviewed by").is_none(),
        "the person filter names no review"
    );

    open(&mut harness, 1);
    wait_until(&mut harness, "the assignee on the page", |harness| shows(harness, "Assignee dave"));
    assert!(!has(&harness, "No vote"), "no vote under an assignee");
    assert!(!has(&harness, "Optional") && !has(&harness, ASSIGNEES_NEED), "one list, no pointer");
    type_into(&mut harness, "Add assignee", "carol");
    harness.key_press(egui::Key::Enter);
    wait_until(&mut harness, "carol assigned", |harness| shows(harness, "Assignee carol"));

    let dave = harness.get_by_label("Assignee dave").rect();
    let remove = harness
        .query_all_by_role_and_label(Role::Button, "Remove assignee")
        .map(|node| node.rect())
        .find(|rect| dave.contains_rect(*rect))
        .expect("dave's remove button");
    harness.click_at(remove);
    wait_until(&mut harness, "dave unassigned", |harness| !shows(harness, "Assignee dave"));
    assert_eq!(*calls.assignee_changes.lock().unwrap(), ["add carol", "remove id-dave"]);
}

/// Without the password GitBucket tells no merge state: the card says the state needs it and
/// leads to it, whole at the smallest window, and a merge GitBucket refuses shows on the button
/// while the card claims no other state.
#[test]
fn a_refused_merge_shows_on_the_button_and_the_card_claims_no_merge_state() {
    let scratch = ScratchDir::new("gitbucket-protected");
    let (mut harness, calls) = start_sized(&scratch, MIN_SIZE);
    open(&mut harness, 2);
    wait_until(&mut harness, "the merge button and card", |harness| {
        button(harness, "Merge commit") && has(harness, NOT_CHECKED)
    });
    for claim in ["No merge conflicts", "Merging is blocked", "Merge status not checked yet"] {
        assert!(!has(&harness, claim), "GitBucket reported no {claim:?}");
    }
    let card = harness.get_by_role_and_label(Role::Group, "Merge status").rect();
    reads_whole(&harness, NOT_CHECKED, card, &cv_base::theme::fonts::semibold_font(BODY_SIZE));
    reads_whole(&harness, NOT_CHECKED_DETAIL, card, &egui::FontId::proportional(SMALL_SIZE));
    let leads = harness
        .query_all_by_role_and_label(Role::Button, "Add password")
        .any(|add| card.contains_rect(add.rect()));
    assert!(leads, "the card leads to the password");

    press(&mut harness, "Merge commit");
    press(&mut harness, "Click again to merge");
    wait_until(&mut harness, "the refusal on the button", |harness| {
        harness
            .query_by(|node| {
                node.role() == Role::Button
                    && node.label().is_some_and(|label| label.starts_with("Merge failed"))
            })
            .is_some()
    });
    assert_eq!(calls.merges.lock().unwrap().len(), 1, "one merge asked for");
    assert!(
        has(&harness, NOT_CHECKED) && !has(&harness, "No merge conflicts"),
        "the card claims no merge state GitBucket did not report"
    );
}

/// A private attachment with no password saved: its card says why in full, keeps the browser as a
/// way on, and "Add password" opens the connection's sign-in step with its password field in view
/// and focused, even at the smallest window.
#[test]
fn a_private_attachment_leads_to_the_password_field() {
    let scratch = ScratchDir::new("gitbucket-image");
    let (mut harness, _calls) = start_sized(&scratch, MIN_SIZE);
    open(&mut harness, 3);
    wait_until(&mut harness, "the attachment's card", |harness| {
        has(harness, "Signed-in browsers only: open it in the browser, or add your password")
    });
    assert!(button(&harness, "Open in browser"), "the browser is a way on");
    let card = harness
        .get_by_role_and_label(Role::Image, &format!("Image shot not shown: {NEEDS}"))
        .rect();
    reads_whole(
        &harness,
        &format!("{NEEDS} · git.example.com"),
        card,
        &egui::FontId::proportional(SMALL_SIZE),
    );

    // The card's own "Add password", not the merge card's.
    let add = harness
        .query_all_by_role_and_label(Role::Button, "Add password")
        .map(|node| node.rect())
        .find(|rect| card.contains_rect(*rect))
        .expect("the card's Add password");
    harness.click_at(add);
    wait_until(&mut harness, "the password field, focused and in view", |harness| {
        harness.state().route == Route::Settings && password_field_ready(harness)
    });
    // A password field shows dots, never what was typed.
    let typed = "correct horse";
    let is_field = |node: &AccessKitNode<'_>| node.placeholder() == Some(PASSWORD_HINT);
    let field = harness.get_by(is_field);
    let id = field.accesskit_node().id();
    field.type_text(typed);
    wait_until(&mut harness, "the typed password, masked", |harness| {
        harness.query_by(|node| node.id() == id).is_some_and(|field| {
            field.value().is_some_and(|shown| {
                shown.chars().count() == typed.chars().count() && !shown.contains("horse")
            })
        })
    });
}

/// A password GitBucket refused while two images signed in: the access banner says so once, with
/// GitBucket's sign-in page as a way on; both cards name the refusal in full and offer "Add
/// password", and the banner's fix opens the connection's sign-in step at its password field,
/// focused and in view, with the refusal there and no token fixes.
#[test]
fn a_refused_password_is_reported_once_with_its_fix() {
    let scratch = ScratchDir::new("gitbucket-refused");
    // The smallest width, tall enough for both images.
    let (mut harness, _calls) = start_sized(&scratch, [MIN_SIZE[0], 860.0]);
    open(&mut harness, 4);
    let banner = format!("Acme GitBucket: {REFUSED_TITLE}");
    let reason = format!("{REFUSED_TITLE} · git.example.com");
    wait_until(&mut harness, "both cards and the banner", |harness| {
        harness.query_all_by_label(&reason).count() == 2 && has(harness, &banner)
    });
    assert_eq!(harness.state().services.providers.issues().all().len(), 1, "one problem");
    let ways = harness.query_all_by_role_and_label(Role::Button, "Sign in on GitBucket").count();
    assert_eq!(ways, 1, "one banner for both images");
    for name in ["before", "after"] {
        let label = format!("Image {name} not shown: {REFUSED_TITLE}");
        let card = harness.get_by_role_and_label(Role::Image, &label).rect();
        let detail = harness
            .get_all_by_label(&reason)
            .map(|node| node.rect())
            .find(|rect| card.contains_rect(*rect))
            .expect("the card's reason inside it");
        reads_whole_at(&harness, &reason, detail, &egui::FontId::proportional(SMALL_SIZE));
    }

    for name in ["before", "after"] {
        let label = format!("Image {name} not shown: {REFUSED_TITLE}");
        let card = harness.get_by_role_and_label(Role::Image, &label).rect();
        let adds = harness
            .query_all_by_role_and_label(Role::Button, "Add password")
            .filter(|node| card.contains_rect(node.rect()))
            .count();
        assert_eq!(adds, 1, "the {name} card leads to the password too");
    }

    // The banner's own fix opens the same step, at the password.
    press(&mut harness, "Fix password");
    wait_until(&mut harness, "the password field, focused and in view", |harness| {
        harness.state().route == Route::Settings
            && has(harness, "Fix the sign-in of Acme GitBucket")
            && password_field_ready(harness)
    });
    assert!(
        harness.query_by_label("Check stored token again").is_none(),
        "the token works: no token fix leads"
    );
    assert!(
        harness.query_all_by_role_and_label(Role::Button, "Sign in on GitBucket").count() >= 1,
        "GitBucket's sign-in page stays a way on"
    );
}

/// Without the password the Assignees card leads to it: its line, and its "Add password" just
/// under it, which opens the connection's sign-in step at the password field.
#[test]
fn the_assignees_lead_to_the_password() {
    let scratch = ScratchDir::new("gitbucket-assignees-password");
    let (mut harness, _calls) = start_sized(&scratch, MIN_SIZE);
    open(&mut harness, 1);
    wait_until(&mut harness, "the assignees' line", |harness| has(harness, ASSIGNEES_NEED));
    let line = harness.get_by_label(ASSIGNEES_NEED).rect();
    let add = harness
        .query_all_by_role_and_label(Role::Button, "Add password")
        .map(|node| node.rect())
        .find(|rect| rect.top() >= line.bottom() && rect.top() - line.bottom() < 24.0)
        .expect("the card's Add password under its line");
    harness.click_at(add);
    wait_until(&mut harness, "the password field, focused and in view", |harness| {
        harness.state().route == Route::Settings && password_field_ready(harness)
    });
}

/// GitBucket runs no CI of its own: its commit statuses are its checks. The overview sums them as
/// status checks, the tab is "Checks", its table and a status's page offer no job, log or rerun,
/// and the breadcrumb names the checks; nothing on the way names a pipeline.
#[test]
fn gitbucket_checks_name_no_pipelines() {
    let scratch = ScratchDir::new("gitbucket-checks");
    let (mut harness, _calls) = start(&scratch);
    open(&mut harness, 5);
    wait_until(&mut harness, "the checks' verdict", |harness| {
        has(harness, "1 status check failed")
    });
    assert!(has(&harness, "2 status checks · 1 failed · 1 succeeded"), "counted as checks");
    assert!(names_no_pipeline(&harness), "the overview names no pipeline");
    assert!(harness.query_by_role_and_label(Role::Tab, "Pipelines").is_none(), "no Pipelines tab");
    assert!(harness.query_by_role_and_label(Role::Tab, "Checks").is_some(), "a Checks tab");

    press(&mut harness, "Show checks");
    wait_until(&mut harness, "the checks in the card", |harness| has(harness, "sonar, Failed"));
    assert!(has(&harness, "All checks in the Checks tab"), "the way to the tab names it");
    assert!(names_no_pipeline(&harness), "the open card names no pipeline");

    harness.click_at(harness.get_by_role_and_label(Role::Tab, "Checks").rect());
    wait_until(&mut harness, "the checks table", |harness| {
        harness.query_by_role_and_label(Role::Row, "sonar, Failed").is_some()
    });
    assert!(names_no_pipeline(&harness), "the tab names no pipeline");
    for label in ["Logs", "Rerun", "Rerun failed", "More rerun options"] {
        assert!(!button(&harness, label), "no {label:?}: GitBucket has no jobs");
    }

    let row = harness.get_by_role_and_label(Role::Row, "sonar, Failed").rect();
    harness.click_at(row);
    wait_until(&mut harness, "the status's page", |harness| has(harness, "Status only"));
    assert!(!has(&harness, "No job details"), "GitBucket has no jobs to miss");
    assert!(
        harness.query_by_role_and_label(Role::Link, "Checks").is_some(),
        "the breadcrumb leads back to the checks"
    );
    assert!(names_no_pipeline(&harness), "the status's page names no pipeline");
}

/// No node of the window names a pipeline (case-insensitive, in its name or its value).
fn names_no_pipeline(harness: &Harness<'_, ReviewApp>) -> bool {
    let named =
        |text: Option<String>| text.is_some_and(|text| text.to_lowercase().contains("pipeline"));
    let found: Vec<String> = harness
        .query_all_by(move |node| named(node.label()) || named(node.value()))
        .map(|node| format!("{node:?}"))
        .collect();
    assert!(found.is_empty(), "names a pipeline: {found:?}");
    true
}

/// The smallest window the app allows.
const MIN_SIZE: [f32; 2] = [960.0, 600.0];
const BODY_SIZE: f32 = cv_base::theme::style::BODY_SIZE;
const SMALL_SIZE: f32 = cv_base::theme::style::SMALL_SIZE;
const NOT_CHECKED: &str = "Merge state needs your password";
const NOT_CHECKED_DETAIL: &str = "GitBucket shows it only on its pages";
const PASSWORD_LINE: &str = "Line comments need your GitBucket password.";
const LINE_COMMENT: &str = "Should this name stay public?";
const JOINED: &str = "It is linked from the docs.";
const NEEDS: &str = "Signed-in browsers only: open it in the browser, or add your password";
const PASSWORD_HINT: &str = "Your GitBucket password";
const ASSIGNEES_NEED: &str = "Changing assignees needs your GitBucket password.";

/// The sign-in step's password field has the keyboard and lies whole in the window, below the
/// title bar.
fn password_field_ready(harness: &Harness<'_, ReviewApp>) -> bool {
    let window = harness.ctx.content_rect();
    harness.query_by(|node| node.placeholder() == Some(PASSWORD_HINT)).is_some_and(|field| {
        let rect = field.rect();
        field.accesskit_node().is_focused()
            && rect.top() >= 48.0
            && rect.bottom() <= window.bottom()
    })
}

fn start(scratch: &ScratchDir) -> (Harness<'static, ReviewApp>, Arc<Calls>) {
    start_sized(scratch, [1280.0, 860.0])
}

fn start_sized(scratch: &ScratchDir, size: [f32; 2]) -> (Harness<'static, ReviewApp>, Arc<Calls>) {
    start_with(scratch, size, &WITHOUT_PASSWORD)
}

fn start_with(
    scratch: &ScratchDir,
    size: [f32; 2],
    capabilities: &'static Capabilities,
) -> (Harness<'static, ReviewApp>, Arc<Calls>) {
    let calls = Arc::new(Calls::default());
    calls.assignees.lock().unwrap().push("dave".to_owned());
    let script_calls = calls.clone();
    let origin = origin(scratch);
    let connection = Connection {
        name: "Acme GitBucket".to_owned(),
        organizations: vec!["acme".to_owned()],
        token: Some("scripted".to_owned()),
        ..samples::connection(CONNECTION, ProviderKind::GitBucket, BASE_URL)
    };
    let builder = Harness::builder().with_size(size).with_step_dt(1.0 / 30.0);
    let harness = app_with(builder, saved_paths(scratch, &[connection]), move |_, _| {
        Arc::new(Scripted(GitBucketScript {
            calls: script_calls.clone(),
            origin: origin.clone(),
            capabilities,
        }))
    });
    (harness, calls)
}

fn open(harness: &mut Harness<'_, ReviewApp>, number: u64) {
    let key = PullRequestKey {
        connection_id: CONNECTION.to_owned(),
        repository_key: REPOSITORY.to_owned(),
        number,
    };
    harness.state_mut().navigator.go(Route::PullRequest(key));
    harness.step();
}

/// A button labelled exactly `label`.
fn button(harness: &Harness<'_, ReviewApp>, label: &str) -> bool {
    harness.query_by_role_and_label(Role::Button, label).is_some()
}

fn menu_item(harness: &Harness<'_, ReviewApp>, label: &str) -> bool {
    harness.query_by_role_and_label(Role::MenuItem, label).is_some()
}

struct GitBucketScript {
    calls: Arc<Calls>,
    origin: Origin,
    capabilities: &'static Capabilities,
}

impl GitBucketScript {
    fn has_password(&self) -> bool {
        self.capabilities.line_comments
    }

    /// Pull request `number` as GitBucket's provider reads it: every assignee a reviewer without a
    /// vote.
    fn summary(&self, number: u64) -> PullRequestSummary {
        let assignees =
            if number == 1 { self.calls.assignees.lock().unwrap().clone() } else { Vec::new() };
        let reviewers = assignees
            .iter()
            .map(|login| Reviewer {
                identity: UserIdentity {
                    id: format!("id-{login}"),
                    display_name: login.clone(),
                    login: Some(login.clone()),
                    avatar_url: None,
                },
                vote: ReviewVote::None,
                is_required: false,
                is_group: false,
            })
            .collect();
        PullRequestSummary { reviewers, ..summary(number) }
    }
}

fn summary(number: u64) -> PullRequestSummary {
    let title = match number {
        1 => "Rename the login page",
        5 => "Checked change",
        _ => "Blocked change",
    };
    PullRequestSummary {
        title: title.to_owned(),
        updated_at: Some(time::macros::datetime!(2026-10-18 15:00 UTC)),
        web_url: format!("{BASE_URL}/{REPOSITORY}/pull/{number}"),
        ..samples::summary(REPOSITORY, number)
    }
}

/// A general comment as GitBucket's provider reads one: no anchor, no reply, no resolving.
fn general_comment(id: &str, body: &str) -> ReviewThread {
    let comment = ThreadComment {
        id: id.to_owned(),
        author: samples::author(),
        body: body.to_owned(),
        created_at: time::macros::datetime!(2026-10-17 10:00 UTC),
        updated_at: None,
    };
    ReviewThread {
        can_reply: false,
        can_resolve: false,
        ..samples::thread(id, ThreadStatus::Active, None, vec![comment])
    }
}

#[async_trait]
impl Script for GitBucketScript {
    fn capabilities(&self) -> &Capabilities {
        self.capabilities
    }

    async fn git_remote(&self, _repo: &str) -> Result<GitRemote> {
        Ok(GitRemote { clone_url: self.origin.clone_url.clone(), authorization_header: None })
    }

    async fn rows(&self, _ask: &ListAsk) -> Result<Vec<PullRequestSummary>> {
        Ok((1..=2).map(|number| self.summary(number)).collect())
    }

    async fn pull_request(&self, _repo: &str, number: u64) -> Result<PullRequestDetail> {
        // With the password, pull request 1 is a draft until it is marked ready.
        let is_draft =
            self.has_password() && number == 1 && self.calls.drafts.lock().unwrap().is_empty();
        Ok(PullRequestDetail {
            summary: PullRequestSummary { is_draft, ..self.summary(number) },
            description: if number == 3 {
                format!("The new page:\n\n![shot]({ATTACHMENT})")
            } else if number == 4 {
                format!(
                    "Before:\n\n![before]({})\n\nAfter:\n\n![after]({})",
                    REFUSED[0], REFUSED[1]
                )
            } else {
                "Renames the page and keeps the old route.".to_owned()
            },
            target_sha: self.origin.target.clone(),
            head_sha: self.origin.head.clone(),
            // GitBucket's API never reports one: the provider reads it from the merge guide, with
            // the password.
            merge_status: match (self.has_password(), number) {
                (false, _) => MergeStatus::Unknown,
                (true, 2) => MergeStatus::Conflicts,
                (true, _) => MergeStatus::Mergeable,
            },
            git_fetch_refs: vec!["refs/heads/feature".to_owned(), "refs/heads/main".to_owned()],
            ..samples::detail(REPOSITORY, number)
        })
    }

    async fn threads(&self, _repo: &str, number: u64) -> Result<Vec<ReviewThread>> {
        Ok(if number == 1 {
            let mut threads = vec![general_comment("4", "Ship it once the build passes.")];
            threads.extend(self.calls.line_threads.lock().unwrap().iter().cloned());
            threads
        } else {
            Vec::new()
        })
    }

    async fn create_thread(
        &self,
        _repo: &str,
        _number: u64,
        thread: &NewThread,
    ) -> Result<ReviewThread> {
        self.calls.comments.lock().unwrap().push(thread.clone());
        cv_testkit::signal::notify();
        let Some(anchor) = &thread.anchor else {
            return Ok(general_comment("5", &thread.body));
        };
        // As GitBucket's provider answers: a comment on a line that has a thread joins it (GitBucket
        // groups them by line) and comes back as that thread; a reply, no resolving.
        let mut threads = self.calls.line_threads.lock().unwrap();
        let id = (6 + threads.iter().map(|line| line.comments.len()).sum::<usize>()).to_string();
        let new = general_comment(&id, &thread.body).comments.remove(0);
        let same_line = |line: &&mut ReviewThread| {
            line.anchor.as_ref().is_some_and(|on| {
                (&on.path, on.old_line, on.new_line)
                    == (&anchor.path, anchor.old_line, anchor.new_line)
            })
        };
        if let Some(line) = threads.iter_mut().find(same_line) {
            line.comments.push(new);
            return Ok(line.clone());
        }
        let line = ReviewThread {
            id: format!("line:{id}"),
            anchor: Some(anchor.clone()),
            can_reply: true,
            comments: vec![new],
            ..general_comment(&id, &thread.body)
        };
        threads.push(line.clone());
        Ok(line)
    }

    /// Pull request 5's commit statuses as GitBucket's provider reads them: runs without jobs or
    /// reruns, one failed.
    async fn pipeline_runs(&self, _repo: &str, number: u64) -> Result<Vec<PipelineRun>> {
        if number != 5 {
            return Ok(Vec::new());
        }
        let status = |id: &str, status: RunStatus| PipelineRun {
            id: format!("status:{id}"),
            name: id.to_owned(),
            status,
            description: Some(format!("{id} reported")),
            web_url: Some(format!("https://ci.example.com/{id}")),
            has_jobs: false,
            is_head: true,
            ..PipelineRun::default()
        };
        Ok(vec![status("jenkins", RunStatus::Succeeded), status("sonar", RunStatus::Failed)])
    }

    /// GitBucket's provider assigns through the page's sidebar form.
    async fn add_reviewer(&self, _repo: &str, _number: u64, user: &str) -> Result<()> {
        self.calls.assignee_changes.lock().unwrap().push(format!("add {user}"));
        self.calls.assignees.lock().unwrap().push(user.to_owned());
        cv_testkit::signal::notify();
        Ok(())
    }

    async fn remove_reviewer(&self, _repo: &str, _number: u64, reviewer_id: &str) -> Result<()> {
        self.calls.assignee_changes.lock().unwrap().push(format!("remove {reviewer_id}"));
        cv_testkit::signal::notify();
        self.calls.assignees.lock().unwrap().retain(|login| format!("id-{login}") != reviewer_id);
        Ok(())
    }

    async fn set_draft(&self, _repo: &str, _number: u64, is_draft: bool) -> Result<()> {
        self.calls.drafts.lock().unwrap().push(is_draft);
        cv_testkit::signal::notify();
        Ok(())
    }

    /// GitBucket refuses to merge pull request 2: a 405 "Pull Request is not mergeable", as it
    /// answers a merge that failed, read as its provider reads it.
    async fn merge(&self, _repo: &str, number: u64, options: &MergeOptions) -> Result<()> {
        self.calls.merges.lock().unwrap().push(options.clone());
        cv_testkit::signal::notify();
        if number == 2 {
            return Err(ProviderError::Status {
                status: 405,
                path: format!("/api/v3/repos/{REPOSITORY}/pulls/2/merge"),
                body: r#"{"message":"Pull Request is not mergeable"}"#.to_owned(),
            });
        }
        Ok(())
    }

    /// GitBucket's provider for attachments only a session may see: with a password it refused,
    /// or without one.
    async fn fetch_image(
        &self,
        _repo: &str,
        url: &str,
        _limit: u64,
        _known: &Validators,
    ) -> Result<Body> {
        if REFUSED.contains(&url) {
            let problem = AccessProblem {
                status: 401,
                credential: review_core::Credential::Password,
                title: REFUSED_TITLE.to_owned(),
                fix: "Enter your current GitBucket password in the connection's sign-in step."
                    .to_owned(),
                actions: vec![ProblemAction {
                    label: "Sign in on GitBucket".to_owned(),
                    url: format!("{BASE_URL}/signin"),
                    organization: None,
                }],
            };
            return Ok(Body::NeedsPassword { refused: Some(Box::new(problem)) });
        }
        assert_eq!(url, ATTACHMENT, "the attachment as written");
        Ok(Body::NeedsPassword { refused: None })
    }
}
