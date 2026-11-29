//! Drives a running turn's stall line and the actions a turn offers when it ends, with the fake
//! CLIs: the real app against the mocked GitHub host with a scripted Claude Code
//! ([`cv_services::agents::FakeAgents`]). A retry and a silence each show one line until the CLI
//! writes again, and "Stop the answer" under a silence interrupts the session; a stopped turn and
//! one that ended without an answer offer "Ask again", a failed one "Retry", "Continue in
//! terminal" and "Copy details", and each asks the same prompt again. Needs `git` on PATH, no
//! network, no real CLI.

use egui::{OutputCommand, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use review_agent::{AgentError, AgentEvent, FakeAgent, Usage};

use super::ReviewApp;
use super::assistant_script::{ask, install_claude, wait_for_prompts, wait_for_session};
use super::github_mock::{GitHubHost, open_pull_request};
use super::walkthrough::{app, has, press_button, press_role, wait_until};
use cv_testkit::{Clicks, ScratchDir};

const QUESTION: &str = "Does the parser keep the last newline?";
const RETRYING: &str = "Retrying, attempt 2 of 5: overloaded";
const SILENT: &str = "No output from Claude Code for 45 s. Still waiting.";
const STOP_LINK: &str = "Stop the answer";
const EMPTY: &str = "The agent finished without an answer.";
const TERMINAL: &str = "Continue in terminal";

/// The app with the pull request open and [`QUESTION`] asked; the session has its prompt and
/// started.
fn asked(name: &str) -> (Harness<'static, ReviewApp>, FakeAgent, ScratchDir) {
    let scratch = ScratchDir::new(name);
    let host = GitHubHost::with_pull_request(scratch.path());
    let mut harness = app(&scratch, &[host.connection("gh", "Acme")]);
    install_claude(&harness, true);
    open_pull_request(&mut harness);
    ask(&mut harness, QUESTION);
    let (_, mut agent) = wait_for_session(&mut harness);
    assert_eq!(wait_for_prompts(&mut harness, &mut agent), [Some(QUESTION.to_owned())]);
    agent.emit(AgentEvent::Started { session_id: "s-1".into(), model: "claude-haiku".into() });
    (harness, agent, scratch)
}

/// The buttons labelled exactly `label`.
fn buttons(harness: &Harness<'_, ReviewApp>, label: &str) -> usize {
    harness.query_all_by_role_and_label(Role::Button, label).count()
}

/// Clicks "Copy details" with the pointer resting on it first and returns the text the app put
/// on the clipboard in the next few frames, if any. [`press_button`] settles past the frame that
/// carries the copy command, so this reads each frame's output itself.
fn copy_details(harness: &mut Harness<'_, ReviewApp>) -> Option<String> {
    let rect = harness.get_by_role_and_label(Role::Button, "Copy details").rect();
    harness.hover_at(rect.center());
    harness.step();
    harness.click_at(rect);
    (0..4).find_map(|_| {
        harness.step();
        harness.output().platform_output.commands.iter().find_map(|command| match command {
            OutputCommand::CopyText(text) => Some(text.clone()),
            _ => None,
        })
    })
}

/// A retry shows its line until the next text; a silence shows its line, follows the engine's
/// later notice and goes when the CLI is heard again.
#[test]
fn a_retry_and_a_silence_show_until_the_cli_writes() {
    let (mut harness, agent, _scratch) = asked("assistant-turns-stall");
    agent.emit(AgentEvent::Retrying {
        attempt: Some(2),
        of: Some(5),
        delay_ms: None,
        reason: "overloaded".into(),
    });
    wait_until(&mut harness, "the retry line", |harness| has(harness, RETRYING));
    assert!(
        harness.query_by_role_and_label(Role::Link, STOP_LINK).is_none(),
        "a retry is progress"
    );

    agent.emit(AgentEvent::Text("It does".into()));
    wait_until(&mut harness, "the next text", |harness| {
        has(harness, "It does") && !has(harness, RETRYING)
    });

    agent.emit(AgentEvent::Silent { seconds: 45 });
    wait_until(&mut harness, "the silence line", |harness| {
        has(harness, SILENT) && harness.query_by_role_and_label(Role::Link, STOP_LINK).is_some()
    });
    agent.emit(AgentEvent::Silent { seconds: 90 });
    wait_until(&mut harness, "the later notice", |harness| {
        has(harness, "No output from Claude Code for 90 s.") && !has(harness, SILENT)
    });
    agent.emit(AgentEvent::Heard);
    wait_until(&mut harness, "the CLI heard again", |harness| {
        !has(harness, "No output from")
            && harness.query_by_role_and_label(Role::Link, STOP_LINK).is_none()
    });
}

/// "Stop the answer" under a silence interrupts the session; the composer's Stop shows stopping
/// and the line goes. The stopped turn keeps "Stopped." and "Ask again" asks the same prompt.
#[test]
fn stop_the_answer_interrupts_and_ask_again_repeats_the_question() {
    let (mut harness, mut agent, _scratch) = asked("assistant-turns-stop");
    agent.emit(AgentEvent::Silent { seconds: 45 });
    wait_until(&mut harness, "the silence line", |harness| has(harness, SILENT));
    press_role(&mut harness, Role::Link, STOP_LINK);
    assert_eq!(wait_for_prompts(&mut harness, &mut agent), [None], "the session was interrupted");
    wait_until(&mut harness, "the stopping answer", |harness| {
        let stop = harness.query_by_role_and_label(Role::Button, "Stop");
        stop.is_some_and(|stop| stop.accesskit_node().is_disabled()) && !has(harness, SILENT)
    });

    agent.emit(AgentEvent::TurnDone(Usage::default()));
    wait_until(&mut harness, "the stopped turn", |harness| {
        has(harness, "Stopped.") && buttons(harness, "Ask again") == 1
    });
    press_button(&mut harness, "Ask again");
    assert_eq!(wait_for_prompts(&mut harness, &mut agent), [Some(QUESTION.to_owned())]);
}

/// A failed turn offers Retry, Continue in terminal and Copy details, and Retry asks the same
/// prompt; a turn that ends without text says so and offers Ask again. A finished answer still
/// offers no "Copy".
#[test]
fn a_failed_or_empty_turn_offers_its_next_step() {
    let (mut harness, mut agent, _scratch) = asked("assistant-turns-ends");
    // The title line has its own Continue in terminal, the page may have its own Retry.
    let (terminals, retries) = (buttons(&harness, TERMINAL), buttons(&harness, "Retry"));
    agent.emit(AgentEvent::Failed(AgentError::Turn("The sandbox denied it.".into())));
    wait_until(&mut harness, "the failed turn", |harness| {
        has(harness, "The sandbox denied it.")
            && buttons(harness, "Retry") == retries + 1
            && buttons(harness, "Copy details") == 1
            && buttons(harness, TERMINAL) == terminals + 1
    });
    assert_eq!(buttons(&harness, "Copy"), 0, "never a bare Copy");
    assert_eq!(
        copy_details(&mut harness).as_deref(),
        Some("The sandbox denied it."),
        "Copy details copies the message"
    );
    assert!(agent.take_prompts().is_empty(), "copying asks nothing");
    press_button(&mut harness, "Retry");
    assert_eq!(wait_for_prompts(&mut harness, &mut agent), [Some(QUESTION.to_owned())]);
    wait_until(&mut harness, "the retried turn", |harness| {
        !has(harness, "The sandbox denied it.") && buttons(harness, "Copy details") == 0
    });

    agent.emit(AgentEvent::TurnDone(Usage { input: 10, output: 0, cache_read: 0, cache_write: 0 }));
    wait_until(&mut harness, "the turn without an answer", |harness| {
        has(harness, EMPTY) && buttons(harness, "Ask again") == 1
    });
    assert!(has(&harness, "10 in · 0 out"), "the usage footer stays under an empty answer");
    press_button(&mut harness, "Ask again");
    assert_eq!(wait_for_prompts(&mut harness, &mut agent), [Some(QUESTION.to_owned())]);
    agent.emit(AgentEvent::Text("It keeps it.".into()));
    agent.emit(AgentEvent::TurnDone(Usage::default()));
    wait_until(&mut harness, "the answer", |harness| {
        has(harness, "It keeps it.") && !has(harness, EMPTY)
    });
    assert_eq!(buttons(&harness, "Ask again"), 0, "a finished answer offers no Ask again");
    assert_eq!(buttons(&harness, "Retry"), retries, "a finished answer offers no Retry");
    assert_eq!(buttons(&harness, "Copy"), 0, "a finished answer offers no Copy");
}
