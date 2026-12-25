//! Drives the conversation's failure states with the fake CLIs: each failure shows its own state
//! and its next step. A usage limit moves the question to the other agent, a CLI that is too old
//! updates in a terminal, a Stop whose end never comes ends the process after its grace, a
//! resumed conversation the CLI lost starts anew, and the account terminals open in the cache
//! folder, never in the checkout. The blocks about the checkout's configuration are in
//! [`checkout_config`]. No real CLI, no network.

use std::time::Duration;

use egui::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use review_agent::{AgentError, AgentEvent, AgentKind, FakeAgent, SessionConfig, Usage};

use super::ReviewApp;
use super::assistant_script::{
    answer_text, ask, install_claude, install_codex, models, wait_for_prompts, wait_for_session,
};
use super::github_mock::{GitHubHost, open_pull_request};
use super::walkthrough::{app, has, press_button, pump_in_flight, type_into, wait_until};
use cv_services::agents::{FakeCli, FakeTerminal, account_dir};
use cv_testkit::ScratchDir;

const QUESTION: &str = "What does this PR change?";
const FOLLOW_UP: &str = "And the tests?";

/// The app, and what must outlive it: the mocked host serves git for as long as the test runs.
type Scene = (Harness<'static, ReviewApp>, GitHubHost, ScratchDir);

/// The pull request open in the app, Claude Code installed and signed in, and Codex as well when
/// `with_codex`; `claude` then replaces Claude Code's state before anything looked for it.
fn opened(name: &str, with_codex: bool, claude: Option<FakeCli>) -> Scene {
    let scratch = ScratchDir::new(name);
    let host = GitHubHost::with_pull_request(scratch.path());
    let mut harness = app(&scratch, &[host.connection("gh", "Acme")]);
    install_claude(&harness, true);
    if with_codex {
        install_codex(&harness);
    }
    if let Some(claude) = claude {
        harness.state().services.agents.fake.set(AgentKind::Claude, claude);
    }
    open_pull_request(&mut harness);
    (harness, host, scratch)
}

/// The question asked, its session started and its prompt sent.
fn asked(harness: &mut Harness<'_, ReviewApp>) -> (SessionConfig, FakeAgent) {
    ask(harness, QUESTION);
    let (config, mut agent) = wait_for_session(harness);
    assert_eq!(wait_for_prompts(harness, &mut agent), [Some(QUESTION.to_owned())]);
    (config, agent)
}

/// A usage limit says when it resets and moves the question to Codex, with the same prompt.
#[test]
fn a_usage_limit_moves_the_question_to_the_other_agent() {
    let (mut harness, _host, _scratch) = opened("assistant-failures-limit", true, None);
    let (_, agent) = asked(&mut harness);
    let limit = AgentError::UsageLimit {
        kind: AgentKind::Claude,
        resets_at: Some(review_core::clock::unix_seconds_ahead(Duration::from_secs(
            2 * 3_600 + 30,
        ))),
        message: "You've hit your limit".into(),
    };
    agent.emit(AgentEvent::Failed(limit));
    agent.emit(AgentEvent::TurnDone(Usage::default()));
    wait_until(&mut harness, "the usage limit's state", |harness| {
        has(harness, "usage limit") && has(harness, "Resets in 2 h")
    });

    assert!(has_button(&harness, "Copy details"), "the CLI's words can be copied");

    press_button(&mut harness, "Ask Codex instead");
    let (config, mut codex) = wait_for_session(&mut harness);
    assert_eq!(config.cli.kind, AgentKind::Codex);
    assert_eq!(wait_for_prompts(&mut harness, &mut codex), [Some(QUESTION.to_owned())]);
}

/// Without the other agent, and with no reset time and no words from the CLI, the usage limit
/// offers only what can help: "Try again", which asks the same question again.
#[test]
fn a_usage_limit_without_the_other_agent_tries_again() {
    let (mut harness, _host, _scratch) = opened("assistant-failures-limit-alone", false, None);
    let (_, agent) = asked(&mut harness);
    let limit =
        AgentError::UsageLimit { kind: AgentKind::Claude, resets_at: None, message: String::new() };
    agent.emit(AgentEvent::Failed(limit));
    agent.emit(AgentEvent::TurnDone(Usage::default()));
    wait_until(&mut harness, "the usage limit's state", |harness| has(harness, "usage limit"));
    assert!(!has(&harness, "Resets in"), "the CLI gave no time");
    assert!(!has_button(&harness, "Ask Codex instead"), "Codex is not installed");
    assert!(!has_button(&harness, "Copy details"), "nothing to copy");

    press_button(&mut harness, "Try again");
    let (_, mut agent) = wait_for_session(&mut harness);
    assert_eq!(wait_for_prompts(&mut harness, &mut agent), [Some(QUESTION.to_owned())]);
}

fn has_button(harness: &Harness<'_, ReviewApp>, label: &str) -> bool {
    harness.query_by_role_and_label(Role::Button, label).is_some()
}

/// A CLI that is too old names its version; "Update in a terminal" runs its update in the cache
/// folder, and after the update "Check again" asks the waiting question.
#[test]
fn a_cli_too_old_updates_in_a_terminal_and_then_answers() {
    let outdated = FakeCli::Outdated { found: "2.1.100".into(), needed: "2.1.248".into() };
    let (mut harness, _host, _scratch) =
        opened("assistant-failures-outdated", false, Some(outdated));
    ask(&mut harness, QUESTION);
    wait_until(&mut harness, "the outdated state", |harness| has(harness, "is too old"));

    press_button(&mut harness, "Update in a terminal");
    let (program, args) = review_agent::update_command(AgentKind::Claude).expect("claude update");
    let dir = account_dir(&harness.state().services.paths);
    let terminals = harness.state().services.agents.fake.take_terminals();
    assert_eq!(terminals, [FakeTerminal { dir, program, args }]);

    install_claude(&harness, true);
    press_button(&mut harness, "Check again");
    let (_, mut agent) = wait_for_session(&mut harness);
    assert_eq!(wait_for_prompts(&mut harness, &mut agent), [Some(QUESTION.to_owned())]);
    answer_text(&agent, "It renames greet.");
    wait_until(&mut harness, "the answer", |harness| has(harness, "It renames greet."));
}

/// A Stop whose turn end never comes: after the grace the turn shows as stopped, and the follow
/// up starts a session that resumes the first one. Returns the follow-up's session.
fn stopped_then_followed_up(harness: &mut Harness<'_, ReviewApp>) -> (SessionConfig, FakeAgent) {
    let (_, agent) = asked(harness);
    agent.emit(AgentEvent::Started { session_id: "s-1".into(), model: "claude-haiku".into() });
    agent.emit(AgentEvent::Text("It renames".into()));
    wait_until(harness, "the streaming answer", |harness| has(harness, "It renames"));
    press_button(harness, "Stop");
    // The agent never ends the turn, so its work stays in flight.
    pump_in_flight(harness, 10.5);
    wait_until(harness, "the stopped turn", |harness| {
        has(harness, "Stopped.") && harness.query_by_role_and_label(Role::Button, "Ask").is_some()
    });

    type_into(harness, "Follow up", FOLLOW_UP);
    harness.key_press(egui::Key::Enter);
    harness.step();
    let (config, mut agent) = wait_for_session(harness);
    assert_eq!(config.resume.as_deref(), Some("s-1"), "the follow-up resumes the conversation");
    assert_eq!(wait_for_prompts(harness, &mut agent), [Some(FOLLOW_UP.to_owned())]);
    (config, agent)
}

/// Stop always stops: the app ends a process whose turn end never comes, and the conversation
/// goes on.
#[test]
fn a_stop_that_hangs_ends_after_its_grace_and_the_conversation_goes_on() {
    let (mut harness, _host, _scratch) = opened("assistant-failures-stop", false, None);
    let (_, agent) = stopped_then_followed_up(&mut harness);
    answer_text(&agent, "With two new tests.");
    wait_until(&mut harness, "the follow-up's answer", |harness| {
        has(harness, "With two new tests.")
    });
}

/// The resumed session fails before it started: the question starts once more fresh, the line
/// says so and opens the lost conversation in a terminal in the checkout, and "Dismiss" hides it.
#[test]
fn a_lost_resume_starts_anew_and_offers_the_earlier_conversation() {
    let (mut harness, _host, _scratch) = opened("assistant-failures-lost-resume", false, None);
    let (resumed, agent) = stopped_then_followed_up(&mut harness);
    let exited = AgentError::Exited { code: Some(1), stderr_tail: "No conversation found".into() };
    agent.emit(AgentEvent::Failed(exited));
    agent.emit(AgentEvent::Closed);

    let (config, mut fresh) = wait_for_session(&mut harness);
    assert_eq!(config.resume, None, "the fresh start");
    assert_eq!(wait_for_prompts(&mut harness, &mut fresh), [Some(FOLLOW_UP.to_owned())]);
    fresh.emit(AgentEvent::Started { session_id: "s-2".into(), model: "claude-haiku".into() });
    fresh.emit(AgentEvent::Text("With two new tests.".into()));
    fresh.emit(AgentEvent::TurnDone(Usage::default()));
    let open = "Open the earlier conversation in a terminal";
    wait_until(&mut harness, "the answer and the line", |harness| {
        has(harness, "With two new tests.") && has(harness, open)
    });
    assert!(has(&harness, "could not continue the earlier conversation"));

    press_button(&mut harness, open);
    let (program, args) = review_agent::terminal_command(AgentKind::Claude, Some("s-1"));
    let terminals = harness.state().services.agents.fake.take_terminals();
    assert_eq!(terminals, [FakeTerminal { dir: resumed.workdir, program, args }]);
    press_button(&mut harness, "Dismiss");
    wait_until(&mut harness, "the line gone", |harness| !has(harness, open));
}

/// Signed out with the checkout prepared, "Sign in in a terminal" runs the sign-in in the cache
/// folder, outside every checkout.
#[test]
fn signing_in_opens_the_terminal_outside_the_checkouts() {
    let signed_out = FakeCli::Installed { models: models(), is_signed_in: false };
    let (mut harness, _host, _scratch) =
        opened("assistant-failures-sign-in", false, Some(signed_out));
    ask(&mut harness, QUESTION);
    wait_until(&mut harness, "the sign-in fix", |harness| has(harness, "not signed in"));
    let paths = harness.state().services.paths.clone();
    let checkouts = review_store::agent_checkouts_dir(&paths);
    assert!(checkouts.is_dir(), "the checkout was prepared");

    press_button(&mut harness, "Sign in in a terminal");
    let (program, args) = review_agent::sign_in_command(AgentKind::Claude);
    let terminals = harness.state().services.agents.fake.take_terminals();
    assert_eq!(terminals, [FakeTerminal { dir: account_dir(&paths), program, args }]);
    assert!(!terminals[0].dir.starts_with(&checkouts), "not inside a checkout");
}

mod checkout_changes;
mod checkout_config;
