//! Where the assistant's agent and model chip sits, end to end on the mocked GitHub host
//! ([`super::github_mock`]) with a scripted agent. It is always in the title line, left of "New
//! conversation" and centred with those buttons, in the card, in the panel and in the mini chat's
//! title line, with no setting involved; its menu switches the model from there, and the effort
//! when the model lists efforts, as the default effort of Settings → Assistant does for a new
//! conversation. Asserts state and geometry only. Needs `git` on PATH, no network, no real CLI.
//! `cargo test -p review-app model_chip`

use egui::{Rect, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

use super::ReviewApp;
use super::assistant_script::{
    FIRST, answer_text, answered, ask, follow_up, install_claude_with_efforts, wait_for_prompts,
    wait_for_session,
};
use super::github_mock::{GitHubHost, open_pull_request};
use super::walkthrough::{app, click_now, press, press_role, wait_until};
use cv_pr_assistant::mini::SHRINK;
use cv_runtime::route::Route;
use cv_testkit::{Clicks, ScratchDir};

const CHIP: &str = "Claude · ";
const NEW: &str = "New conversation (";
const EFFORT: &str = "Effort, from the next question";

#[test]
fn the_model_chip_sits_in_the_title_line_of_card_panel_and_mini_chat() {
    let (mut harness, _agent, _scratch) = answered("model-chip", true);
    assert!(
        is_in_line(chip(&harness), button(&harness, NEW)),
        "the chip is in the card's title line"
    );

    pick(&mut harness, "CLI default");
    wait_until(&mut harness, "the model switched from the title line", |harness| {
        chip_label(harness).contains("CLI default")
    });
    assert!(is_in_line(chip(&harness), button(&harness, NEW)), "still in the title line");

    harness.click_at(harness.get_by_label_contains("Expand (").rect());
    wait_until(&mut harness, "the chip in the panel's title line", |harness| {
        harness.query_by_label("Collapse (Esc)").is_some()
            && is_in_line(chip(harness), button(harness, NEW))
    });
    harness.click_at(harness.get_by_label("Collapse (Esc)").rect());
    wait_until(&mut harness, "the card again", |harness| {
        harness.query_by_label_contains("Expand (").is_some()
    });

    let center = harness.get_by_label(FIRST).rect().center();
    click_now(&mut harness, center);
    wait_until(&mut harness, "the chip in the mini chat's title line", |harness| {
        harness.query_by_label(SHRINK).is_some()
            && is_in_line(chip(harness), button(harness, SHRINK))
    });
    pick(&mut harness, "Haiku");
    wait_until(&mut harness, "the model switched from the mini chat", |harness| {
        chip_label(harness).starts_with("Claude · claude-haiku")
    });
}

/// The one chip on screen: a single button, wherever it sits.
fn chip(harness: &Harness<'_, ReviewApp>) -> Rect {
    let mut chips = chips(harness);
    let found = chips.next().expect("the chip");
    assert!(chips.next().is_none(), "one chip, not one in the title line and one below");
    found.rect()
}

fn chip_label(harness: &Harness<'_, ReviewApp>) -> String {
    chips(harness).next().and_then(|node| node.accesskit_node().label()).unwrap_or_default()
}

fn chips<'a>(
    harness: &'a Harness<'_, ReviewApp>,
) -> impl Iterator<Item = egui_kittest::Node<'a>> + 'a {
    harness
        .query_all_by_role(Role::Button)
        .filter(|node| node.accesskit_node().label().is_some_and(|label| label.starts_with(CHIP)))
}

fn button(harness: &Harness<'_, ReviewApp>, label: &str) -> Rect {
    harness.get_by_label_contains(label).rect()
}

/// Left of `button`, in its row: the same vertical centre within a point.
fn is_in_line(chip: Rect, button: Rect) -> bool {
    (chip.center().y - button.center().y).abs() <= 1.0 && chip.right() <= button.left()
}

/// Opens the chip's menu and picks `item`.
fn pick(harness: &mut Harness<'_, ReviewApp>, item: &str) {
    let at = chip(harness).center();
    click_now(harness, at);
    wait_until(harness, "the chip's menu", |harness| harness.query_by_label(item).is_some());
    harness.click_at(harness.get_by_label(item).rect());
    harness.run_steps(4);
}

/// A model that lists efforts offers them in the chip's menu; the one picked starts the next
/// session. Without efforts the menu has no such section.
#[test]
fn the_chip_offers_the_model_efforts_from_the_next_question() {
    {
        let (mut harness, _agent, _scratch) = answered("model-chip-no-efforts", false);
        open_menu(&mut harness, "Model, from the next question");
        assert!(harness.query_by_label(EFFORT).is_none(), "the models list no efforts");
    }

    let scratch = ScratchDir::new("model-chip-efforts");
    let host = GitHubHost::with_pull_request(scratch.path());
    let mut harness = app(&scratch, &[host.connection("gh", "Acme")]);
    install_claude_with_efforts(&harness);
    open_pull_request(&mut harness);
    ask(&mut harness, "What changed?");
    let (config, mut agent) = wait_for_session(&mut harness);
    assert_eq!(config.pick.effort.as_deref(), Some("low"), "Fastest's own");
    wait_for_prompts(&mut harness, &mut agent);
    answer_text(&agent, "A rename.");
    wait_until(&mut harness, "the answer", |harness| harness.query_by_label("A rename.").is_some());

    open_menu(&mut harness, EFFORT);
    assert!(harness.query_by_label("Model default").is_some());
    harness.click_at(harness.get_by_label("high").rect());
    wait_until(&mut harness, "the menu closed on the pick", |harness| {
        harness.query_by_label(EFFORT).is_none()
    });
    follow_up(&mut harness, "And why?");
    let (config, _agent) = wait_for_session(&mut harness);
    assert_eq!(config.pick.effort.as_deref(), Some("high"), "the next session's effort");
    assert_eq!(config.pick.model.as_deref(), Some("claude-haiku"));
}

/// The default effort picked in Settings → Assistant starts a new conversation's session.
#[test]
fn the_default_effort_from_settings_starts_a_new_conversation() {
    let scratch = ScratchDir::new("model-chip-settings-effort");
    let host = GitHubHost::with_pull_request(scratch.path());
    let mut harness = app(&scratch, &[host.connection("gh", "Acme")]);
    install_claude_with_efforts(&harness);
    harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Comma);
    press(&mut harness, "Assistant");
    wait_until(&mut harness, "the efforts of the fastest model", |harness| {
        harness.query_by_label("Effort").is_some() && harness.query_by_label("high").is_some()
    });
    if harness.query_by_role_and_label(Role::RadioButton, "high").is_some() {
        press_role(&mut harness, Role::RadioButton, "high");
    } else {
        press(&mut harness, "Model default");
        press(&mut harness, "high");
    }
    assert_eq!(harness.state().services.settings.assistant.claude_effort.as_deref(), Some("high"));

    harness.state_mut().navigator.go(Route::MyPullRequests);
    open_pull_request(&mut harness);
    ask(&mut harness, "What changed?");
    let (config, _agent) = wait_for_session(&mut harness);
    assert_eq!(config.pick.effort.as_deref(), Some("high"));
}

/// Opens the chip's menu and waits for `heading` in it.
fn open_menu(harness: &mut Harness<'_, ReviewApp>, heading: &str) {
    let at = chip(harness).center();
    click_now(harness, at);
    wait_until(harness, "the chip's menu", |harness| harness.query_by_label(heading).is_some());
}

mod access;
mod prompt;
