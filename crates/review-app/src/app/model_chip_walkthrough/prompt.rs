//! The prompt a conversation started with, from the chip menu's last section, end to end on the
//! mocked GitHub host with a scripted agent: the view replaces the transcript with the stored
//! prompt and its facts, copies it, and leads back by its button, by Esc and by a new question; it
//! says when nothing is stored yet or the conversation is older than stored prompts, names the
//! mode the conversation switched to, and the menu opens Settings at Assistant; the mini chat's
//! menu, which has no prompt view, offers only that. Asserts state and
//! text only; no real CLI, no network. `cargo test -p review-app model_chip_walkthrough::prompt`

use egui::{Key, Rect, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::{AccessKitNode, Queryable};
use review_agent::FakeAgent;
use review_store::{DEFAULT_INSTRUCTIONS, chats_dir};
use serde_json::Value;

use super::super::assistant_script::{
    self, FIRST, PLACEHOLDER, answer_text, ask, follow_up, install_claude, open_chip_menu,
    running_turn, wait_for_prompts, wait_for_session,
};
use super::super::github_mock::{GitHubHost, open_pull_request};
use super::super::walkthrough::{app, click_now, copied, has, press_button, wait_until};
use super::ReviewApp;
use cv_pr_assistant::mini::SHRINK;
use cv_runtime::route::Route;
use cv_testkit::{Clicks, ScratchDir};

const HEADING: &str = "System prompt";
const SHOW: &str = "Show this conversation's prompt";
const EDIT: &str = "Edit the instructions in Settings";
const TITLE: &str = "The prompt this conversation started with";
const COPY: &str = "Copy prompt";
const BACK: &str = "Back to the conversation";
const SESSION: &str = "## This session (set by Code View)";
const ANSWER: &str = "A rename.";
const BEFORE: &str = "This conversation started before Code View kept prompts.";
const NOT_YET: &str = "The prompt is built when the first question is sent.";

/// [`running_turn`] with its answer in: the conversation has one finished turn.
fn answered(name: &str) -> (Harness<'static, ReviewApp>, ScratchDir) {
    let (mut harness, agent, scratch) = running_turn(name);
    answer_text(&agent, ANSWER);
    wait_until(&mut harness, "the answer", |harness| harness.query_by_label(ANSWER).is_some());
    (harness, scratch)
}

/// Opens the chip menu, finds its last section and shows the conversation's prompt.
fn show_prompt(harness: &mut Harness<'_, ReviewApp>) {
    open_chip_menu(harness);
    assert!(harness.query_by_label(HEADING).is_some(), "the prompt section");
    assert!(harness.query_by_label(EDIT).is_some(), "the way to the instructions");
    harness.click_at(harness.get_by_label(SHOW).rect());
    wait_until(harness, "the prompt view", |harness| harness.query_by_label(TITLE).is_some());
}

fn click(harness: &mut Harness<'_, ReviewApp>, label: &str) {
    harness.click_at(harness.get_by_role_and_label(Role::Button, label).rect());
}

/// The conversation is back in the transcript's place.
fn wait_for_conversation(harness: &mut Harness<'_, ReviewApp>, why: &str) {
    wait_until(harness, why, |harness| {
        harness.query_by_label(TITLE).is_none() && harness.query_by_label(ANSWER).is_some()
    });
}

/// The conversation has no turns: the composer asks for the first question.
fn is_empty_conversation(harness: &Harness<'_, ReviewApp>) -> bool {
    let is_first = |node: &AccessKitNode<'_>| {
        node.placeholder().is_some_and(|hint| hint.starts_with(PLACEHOLDER))
    };
    harness.query_by_label(TITLE).is_none() && harness.query_by(is_first).is_some()
}

/// Where the question composer is: it stays there while the view shows.
fn composer(harness: &Harness<'_, ReviewApp>) -> Rect {
    harness.get_by_role_and_label(Role::Group, "Question composer").rect()
}

/// Where the assistant's card is: it keeps its size while the view shows.
fn card(harness: &Harness<'_, ReviewApp>) -> Rect {
    harness.get_by_role_and_label(Role::Group, "Assistant card").rect()
}

