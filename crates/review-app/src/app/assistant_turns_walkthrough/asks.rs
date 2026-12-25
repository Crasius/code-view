//! The agent's requests as cards under the running turn, with the fake Claude Code: a command, a
//! file change and a question each draw their card with the CLI's title and what they ask for;
//! each button sends its answer and the card leaves, the step's row keeping the outcome. The
//! buttons follow what the CLI takes, no key answers a card while the composer has the focus, and
//! Stop takes an open card away. A turn whose calls Read only refused offers the switch to Auto,
//! which asks the question again in a session started in Auto. The mini chat puts "Answer" in
//! Stop's place and opens the conversation with the card. Needs `git` on PATH, no network, no
//! real CLI.

use egui::{Key, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use review_agent::{AccessMode, AgentEvent, Ask, AskAnswer, FakeAgent};

use super::super::ReviewApp;
use super::super::assistant_script::{
    FIRST, answered, command_ask, file_ask, question_ask, refused_turn, wait_for_prompts,
    wait_for_session,
};
use super::super::walkthrough::{
    click_now, has, has_group, is_disabled, press, press_button, type_into, wait_per_frame,
    wait_until,
};
use super::{QUESTION, asked, buttons};
use cv_pr_assistant::mini::{ANSWER, FOLLOW_UP, FULL, WAITING as WAITING_HINT};
use cv_testkit::ScratchDir;

const RUN_TITLE: &str = "Claude Code asks to run a command";
const REASON_HINT: &str = "Tell the agent why (optional)";
const LINE: &str = "git push --force-with-lease origin fix-parser";

/// Whether the card titled `title` shows.
fn has_card(harness: &Harness<'_, ReviewApp>, title: &str) -> bool {
    has_group(harness, title)
}

/// The agent puts `ask`; returns once its card titled `title` shows.
fn put(harness: &mut Harness<'_, ReviewApp>, agent: &FakeAgent, ask: Ask, title: &str) {
    agent.emit(AgentEvent::Asks(ask));
    wait_until(harness, title, |harness| has_card(harness, title));
}

/// The answers that reached `agent`, once there is one.
fn wait_for_answers(
    harness: &mut Harness<'_, ReviewApp>,
    agent: &mut FakeAgent,
) -> Vec<(String, AskAnswer)> {
    let take = |_: &Harness<'_, ReviewApp>| {
        Some(agent.take_answers()).filter(|answers| !answers.is_empty())
    };
    wait_per_frame(harness, "the answer", take)
}

/// A command, a file change and the CLI's variants: each card's buttons, its answer, its outcome
/// on the row; and no key reaches a card from the composer.
#[test]
fn a_request_card_sends_the_answer_its_button_names() {
    let (mut harness, mut agent, _scratch) = asked("assistant-asks-cards");
    put(&mut harness, &agent, command_ask("r1", LINE), RUN_TITLE);
    assert!(has(&harness, LINE), "the whole command");
    assert_eq!(buttons(&harness, "Allow"), 1);
    assert_eq!(buttons(&harness, "Deny"), 1);
    assert_eq!(buttons(&harness, "Allow for this conversation"), 0, "the CLI offers none");
    assert!(has(&harness, "Waiting for you"), "the working line waits for the reviewer");
    press_button(&mut harness, "Allow");
    assert_eq!(wait_for_answers(&mut harness, &mut agent), [("r1".to_owned(), AskAnswer::Allow)]);
    wait_until(&mut harness, "the allowed row", |harness| {
        !has_card(harness, RUN_TITLE) && has(harness, "Allowed by you")
    });

    let title = "Claude Code asks to change src/parser.rs";
    put(&mut harness, &agent, file_ask("r2", "src/parser.rs"), title);
    assert!(has(&harness, "src/parser.rs · +1 −1") && has(&harness, "+ let new = 2;"));
    type_into(&mut harness, REASON_HINT, "Not now.");
    press_button(&mut harness, "Deny");
    let denied = ("r2".to_owned(), AskAnswer::Deny("Not now.".into()));
    assert_eq!(wait_for_answers(&mut harness, &mut agent), [denied]);
    wait_until(&mut harness, "the denied row", |harness| {
        !has_card(harness, title) && has(harness, "Denied by you: Not now.")
    });

    let for_session = Ask { can_allow_for_session: true, ..command_ask("r3", "cargo test") };
    put(&mut harness, &agent, for_session, RUN_TITLE);
    assert_eq!(buttons(&harness, "Allow for this conversation"), 1);
    no_key_from_the_composer(&mut harness, &mut agent);
    // A focused button answers by Enter.
    harness.get_by_role_and_label(Role::Button, "Allow for this conversation").focus();
    harness.step();
    harness.key_press(Key::Enter);
    assert_eq!(
        wait_for_answers(&mut harness, &mut agent),
        [("r3".to_owned(), AskAnswer::AllowForSession)]
    );

    let refuse_only = Ask { can_allow: false, ..command_ask("r4", "make deploy") };
    let other = Ask { takes_reason: false, ..command_ask("r5", "cargo fmt") };
    wait_until(&mut harness, "the third card gone", |harness| !has_card(harness, RUN_TITLE));
    put(&mut harness, &agent, refuse_only, RUN_TITLE);
    assert_eq!(
        (buttons(&harness, "Decline"), buttons(&harness, "Allow"), buttons(&harness, "Deny")),
        (1, 0, 0)
    );
    press_button(&mut harness, "Decline");
    assert_eq!(
        wait_for_answers(&mut harness, &mut agent),
        [("r4".to_owned(), AskAnswer::Deny(String::new()))]
    );
    wait_until(&mut harness, "the fourth card gone", |harness| !has_card(harness, RUN_TITLE));
    put(&mut harness, &agent, other, RUN_TITLE);
    let has_field = |harness: &Harness<'_, ReviewApp>| {
        harness.query_by(|node| node.placeholder() == Some(REASON_HINT)).is_some()
    };
    assert!(!has_field(&harness), "the CLI takes no words with a refusal");
}

