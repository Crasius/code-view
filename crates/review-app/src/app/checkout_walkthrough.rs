//! "Check out" end to end: the real app against the mocked GitHub host ([`super::github_mock`]),
//! with a clone of its repository in a scratch "dev" folder that Settings searches. Checks the
//! popover's choices and its button text, the progress and the title bar's chip, the ready split
//! button with its menu and the header chip, each card's way on (no clone, a clone with changes,
//! the branch checked out already, a fork, a failure, local commits), Settings › Local checkouts,
//! and that a new head of the pull request moves the checkout silently, or says why it did not
//! (an update git failed is tried again by itself).
//! Needs `git` on PATH, no network; terminals and agents open in the fake.
//! `cargo test -p review-app --bin CodeView app::checkout_walkthrough`

use std::path::Path;

use egui::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

use super::ReviewApp;
use super::checkout_scenario::{Setup, click_last, open_form, start, wait_ready, worktree_of};
use super::github_mock::NUMBER;
use super::walkthrough::{has, press, saved_settings, settle_background, wait_until};
use cv_runtime::route::{PullRequestKey, Route};
use cv_testkit::Clicks;
use cv_testkit::git;
use review_store::checkouts::CheckoutRecord;

const POPOVER_TITLE: &str = "Check out #7 locally";

/// A menu entry's second line or marker, which it carries as its value.
fn has_value(harness: &Harness<'_, ReviewApp>, text: &str) -> bool {
    harness
        .query_all_by(|node| node.value().is_some_and(|value| value.contains(text)))
        .next()
        .is_some()
}

fn head_of(dir: &Path) -> String {
    git(dir, &["rev-parse", "HEAD"])
}

/// The checkout record of the pull request, once there is one.
fn record_of<'h>(harness: &'h Harness<'_, ReviewApp>) -> Option<&'h CheckoutRecord> {
    harness.state().services.checkouts.records().all().iter().find(|record| record.number == NUMBER)
}

/// The record names `head`: the update to it is done.
fn has_head(harness: &Harness<'_, ReviewApp>, head: &str) -> bool {
    record_of(harness).is_some_and(|record| record.head == head)
}

/// Where the checkout stands, for a wait's failure: its status and the record's log, which holds
/// git's message of a failed update.
fn describe(harness: &Harness<'_, ReviewApp>) -> String {
    let Some(record) = record_of(harness) else {
        return "no checkout record".to_owned();
    };
    let key = PullRequestKey {
        connection_id: record.connection_id.clone(),
        repository_key: record.repository_key.clone(),
        number: record.number,
    };
    let status = harness.state().services.checkouts.status(&key);
    format!("status {status:?}, head {}, log:\n{}", record.head, record.log.join("\n"))
}

/// [`wait_until`] that adds the checkout's status and log to its failure.
fn wait_on_checkout(
    harness: &mut Harness<'_, ReviewApp>,
    what: &str,
    is_done: impl Fn(&Harness<'_, ReviewApp>) -> bool,
) {
    let waited = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        wait_until(harness, what, is_done);
    }));
    if let Err(failure) = waited {
        let message = failure
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| failure.downcast_ref::<&str>().copied())
            .unwrap_or("the wait failed");
        panic!("{message}\ncheckout: {}", describe(harness));
    }
}