#[test]
fn the_view_shows_and_copies_the_prompt_and_leads_back() {
    let (mut harness, _scratch) = answered("prompt-view");
    let before = composer(&harness);
    let unshown = card(&harness);
    show_prompt(&mut harness);
    let group = harness.get_by_role_and_label(Role::Group, "Conversation prompt").rect();
    assert!(group.contains_rect(harness.get_by_label(TITLE).rect()), "the view is the group");
    let after = composer(&harness);
    assert!((after.top() - before.top()).abs() <= 1.0, "the composer stays: {before:?} {after:?}");
    assert!(group.bottom() <= after.top(), "the view sits above the composer");
    assert!(has(&harness, SESSION), "the stored prompt");
    // The prompt with its access guide is longer than the view: it scrolls inside the view, and
    // the card keeps its size.
    let text = harness.get_by_label_contains(SESSION).rect();
    assert!(text.height() > group.height(), "the text {text:?} scrolls in the view {group:?}");
    let shown = card(&harness);
    assert!((shown.height() - unshown.height()).abs() <= 1.0, "{unshown:?} became {shown:?}");
    assert!(has(&harness, "Read only · Default instructions · started "), "the facts line");
    assert!(has(&harness, "Claude Code adds its own system prompt; Code View cannot show it."));
    assert!(harness.query_by_label(ANSWER).is_none(), "the view replaces the transcript");

    click(&mut harness, COPY);
    let text = copied(&mut harness).expect("the copied prompt");
    let first_sentence = DEFAULT_INSTRUCTIONS.split_inclusive(". ").next().unwrap_or_default();
    assert!(text.starts_with(first_sentence.trim_end()), "{text}");
    assert!(text.contains(SESSION), "{text}");
    harness.run_steps(2);
    assert!(harness.query_by_role_and_label(Role::Button, "Copied").is_some(), "the confirmation");

    click(&mut harness, BACK);
    wait_for_conversation(&mut harness, "the conversation after Back");
}

#[test]
fn esc_and_a_new_question_return_to_the_conversation() {
    let (mut harness, _scratch) = answered("prompt-view-esc");
    harness.click_at(harness.get_by_label_contains("Expand (").rect());
    wait_until(&mut harness, "the panel", |harness| {
        harness.query_by_label("Collapse (Esc)").is_some()
    });
    show_prompt(&mut harness);
    harness.key_press(Key::Escape);
    wait_for_conversation(&mut harness, "the conversation after Esc");
    assert!(harness.query_by_label("Collapse (Esc)").is_some(), "the panel stays open");

    show_prompt(&mut harness);
    follow_up(&mut harness, "And why?");
    wait_until(&mut harness, "the conversation with the new question", |harness| {
        harness.query_by_label(TITLE).is_none() && harness.query_by_label("And why?").is_some()
    });
}

#[test]
fn before_the_first_question_the_view_says_when_the_prompt_is_built() {
    let scratch = ScratchDir::new("prompt-view-empty");
    let host = GitHubHost::with_pull_request(scratch.path());
    let mut harness = app(&scratch, &[host.connection("gh", "Acme")]);
    install_claude(&harness, true);
    open_pull_request(&mut harness);
    show_prompt(&mut harness);
    assert!(harness.query_by_label(NOT_YET).is_some());
    // In the card the buttons wrap onto a second line, which the view scrolls into sight.
    press_button(&mut harness, BACK);
    wait_until(&mut harness, "the empty conversation", |harness| {
        harness.query_by_label(NOT_YET).is_none() && is_empty_conversation(harness)
    });

    show_prompt(&mut harness);
    press_button(&mut harness, EDIT);
    wait_for_assistant_settings(&mut harness);
}

/// Settings opened at Assistant, not at its first section.
fn wait_for_assistant_settings(harness: &mut Harness<'_, ReviewApp>) {
    wait_until(harness, "Settings at Assistant", |harness| {
        harness.state().route == Route::Settings && has(harness, "Default agent")
    });
    assert!(!has(harness, "One connection per account and host."), "not Connections");
}