/// With the composer focused, Enter and Space answer nothing; a focused button answers by Enter.
fn no_key_from_the_composer(harness: &mut Harness<'_, ReviewApp>, agent: &mut FakeAgent) {
    let composer = harness
        .query_by(|node| {
            node.role() == Role::Group && node.label().as_deref() == Some("Question composer")
        })
        .expect("the question composer")
        .rect();
    harness
        .query_all_by_role(Role::MultilineTextInput)
        .find(|node| composer.contains_rect(node.rect()))
        .expect("the composer's field")
        .focus();
    harness.step();
    harness.key_press(Key::Enter);
    harness.key_press(Key::Space);
    harness.run_steps(4);
    assert!(agent.take_answers().is_empty(), "a key in the composer answers no card");
    assert!(has_card(harness, RUN_TITLE), "the card still waits");
}

/// A question: its options as buttons, "Send answer" disabled until one is chosen; "Skip" sends
/// the skip text. Stop takes an open card away and leaves its row unanswered.
#[test]
fn a_question_card_and_stop() {
    let (mut harness, mut agent, _scratch) = asked("assistant-asks-question");
    let title = "Claude Code asks a question";
    put(&mut harness, &agent, question_ask("r1", "Which parser?", &["Fast", "Strict"]), title);
    assert!(has(&harness, "Which parser?") && has(&harness, "Choice"));
    assert!(is_disabled(&harness, "Send answer"), "nothing chosen yet");
    press(&mut harness, "Strict");
    wait_until(&mut harness, "Send answer enabled", |harness| !is_disabled(harness, "Send answer"));
    press_button(&mut harness, "Send answer");
    let picked = AskAnswer::Answers(vec![("Which parser?".to_owned(), vec!["Strict".to_owned()])]);
    assert_eq!(wait_for_answers(&mut harness, &mut agent), [("r1".to_owned(), picked)]);
    wait_until(&mut harness, "the answered row", |harness| {
        !has_card(harness, title) && has(harness, "Answered: Strict")
    });

    put(&mut harness, &agent, question_ask("r2", "Which test?", &["Unit", "Walkthrough"]), title);
    press_button(&mut harness, "Skip");
    let skipped = AskAnswer::Deny("The reviewer skipped the question.".into());
    assert_eq!(wait_for_answers(&mut harness, &mut agent), [("r2".to_owned(), skipped)]);
    wait_until(&mut harness, "the skipped card gone", |harness| !has_card(harness, title));

    put(&mut harness, &agent, command_ask("r3", LINE), RUN_TITLE);
    press_button(&mut harness, "Stop");
    wait_until(&mut harness, "the card gone at Stop", |harness| {
        !has_card(harness, RUN_TITLE) && has(harness, "Not answered")
    });
    assert!(agent.take_answers().is_empty(), "Stop answers nothing itself");
}