#[test]
fn offers_runs_and_opens_claude_in_a_new_worktree() {
    let Setup { scratch: _scratch, host, mut harness, clone } = start("main");
    open_form(&mut harness);

    assert!(has(&harness, POPOVER_TITLE), "the popover names the pull request");
    assert!(has(&harness, "The commits are already in Code View's mirror"));
    let worktree = worktree_of(&clone);
    assert!(has(&harness, &worktree.display().to_string()), "the new worktree's folder is shown");
    assert!(has(&harness, "recommended"), "the worktree is the recommended place");
    assert!(has(&harness, "on main, clean"), "the clone's state is shown");
    let codex = harness.get_by_role_and_label(Role::RadioButton, "Codex");
    assert!(codex.accesskit_node().is_disabled(), "an agent that is not installed is greyed");
    assert!(has(&harness, "Codex not installed."));
    assert!(harness.query_by_label("Set up in Settings › Assistant").is_some());

    harness.click_at(harness.get_by_role_and_label(Role::RadioButton, "Claude Code").rect());
    harness.run_steps(3);
    assert!(
        harness.query_by_label("Check out and open Claude Code").is_some(),
        "the button says what opens after"
    );
    harness.click_at(harness.get_by_label("Remember for this repository").rect());
    harness.run_steps(3);
    harness.click_at(harness.get_by_label("Check out and open Claude Code").rect());
    harness.step();
    harness.step();

    // While it runs: the header button counts the steps, the title bar names the running one.
    assert!(has(&harness, "Checking out…"), "the header button shows the progress");
    assert!(has(&harness, "Checkout #7 · "), "the title bar's chip names the checkout");
    assert!(has(&harness, "Fetch #7 from the mirror"), "the steps are listed");

    wait_ready(&mut harness);
    assert_eq!(head_of(&worktree), host.head_sha(), "the worktree has the pull request's head");
    assert_eq!(git(&worktree, &["branch", "--show-current"]), "feature");
    assert_eq!(head_of(&clone), git(&clone, &["rev-parse", "main"]), "the clone stays on main");
    assert!(!has(&harness, "Checkout #7 · "), "the chip leaves the title bar when done");
    let terminals = harness.state().services.agents.fake.take_terminals();
    assert_eq!(terminals.len(), 1, "one agent opened: {terminals:?}");
    assert_eq!(terminals[0].program, "claude");
    assert_eq!(terminals[0].dir, worktree, "the agent runs in the worktree");
    assert!(
        harness.query_by_label("Open Claude Code").is_some(),
        "the split button opens it again"
    );
    let settings = saved_settings(&harness);
    assert_eq!(settings.checkouts.remembered.len(), 1, "the choice is remembered");

    // The menu: where it is, the tools, the folder and the path, removal, the log.
    press(&mut harness, "Checkout options");
    for entry in ["Checked out in", "Terminal", "Claude Code", "Open folder", "Copy path"] {
        assert!(has(&harness, entry), "the menu has {entry}");
    }
    assert!(has_value(&harness, "last used"), "the last used tool is marked");
    assert!(!has(&harness, "Update checkout"), "nothing to update while it has the head");
    press(&mut harness, "Terminal");
    let terminals = harness.state().services.agents.fake.take_terminals();
    assert_eq!(terminals.len(), 1);
    assert!(terminals[0].program.starts_with("shell"), "the terminal opens: {terminals:?}");

    // Remove worktree asks first, then removes the folder and the record.
    press(&mut harness, "Checkout options");
    press(&mut harness, "Remove worktree…");
    wait_until(&mut harness, "the removal card", |harness| has(harness, "Remove this worktree?"));
    click_last(&mut harness, "Remove worktree");
    wait_until(&mut harness, "the removed worktree", |_| !worktree.exists());
    wait_until(&mut harness, "the button again", |harness| {
        harness.query_by_label("Checkout options").is_none()
    });
    assert_eq!(head_of(&clone), git(&clone, &["rev-parse", "main"]), "the clone is untouched");
}

