//! A checkout that holds the agent's changes, with the fake CLI and the mocked host: when new
//! commits would move it, the block names the changes and nothing on disk moves until the user
//! picks a button. "Copy changes as a patch" puts them on the clipboard, "Not now" keeps them and
//! offers the update again, "Discard and move" throws them away and the agent is told. A checkout
//! that lost its repository copy while marked shows its own block. No real CLI, no network.
//! `cargo test -p review-app assistant_failures`

use std::path::{Path, PathBuf};

use egui::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use review_agent::{AccessMode, FakeAgent};

use super::super::assistant_script::{
    answer_text, ask, install_claude, wait_for_prompts, wait_for_session,
};
use super::super::github_mock::{FILE, GitHubHost, open_pull_request};
use super::super::walkthrough::{
    app, copied_text, has, press_button, wait_for, wait_until, wait_until_still,
};
use super::{QUESTION, ReviewApp, has_button};
use cv_testkit::{Clicks, ScratchDir};

/// What the block about the changed checkout says, in part.
const CHANGED: &str = "changed 2 files in this checkout";
const COPY_PATCH: &str = "Copy changes as a patch";
/// The new file the agent wrote.
const NEW_FILE: &str = "notes/agent.txt";
/// What the agent made of the head file.
const EDITED: &str = "// The agent was here.\n";
const UPDATE: &str = "Update the agent";

/// The question answered in a prepared checkout; the scene, the agent and the checkout.
struct Answered {
    harness: Harness<'static, ReviewApp>,
    host: GitHubHost,
    agent: FakeAgent,
    checkout: PathBuf,
    _scratch: ScratchDir,
}

/// The question asked and answered in `access`. A session in Auto starts only once its checkout
/// is marked as holding the agent's work; one in Read only marks nothing.
fn answered_in(name: &str, access: AccessMode) -> Answered {
    let scratch = ScratchDir::new(name);
    let host = GitHubHost::with_pull_request(scratch.path());
    let mut harness = app(&scratch, &[host.connection("gh", "Acme")]);
    harness.state_mut().services.settings.assistant.access = access;
    install_claude(&harness, true);
    open_pull_request(&mut harness);
    ask(&mut harness, QUESTION);
    let (config, mut agent) = wait_for_session(&mut harness);
    assert_eq!(config.access, access);
    let is_marked = review_store::has_agent_work(&config.workdir);
    assert_eq!(is_marked, access == AccessMode::Auto, "marked when the session started");
    assert_eq!(wait_for_prompts(&mut harness, &mut agent), [Some(QUESTION.to_owned())]);
    answer_text(&agent, "It renames greet.");
    wait_until(&mut harness, "the answer", |harness| has(harness, "It renames greet."));
    Answered { harness, host, agent, checkout: config.workdir, _scratch: scratch }
}

fn answered(name: &str) -> Answered {
    answered_in(name, AccessMode::ReadOnly)
}

impl Answered {
    /// The agent edits the head file and writes a new one.
    fn change_like_an_agent(&self) {
        self.change_with(b"kept\n");
    }

    /// The agent edits the head file and writes a new one that holds `new`.
    fn change_with(&self, new: &[u8]) {
        std::fs::write(self.checkout.join(FILE), EDITED).expect("edited file");
        let path = self.checkout.join(NEW_FILE);
        std::fs::create_dir_all(path.parent().expect("a folder")).expect("new folder");
        std::fs::write(path, new).expect("new file");
    }

    /// New commits arrive and "Update the agent" asks to move the checkout to them.
    fn update_the_agent(&mut self) {
        self.host.push_lines_on_top("/// The greeting every caller shows.\n");
        wait_until(&mut self.harness, "the new commits", |harness| has_button(harness, UPDATE));
        press_button(&mut self.harness, UPDATE);
    }

    /// The four buttons of the changed checkout's block are there.
    fn wait_for_the_changed_block(&mut self) {
        wait_until(&mut self.harness, "the changed checkout's block", |harness| {
            has(harness, CHANGED)
                && [COPY_PATCH, "Open folder", "Discard and move", "Not now"]
                    .into_iter()
                    .all(|label| has_button(harness, label))
        });
    }

    /// Clicks "Copy changes as a patch" and returns the patch the app put on the clipboard. Git
    /// makes the patch in the background, and only the frame that takes git's answer carries the
    /// copy command, so the wait starts with the click and reads every frame. [`press_button`]
    /// runs four frames after its click: an answer that came within them was stepped past, and
    /// the wait for it ran into its idle limit.
    fn copy_the_patch(&mut self) -> String {
        let harness = &mut self.harness;
        let button = |harness: &Harness<'_, ReviewApp>| {
            harness.query_by_role_and_label(Role::Button, COPY_PATCH).map(|button| button.rect())
        };
        // The block's buttons can stand below the conversation's view (with DejaVu Sans this one
        // did, by its whole height). The scroll starts a few frames after it is asked for, so
        // the button counts as at rest only after them; the click then goes to its place in the
        // last frame, with no frame in between.
        harness.get_by_role_and_label(Role::Button, COPY_PATCH).scroll_to_me();
        wait_until(harness, "the scroll to the copy button", |harness| button(harness).is_some());
        let at_rest = wait_until_still(harness, "the copy button", button);
        harness.click_at(at_rest);
        wait_for(harness, "the patch on the clipboard", copied_text, |_| {})
    }
}

