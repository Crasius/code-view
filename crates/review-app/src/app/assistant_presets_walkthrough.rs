//! The review presets and the queued follow-up end to end: the real app against the mocked GitHub
//! host with a scripted Claude Code ([`cv_services::agents::FakeAgents`]). The empty conversation
//! offers the presets; one sends its own prompt under its short question. While an answer runs, a
//! follow-up waits in its row and goes out once the answer is done; after a stopped answer it waits
//! for "Send now", "Edit" brings it back into the composer and "Remove" drops it. The composer's
//! "Review presets" menu offers the presets in a conversation with turns. Asserts labels and what
//! the fake session received. Enter queues as "Queue" does, and a taken slot refuses both. Needs
//! `git` on PATH, no network, no real CLI.
//! `cargo test -p review-app assistant_presets`

use egui::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use review_agent::{AgentEvent, FakeAgent, Usage};

use super::ReviewApp;
use super::assistant_script::{
    FOLLOW_UP_HINT, answer_text, composer_text, follow_up, install_claude, wait_for_prompts,
    wait_for_session,
};
use super::github_mock::{GitHubHost, open_pull_request};
use super::walkthrough::{app, has, press_button, type_into, wait_until};
use cv_testkit::{Clicks, ScratchDir};

const PRESETS: [&str; 5] =
    ["Summarize", "Reading order", "Risk review", "Security pass", "Test gaps"];
const EXPLAIN: &str = "Explain these lines";
const QUEUED: &str = "Queued follow-up";
const SEND_NOW: &str = "Send now";

fn has_group(harness: &Harness<'_, ReviewApp>, name: &str) -> bool {
    harness
        .query_all_by(|node| node.role() == Role::Group && node.label().as_deref() == Some(name))
        .next()
        .is_some()
}

/// The pull request open with the presets in its empty conversation, "Risk review" asked and its
/// session started.
fn risk_review_asked(name: &str) -> (Harness<'static, ReviewApp>, FakeAgent, ScratchDir) {
    let scratch = ScratchDir::new(name);
    let host = GitHubHost::with_pull_request(scratch.path());
    let mut harness = app(&scratch, &[host.connection("gh", "Acme")]);
    install_claude(&harness, true);
    open_pull_request(&mut harness);
    wait_until(&mut harness, "the presets", |harness| {
        PRESETS.iter().all(|label| harness.query_by_role_and_label(Role::Button, label).is_some())
    });
    assert!(harness.query_by_label(EXPLAIN).is_none(), "no lines attached");

    press_button(&mut harness, "Risk review");
    let (_, mut agent) = wait_for_session(&mut harness);
    let prompts = wait_for_prompts(&mut harness, &mut agent);
    let [Some(prompt)] = prompts.as_slice() else { panic!("one prompt: {prompts:?}") };
    assert!(prompt.starts_with("Review what this pull request can break"), "{prompt}");
    assert!(prompt.contains("`path:line`"), "it asks for citations: {prompt}");
    wait_until(&mut harness, "the preset's question", |harness| {
        harness.query_by_label("Review the risks").is_some()
    });
    agent.emit(AgentEvent::Started { session_id: "s-1".into(), model: "claude-haiku".into() });
    (harness, agent, scratch)
}

/// Types `text` into the busy composer and queues it with "Queue".
fn queue(harness: &mut Harness<'_, ReviewApp>, text: &str) {
    type_into(harness, FOLLOW_UP_HINT, text);
    press_button(harness, "Queue");
    wait_until(harness, "the queued follow-up", |harness| {
        has_group(harness, QUEUED) && harness.query_by_label(text).is_some()
    });
}

#[test]
fn a_preset_asks_its_prompt_and_a_queued_follow_up_goes_out_after_the_answer() {
    let (mut harness, mut agent, _scratch) = risk_review_asked("assistant-presets-queue");

    queue(&mut harness, "And the tests?");
    assert_eq!(composer_text(&harness), "", "queueing empties the composer");
    assert!(has(&harness, "Sends when the answer is done"));
    answer_text(&agent, "One risk: src/lib.rs:1");
    let prompts = wait_for_prompts(&mut harness, &mut agent);
    let [Some(prompt)] = prompts.as_slice() else { panic!("one prompt: {prompts:?}") };
    assert!(prompt.ends_with("And the tests?"), "the follow-up went out: {prompt}");
    wait_until(&mut harness, "the row gone", |harness| !has_group(harness, QUEUED));
}