#[test]
fn follows_a_new_head_silently_and_says_why_when_it_cannot() {
    let Setup { scratch: _scratch, mut host, mut harness, clone } = start("follow");
    open_form(&mut harness);
    click_last(&mut harness, "Check out");
    wait_ready(&mut harness);
    let worktree = worktree_of(&clone);

    // A push moves the clean worktree along: no toast, no popover, the chip stays plain.
    let pushed = host.push_lines_on_top("/// The greeting every caller shows.\n");
    // The record names the head once the update is done; asking git in every frame would spend
    // the frames (and the live probe's simulated time) on starting processes.
    wait_on_checkout(&mut harness, "the followed head", |harness| has_head(harness, &pushed));
    assert_eq!(head_of(&worktree), pushed, "the worktree follows the new head");
    settle_background(&mut harness);
    assert_eq!(harness.state().services.toasts.texts(), Vec::<&str>::new(), "silent");
    assert!(!has(&harness, "behind"), "the chip has nothing behind");
    assert!(!has(&harness, POPOVER_TITLE), "no popover opened");

    // A lock git left on the pull request's ref in the clone fails the next update: the fetch
    // brought the commit before it could not write the ref, so the chip says how far behind, the
    // menu offers the update with git's reason, and once the lock is gone the checkout follows
    // the head by itself at the retry.
    let lock = clone.join(".git").join("refs").join("codeview").join("pull").join("7");
    std::fs::create_dir_all(&lock).expect("ref folder");
    let lock = lock.join("head.lock");
    std::fs::write(&lock, "").expect("ref lock");
    let locked = host.push_lines_on_top("/// Waits for the lock.\n");
    // The failed update lands after the page drew its frame, so the wait is on the chip itself:
    // the frame after the record took the failure.
    wait_on_checkout(&mut harness, "the chip of the failed update", |harness| {
        has(harness, "Checked out · 1 commit behind")
    });
    assert!(
        record_of(&harness)
            .is_some_and(|record| record.log.iter().any(|line| line.contains("git refused"))),
        "the log names git's refusal: {}",
        describe(&harness)
    );
    press(&mut harness, "Checkout options");
    assert!(has(&harness, "Update checkout"), "the menu offers the update by hand");
    assert!(
        has_value(&harness, "1 behind · git refused: error: cannot lock ref"),
        "with git's reason"
    );
    press(&mut harness, "Checkout options");
    std::fs::remove_file(&lock).expect("lock gone");
    wait_on_checkout(&mut harness, "the retried head", |harness| has_head(harness, &locked));
    assert_eq!(head_of(&worktree), locked, "the retry moved the worktree without a click");
    assert!(!has(&harness, "behind"), "the chip is plain again");

    // A local commit blocks the next update: the chip says how far behind, the menu why.
    std::fs::write(worktree.join("NOTES.md"), "local\n").expect("local file");
    git(&worktree, &["add", "NOTES.md"]);
    git(&worktree, &["commit", "-q", "-m", "Take notes"]);
    let local = head_of(&worktree);
    host.push_lines_on_top("/// Says hello.\n");
    wait_on_checkout(&mut harness, "the behind chip", |harness| {
        has(harness, "Checked out · 1 commit behind")
    });
    assert_eq!(head_of(&worktree), local, "nothing of the local work moved");
    assert_eq!(harness.state().services.toasts.texts(), Vec::<&str>::new(), "still silent");
    press(&mut harness, "Checkout options");
    assert!(has(&harness, "Update checkout"), "the menu offers the update by hand");
    assert!(has_value(&harness, "1 behind · "), "with the reason");
    press(&mut harness, "Update checkout");
    wait_until(&mut harness, "the local commits card", |harness| {
        has(harness, "Update would drop 1 local commit")
    });
    assert!(harness.query_by_label("Keep as is").is_some());
    press(&mut harness, "Show in terminal");
    let terminals = harness.state().services.agents.fake.take_terminals();
    assert_eq!(terminals.len(), 1, "the terminal opens on the checkout: {terminals:?}");
    assert_eq!(terminals[0].dir, worktree);
    assert_eq!(head_of(&worktree), local, "showing changes nothing");
}

#[test]
fn cards_lead_on_from_each_dead_end() {
    let Setup { scratch: _scratch, host: _host, mut harness, clone } = start("cards");

    // A clone with changes: Your clone turns into the card, a worktree is the way on.
    let file = clone.join("src").join("lib.rs");
    let text = std::fs::read_to_string(&file).expect("tracked file");
    std::fs::write(&file, format!("// edited\n{text}")).expect("edited file");
    open_form(&mut harness);
    harness.click_at(harness.get_by_role_and_label(Role::RadioButton, "Your clone").rect());
    harness.run_steps(3);
    assert!(has(&harness, "YOUR CLONE HAS CHANGES"));
    assert!(has(&harness, "widgets has 1 uncommitted file"));
    press(&mut harness, "Open the clone");
    assert_eq!(cv_runtime::toasts::opened_folder(&harness.ctx), Some(clone.clone()));
    press(&mut harness, "Use a new worktree");
    assert!(
        harness.query_by_role_and_label(Role::RadioButton, "New worktree").is_some(),
        "back at the choices"
    );
    std::fs::write(&file, text).expect("restored file");

    // A taken folder fails the checkout; Retry runs it again once the folder is free.
    let worktree = worktree_of(&clone);
    std::fs::create_dir_all(&worktree).expect("taken folder");
    std::fs::write(worktree.join("other.txt"), "not ours\n").expect("other file");
    click_last(&mut harness, "Check out");
    wait_until(&mut harness, "the failure card", |harness| has(harness, "FAILED"));
    assert!(has(&harness, "Checkout failed"), "the header button says it failed");
    assert!(harness.query_by_label("Copy log").is_some());
    assert!(worktree.join("other.txt").exists(), "a folder the checkout did not make stays");
    std::fs::remove_dir_all(&worktree).expect("freed folder");
    press(&mut harness, "Retry");
    wait_ready(&mut harness);
    assert!(worktree.join("src").join("lib.rs").exists());
}