/// The mini chat draws no prompt view, so its chip menu leads only to the instructions.
#[test]
fn the_mini_chat_menu_leads_to_the_instructions_only() {
    let (mut harness, _agent, _scratch) = assistant_script::answered("prompt-view-mini", true);
    let center = harness.get_by_label(FIRST).rect().center();
    click_now(&mut harness, center);
    wait_until(&mut harness, "the mini chat", |harness| harness.query_by_label(SHRINK).is_some());
    open_chip_menu(&mut harness);
    assert!(harness.query_by_label(HEADING).is_some(), "the prompt section");
    assert!(harness.query_by_label(SHOW).is_none(), "no prompt view to show");
    harness.click_at(harness.get_by_label(EDIT).rect());
    wait_for_assistant_settings(&mut harness);
}

#[test]
fn a_conversation_without_a_stored_prompt_offers_a_new_one() {
    let scratch = ScratchDir::new("prompt-view-older");
    let host = GitHubHost::with_pull_request(scratch.path());
    let dir = {
        let (mut harness, agent) = asked_in(&scratch, &host);
        answer_text(&agent, ANSWER);
        wait_until(&mut harness, "the answer", |harness| harness.query_by_label(ANSWER).is_some());
        chats_dir(&harness.state().services.paths)
    };
    forget_started_prompts(&dir);

    let mut harness = app(&scratch, &[host.connection("gh", "Acme")]);
    install_claude(&harness, true);
    open_pull_request(&mut harness);
    wait_until(&mut harness, "the kept answer", |harness| harness.query_by_label(ANSWER).is_some());
    show_prompt(&mut harness);
    assert!(harness.query_by_label(BEFORE).is_some());
    // The card's view scrolls: the message wraps onto as many lines as the font needs, and its
    // third line with DejaVu Sans puts the button's centre 6 points below the view's end. The
    // button is scrolled into the view before the click, as a user's wheel brings it; a click at
    // the button's place alone landed under the view and reached nothing.
    press_button(&mut harness, "New conversation");
    wait_until(&mut harness, "a new conversation", |harness| {
        harness.query_by_label(BEFORE).is_none() && is_empty_conversation(harness)
    });
}

/// The pull request open in a new app over `scratch`, a question asked and its prompt arrived at
/// the agent.
fn asked_in(scratch: &ScratchDir, host: &GitHubHost) -> (Harness<'static, ReviewApp>, FakeAgent) {
    let mut harness = app(scratch, &[host.connection("gh", "Acme")]);
    install_claude(&harness, true);
    open_pull_request(&mut harness);
    ask(&mut harness, "What changed?");
    let (_, mut agent) = wait_for_session(&mut harness);
    wait_for_prompts(&mut harness, &mut agent);
    (harness, agent)
}

/// Rewrites every saved chat in `dir` as a version before stored prompts wrote it.
fn forget_started_prompts(dir: &std::path::Path) {
    let files =
        std::fs::read_dir(dir).expect("the chats folder").map(|entry| entry.unwrap().path());
    for file in files {
        let mut stored: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        for chat in stored["chats"].as_array_mut().unwrap() {
            let removed = chat.as_object_mut().unwrap().remove("started_with");
            assert!(removed.is_some(), "the chat kept its prompt");
        }
        std::fs::write(&file, serde_json::to_vec(&stored).unwrap()).unwrap();
    }
}

#[test]
fn the_menu_opens_the_instructions_in_settings() {
    let (mut harness, _scratch) = answered("prompt-view-settings");
    open_chip_menu(&mut harness);
    harness.click_at(harness.get_by_label(EDIT).rect());
    wait_for_assistant_settings(&mut harness);
}

#[test]
fn a_switched_mode_keeps_the_started_one_and_says_so() {
    let (mut harness, agent, _scratch) = running_turn("prompt-view-switched");
    answer_text(&agent, ANSWER);
    wait_until(&mut harness, "the answer", |harness| harness.query_by_label(ANSWER).is_some());
    open_chip_menu(&mut harness);
    harness.click_at(harness.get_by_label("Auto").rect());
    harness.run_steps(4);

    follow_up(&mut harness, "And why?");
    let (config, mut resumed) = wait_for_session(&mut harness);
    assert_eq!(config.resume.as_deref(), Some("s-1"));
    wait_for_prompts(&mut harness, &mut resumed);
    // While the first answer in Auto still runs: the session runs in Auto already.
    show_prompt(&mut harness);
    assert!(has(&harness, "Read only · Default instructions"), "the mode it started in");
    assert!(has(
        &harness,
        "This conversation now runs in Auto. The agent was told so with the first question after \
         the switch."
    ));
}