#[test]
fn a_follow_up_kept_after_a_stop_can_be_sent_edited_or_removed() {
    let (mut harness, mut agent, _scratch) = risk_review_asked("assistant-presets-kept");

    queue(&mut harness, "And the tests?");
    press_button(&mut harness, "Stop");
    assert_eq!(wait_for_prompts(&mut harness, &mut agent), [None], "interrupted");
    agent.emit(AgentEvent::TurnDone(Usage::default()));
    wait_until(&mut harness, "Send now", |harness| {
        harness.query_by_role_and_label(Role::Button, SEND_NOW).is_some()
    });
    assert!(has(&harness, "Not sent: the answer did not finish"));

    press_button(&mut harness, "Edit");
    wait_until(&mut harness, "the follow-up back in the composer", |harness| {
        !has_group(harness, QUEUED) && composer_text(harness) == "And the tests?"
    });
    let input = harness
        .query_all_by_role(Role::MultilineTextInput)
        .find(|node| node.value().as_deref() == Some("And the tests?"))
        .expect("the composer")
        .rect();
    harness.click_at(input);
    harness.key_press(egui::Key::Enter);
    harness.step();
    let prompts = wait_for_prompts(&mut harness, &mut agent);
    assert!(
        prompts
            .last()
            .is_some_and(|prompt| prompt.as_deref().is_some_and(|p| p.ends_with("And the tests?")))
    );

    queue(&mut harness, "And the docs?");
    press_button(&mut harness, "Remove");
    wait_until(&mut harness, "the row removed", |harness| !has_group(harness, QUEUED));
    agent.emit(AgentEvent::TurnDone(Usage::default()));
    wait_until(&mut harness, "the answer's end", |harness| {
        harness.query_by_label("The agent finished without an answer.").is_some()
    });
    assert!(agent.take_prompts().is_empty(), "nothing removed went out");
}

/// Enter in the busy composer queues as "Queue" does. With the slot taken, Enter does nothing,
/// the composer keeps its text and "Queue" is disabled.
#[test]
fn enter_queues_while_the_answer_runs_and_a_taken_slot_refuses() {
    let (mut harness, _agent, _scratch) = risk_review_asked("assistant-presets-enter");
    type_into(&mut harness, FOLLOW_UP_HINT, "And the tests?");
    harness.key_press(egui::Key::Enter);
    wait_until(&mut harness, "the follow-up queued with Enter", |harness| {
        has_group(harness, QUEUED) && composer_text(harness).is_empty()
    });

    type_into(&mut harness, FOLLOW_UP_HINT, "And the docs?");
    harness.key_press(egui::Key::Enter);
    // The frame that takes the key in.
    harness.step();
    assert_eq!(composer_text(&harness), "And the docs?", "the composer keeps its text");
    assert!(harness.query_by_label("And the tests?").is_some(), "the first one stays queued");
    let queue = harness.get_by_role_and_label(Role::Button, "Queue");
    assert!(queue.accesskit_node().is_disabled(), "one follow-up is queued already");
}

/// In a conversation with turns the presets are in the composer's menu; picked while an answer
/// runs, one is queued under its short question.
#[test]
fn the_presets_menu_at_the_composer_offers_them_in_a_conversation() {
    let (mut harness, agent, _scratch) = risk_review_asked("assistant-presets-menu");
    answer_text(&agent, "Done.");
    follow_up(&mut harness, "Anything else?");
    press_button(&mut harness, "Review presets");
    wait_until(&mut harness, "the presets' menu", |harness| {
        PRESETS.iter().all(|label| harness.query_by_role_and_label(Role::MenuItem, label).is_some())
    });
    assert!(harness.query_by_role_and_label(Role::MenuItem, EXPLAIN).is_none());
    let at = harness.get_by_role_and_label(Role::MenuItem, "Summarize").rect();
    harness.click_at(at);
    wait_until(&mut harness, "the preset queued", |harness| {
        has_group(harness, QUEUED)
            && harness.query_by_label("Summarize this pull request").is_some()
    });
}