/// A turn whose two calls Read only refused offers the switch; "Switch to Auto and ask again"
/// stores Auto and asks the question again in a session started in Auto.
#[test]
fn a_refused_turn_offers_to_ask_again_in_auto() {
    let (mut harness, agent, _scratch) = asked("assistant-asks-refused");
    refused_turn(&agent, 2);
    wait_until(&mut harness, "the refusal line", |harness| {
        has(harness, "Read only refused 2 steps.")
            && buttons(harness, "Switch to Auto and ask again") == 1
            && buttons(harness, "Switch to Auto") == 1
    });
    press_button(&mut harness, "Switch to Auto and ask again");
    let (config, mut auto) = wait_for_session(&mut harness);
    assert_eq!(config.access, AccessMode::Auto, "the new session runs in Auto");
    assert_eq!(harness.state().services.settings.assistant.access, AccessMode::Auto, "stored");
    let prompts = wait_for_prompts(&mut harness, &mut auto);
    assert!(
        prompts.iter().flatten().any(|prompt| prompt.contains(QUESTION)),
        "the turn's question again: {prompts:?}"
    );
}

/// Regression: "Switch to Auto" stores Auto while the Read only session still runs; the line then
/// drops the plain switch, whose second click did nothing visible, and keeps "Switch to Auto and
/// ask again".
#[test]
fn the_plain_switch_leaves_the_refusal_line_once_auto_is_stored() {
    let (mut harness, agent, _scratch) = asked("assistant-asks-refused-switch");
    refused_turn(&agent, 1);
    wait_until(&mut harness, "the refusal line", |harness| {
        buttons(harness, "Switch to Auto") == 1
            && buttons(harness, "Switch to Auto and ask again") == 1
    });
    press_button(&mut harness, "Switch to Auto");
    wait_until(&mut harness, "the line without the plain switch", |harness| {
        harness.state().services.settings.assistant.access == AccessMode::Auto
            && buttons(harness, "Switch to Auto") == 0
            && buttons(harness, "Switch to Auto and ask again") == 1
    });
    assert!(has(&harness, "Read only refused 1 step."), "the line stays");
}

/// The mini chat's follow-up, asked; returns once the agent's request waits there.
fn waiting_in_the_mini_chat(name: &str) -> (Harness<'static, ReviewApp>, FakeAgent, ScratchDir) {
    let (mut harness, mut agent, scratch) = answered(name, true);
    let center = harness.get_by_label(FIRST).rect().center();
    click_now(&mut harness, center);
    type_into(&mut harness, FOLLOW_UP, "Can you push it?");
    harness.key_press(Key::Enter);
    wait_for_prompts(&mut harness, &mut agent);
    agent.emit(AgentEvent::Asks(command_ask("r1", LINE)));
    wait_until(&mut harness, "Answer in Stop's place", |harness| {
        buttons(harness, ANSWER) == 1
            && buttons(harness, "Stop") == 0
            && has(harness, &format!("· {RUN_TITLE}"))
            && has(harness, "Waiting for you")
            && harness.query_by(|node| node.placeholder() == Some(WAITING_HINT)).is_some()
    });
    (harness, agent, scratch)
}

/// The mini chat while a request waits: the working line and the composer's hint wait for the
/// reviewer, "Answer" sits in Stop's place and opens the conversation with the card.
#[test]
fn the_mini_chat_leads_to_the_waiting_card() {
    let (mut harness, _agent, _scratch) = waiting_in_the_mini_chat("assistant-asks-mini");
    press_button(&mut harness, ANSWER);
    wait_until(&mut harness, "the card in the conversation", |harness| {
        has_card(harness, RUN_TITLE) && buttons(harness, "Allow") == 1
    });
}

/// Esc still stops the answer while "Answer" holds Stop's place: the request leaves unanswered.
#[test]
fn esc_in_the_mini_chat_stops_while_a_request_waits() {
    let (mut harness, mut agent, _scratch) = waiting_in_the_mini_chat("assistant-asks-mini-esc");
    harness.key_press(Key::Escape);
    wait_until(&mut harness, "Answer gone at Esc", |harness| buttons(harness, ANSWER) == 0);
    press_button(&mut harness, FULL);
    wait_until(&mut harness, "the request ended by Stop", |harness| {
        !has_card(harness, RUN_TITLE) && has(harness, "Not answered")
    });
    assert!(agent.take_answers().is_empty(), "Stop answers nothing itself");
}