#[test]
fn adopts_a_branch_checked_out_already() {
    let Setup { scratch: _scratch, host: _host, mut harness, clone } = start("adopt");
    git(&clone, &["switch", "-q", "feature"]);
    open_form_card(&mut harness, "ALREADY CHECKED OUT");
    assert!(harness.query_by_label("Update it").is_some());
    press(&mut harness, "Open it");
    wait_ready(&mut harness);
    press(&mut harness, "Checkout options");
    assert!(has(&harness, "Opened from your clone"));
    assert!(has(&harness, &clone.display().to_string()), "the clone is the checkout");
    assert!(!has(&harness, "Remove worktree…"), "a clone is never offered for removal");
}

#[test]
fn asks_for_a_fork_and_names_its_branch() {
    let Setup { scratch: _scratch, host: _host, mut harness, clone } = start("fork");
    // The branch is not on the clone's remote: the pull request comes from a fork.
    git(&clone, &["update-ref", "-d", "refs/remotes/origin/feature"]);
    open_form(&mut harness);
    click_last(&mut harness, "Check out");
    wait_until(&mut harness, "the fork card", |harness| has(harness, "PULL REQUEST FROM A FORK"));
    assert!(harness.query_by_label("Cancel").is_some());
    click_last(&mut harness, "Check out");
    wait_ready(&mut harness);
    let worktree = worktree_of(&clone);
    assert_eq!(git(&worktree, &["branch", "--show-current"]), "pr-7-feature");
    let config = git(&worktree, &["config", "--list", "--local"]);
    assert!(!config.contains("branch.pr-7-feature.merge"), "a fork's branch has no upstream");
}

#[test]
fn clones_from_the_mirror_without_a_clone() {
    let Setup { scratch, host, mut harness, clone: _clone } = start("no-clone");
    harness.state_mut().services.settings.checkouts.search_folders = Some(Vec::new());
    open_form_card(&mut harness, "NO LOCAL CLONE FOUND");
    assert!(harness.query_by_label("Pick existing clone…").is_some());
    let target = scratch.path().join("fresh");
    std::fs::create_dir_all(&target).expect("target folder");
    harness.state().services.checkouts.answer_folder_dialog(Some(target.clone()));
    wait_until(&mut harness, "the mirror", |harness| {
        harness
            .query_by_label("Clone into a folder…")
            .is_some_and(|button| !button.accesskit_node().is_disabled())
    });
    press(&mut harness, "Clone into a folder…");
    wait_ready(&mut harness);
    let fresh = target.join("widgets");
    assert_eq!(head_of(&fresh), host.head_sha());
    let pinned = &harness.state().services.settings.checkouts.pinned_clones;
    assert_eq!(pinned.values().collect::<Vec<_>>(), [&fresh], "the new clone is pinned");
    let origin = git(&fresh, &["remote", "get-url", "origin"]);
    assert!(
        origin.ends_with("/acme/widgets.git") && !origin.contains('@'),
        "the remote has no credentials: {origin}"
    );
}

/// Opens the popover and waits for a card instead of the form.
fn open_form_card(harness: &mut Harness<'_, ReviewApp>, card: &str) {
    press(harness, "Check out");
    wait_until(harness, card, |harness| has(harness, card));
}

#[test]
fn settings_section_lists_clones_folders_and_the_pattern() {
    let Setup { scratch, host: _host, mut harness, clone: _clone } = start("settings");
    harness.state_mut().navigator.go(Route::Settings);
    wait_until(&mut harness, "Settings", |harness| harness.state().route == Route::Settings);
    harness.click_at(
        harness.query_all_by_label("Local checkouts").next().expect("the section").rect(),
    );
    wait_until(&mut harness, "the section", |harness| has(harness, "Folder for new worktrees"));
    let dev = scratch.path().join("dev");
    assert!(has(&harness, &dev.display().to_string()), "the search folder is listed");
    assert!(has(&harness, "Example: "), "the pattern shows where it puts #12");
    assert!(has(&harness, "pr-12-login-cache"));
    for option in ["Ask each time", "Claude Code", "Codex"] {
        assert!(has(&harness, option), "Open by default offers {option}");
    }

    let added = scratch.path().join("more");
    std::fs::create_dir_all(&added).expect("added folder");
    harness.state().services.checkouts.answer_folder_dialog(Some(added.clone()));
    press(&mut harness, "Add folder…");
    wait_until(&mut harness, "the added folder", |harness| {
        has(harness, &added.display().to_string())
    });
    let saved = saved_settings(&harness);
    assert_eq!(saved.checkouts.search_folders, Some(vec![dev, added]));

    press(&mut harness, "Set up in Settings › Assistant");
    wait_until(&mut harness, "the Assistant section", |harness| has(harness, "Show the assistant"));
}