fn read(checkout: &Path, file: &str) -> String {
    std::fs::read_to_string(checkout.join(file)).expect("the file is there")
}

/// The changed checkout stays as it is: its patch can be copied, and "Not now" keeps it and
/// offers the update again.
#[test]
fn a_changed_checkout_is_copied_and_kept() {
    let mut scene = answered("assistant-checkout-changes-kept");
    scene.change_like_an_agent();
    scene.update_the_agent();
    scene.wait_for_the_changed_block();
    assert_eq!(read(&scene.checkout, FILE), EDITED, "nothing moved");

    let patch = scene.copy_the_patch();
    assert!(patch.contains(NEW_FILE), "the patch holds the new file: {patch}");
    let toasts = scene.harness.state().services.toasts.texts().join("\n");
    assert!(toasts.contains("Copied the changes as a patch."), "{toasts}");

    press_button(&mut scene.harness, "Not now");
    wait_until(&mut scene.harness, "the block gone", |harness| !has(harness, CHANGED));
    assert_eq!(read(&scene.checkout, NEW_FILE), "kept\n");
    assert_eq!(read(&scene.checkout, FILE), EDITED);
    wait_until(&mut scene.harness, "the update offered again", |harness| {
        has_button(harness, UPDATE)
    });
}

/// A patch that cannot be copied (here: text that is not UTF-8, in a session in Auto) shows git's
/// reason in an error toast whose "Open folder" opens the checkout.
#[test]
fn a_patch_that_cannot_be_copied_offers_the_folder() {
    let mut scene = answered_in("assistant-checkout-changes-patch-error", AccessMode::Auto);
    scene.change_with(b"caf\xe9\n");
    scene.update_the_agent();
    scene.wait_for_the_changed_block();

    press_button(&mut scene.harness, COPY_PATCH);
    let reason = "The changes hold text that is not UTF-8 and cannot be copied as a patch.";
    wait_until(&mut scene.harness, "the error toast", |harness| {
        harness.state().services.toasts.error_texts().contains(&reason)
    });
    // The block's own "Open folder" goes with it, so the one left is the toast's.
    press_button(&mut scene.harness, "Not now");
    wait_until(&mut scene.harness, "the block gone", |harness| !has(harness, CHANGED));
    press_button(&mut scene.harness, "Open folder");
    let opened = cv_runtime::toasts::opened_folder(&scene.harness.ctx);
    assert_eq!(opened, Some(scene.checkout.clone()));
}

/// "Discard and move" throws the changes away, moves the checkout and tells the agent.
#[test]
fn discard_and_move_drops_the_changes_and_tells_the_agent() {
    let mut scene = answered("assistant-checkout-changes-discarded");
    scene.change_like_an_agent();
    scene.update_the_agent();
    scene.wait_for_the_changed_block();

    press_button(&mut scene.harness, "Discard and move");
    let prompts = wait_for_prompts(&mut scene.harness, &mut scene.agent);
    assert_eq!(prompts.len(), 1, "the agent is told about the move: {prompts:?}");
    assert!(!has(&scene.harness, CHANGED), "the block is gone");
    assert!(!scene.checkout.join(NEW_FILE).exists(), "the new file is gone");
    assert!(read(&scene.checkout, FILE).starts_with("/// The greeting"), "at the new head");
}

/// A marked checkout whose repository copy lost it keeps its files and offers the folder and a
/// start over.
#[test]
fn an_orphaned_marked_checkout_shows_its_block() {
    let mut scene = answered("assistant-checkout-orphaned");
    let link = std::fs::read_to_string(scene.checkout.join(".git")).expect("the checkout's link");
    let git_dir = PathBuf::from(link.trim().trim_start_matches("gitdir:").trim());
    std::fs::remove_dir_all(&git_dir).expect("the checkout's git dir goes");
    review_store::mark_agent_work(&scene.checkout).expect("marked");
    std::fs::write(scene.checkout.join(FILE), EDITED).expect("edited file");
    scene.update_the_agent();

    let text = "This checkout lost its repository copy and may hold the agent's changes.";
    wait_until(&mut scene.harness, "the orphaned checkout's block", |harness| {
        has(harness, text)
            && has_button(harness, "Open folder")
            && has_button(harness, "Discard and start over")
    });
    assert_eq!(read(&scene.checkout, FILE), EDITED, "the files stay");
    press_button(&mut scene.harness, "Open folder");
    let opened = cv_runtime::toasts::opened_folder(&scene.harness.ctx);
    assert_eq!(opened, Some(scene.checkout.clone()));
}
