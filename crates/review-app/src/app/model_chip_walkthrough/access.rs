//! The access mode from the chip, end to end on the mocked GitHub host with a scripted agent: the
//! menu's last section switches the setting, the chip says Auto, the next question's session
//! starts in the mode, a switch while the agent answers ends nothing, and the next question
//! resumes the conversation in the new mode with the note that tells the agent. And the terminal
//! command that opens Claude Code with the user's settings only, with the hover that says so. Asserts state only; no real CLI,
//! no network. `cargo test -p review-app model_chip_walkthrough::access`

use egui::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use review_agent::{AccessMode, AgentEvent, AgentKind, Usage, terminal_command};

use super::super::assistant_script::{
    ask, follow_up, install_claude, open_chip_menu, running_turn, wait_for_prompts,
    wait_for_session,
};
use super::super::github_mock::{GitHubHost, open_pull_request};
use super::super::walkthrough::{app, wait_until};
use super::{ReviewApp, chip_label};
use cv_testkit::{Clicks, ScratchDir};

const HEADING: &str = "Access, from the next question";
const READ_ONLY_NOTE: &str =
    "Code View note, not from the pull request: this conversation now runs in Read only.";
/// How the note hands over to the Read only guide for Claude Code, and the guide's start.
const READ_ONLY_GUIDE: &str = "no longer applies; this is the access now:\n\nAccess: read only.\n\
                               Claude Code checks every tool call of this session itself";
const TERMINAL: &str = "Continue in terminal";
/// The terminal button's second hover line for Claude.
const CLAUDE_LOADS: &str = "Opens Claude Code in this checkout with your own settings. The pull \
                            request's own CLAUDE.md and .claude folder stay off.";

/// Picks the access `mode` in the open chip menu.
fn pick_access(harness: &mut Harness<'_, ReviewApp>, mode: &str) {
    let item = harness.get_by_label(mode);
    assert!(!item.accesskit_node().is_disabled(), "{mode} can be picked");
    harness.click_at(item.rect());
    harness.run_steps(4);
}

/// The chip's label, without the hint its icon form adds after ". " when the label does not fit.
fn label(harness: &Harness<'_, ReviewApp>) -> String {
    let shown = chip_label(harness);
    shown.split_once(". ").map_or_else(|| shown.clone(), |(label, _)| label.to_owned())
}

fn access(harness: &Harness<'_, ReviewApp>) -> AccessMode {
    harness.state().services.settings.assistant.access
}

#[test]
fn the_chip_switches_the_access_from_the_next_question() {
    let scratch = ScratchDir::new("model-chip-access");
    let host = GitHubHost::with_pull_request(scratch.path());
    let mut harness = app(&scratch, &[host.connection("gh", "Acme")]);
    install_claude(&harness, true);
    open_pull_request(&mut harness);
    wait_until(&mut harness, "the chip with its model", |harness| label(harness).contains("haiku"));
    assert!(!label(&harness).contains("Auto"), "Read only adds nothing to the label");

    open_chip_menu(&mut harness);
    assert!(harness.query_by_label(HEADING).is_some(), "the access section");
    pick_access(&mut harness, "Auto");
    assert_eq!(access(&harness), AccessMode::Auto);
    wait_until(&mut harness, "the chip says Auto", |harness| label(harness).ends_with(" · Auto"));

    ask(&mut harness, "What changed?");
    let (config, mut agent) = wait_for_session(&mut harness);
    assert_eq!(config.access, AccessMode::Auto);
    wait_for_prompts(&mut harness, &mut agent);
    agent.emit(AgentEvent::Started { session_id: "s-1".into(), model: "claude-haiku".into() });

    open_chip_menu(&mut harness);
    pick_access(&mut harness, "Read only");
    assert_eq!(access(&harness), AccessMode::ReadOnly);
    agent.emit(AgentEvent::Text("A rename.".to_owned()));
    agent.emit(AgentEvent::TurnDone(Usage::default()));
    wait_until(&mut harness, "the answer of the running session", |harness| {
        harness.query_by_label("A rename.").is_some()
    });
    assert!(agent.take_prompts().is_empty(), "no interrupt reached the running session");
    let fake = harness.state().services.agents.fake.clone();
    assert!(fake.take_session().is_none(), "no session started while it answered");
    assert!(!label(&harness).contains("Auto"), "{}", label(&harness));

    follow_up(&mut harness, "And why?");
    let (config, mut resumed) = wait_for_session(&mut harness);
    assert_eq!(config.access, AccessMode::ReadOnly);
    assert_eq!(config.resume.as_deref(), Some("s-1"));
    let prompts = wait_for_prompts(&mut harness, &mut resumed);
    let prompt = prompts.first().cloned().flatten().unwrap_or_default();
    assert!(prompt.starts_with(READ_ONLY_NOTE), "{prompt}");
    assert!(prompt.contains(READ_ONLY_GUIDE), "the whole guide of the new mode: {prompt}");
    assert!(!prompt.contains("Access: auto."), "{prompt}");
    assert!(prompt.ends_with("\n\nAnd why?"), "{prompt}");
}

#[test]
fn the_terminal_opens_claude_with_the_user_settings_only() {
    let (mut harness, _agent, _scratch) = running_turn("model-chip-terminal");
    let fake = harness.state().services.agents.fake.clone();
    let button = harness.get_by_role_and_label(Role::Button, TERMINAL).rect();
    harness.hover_at(button.center());
    wait_until(&mut harness, "the terminal's hover", |harness| {
        harness.query_by_label(CLAUDE_LOADS).is_some()
    });
    assert!(harness.query_by_label_contains("Opens Codex").is_none(), "Claude's line only");
    harness.click_at(button);
    harness.step();
    let terminals = fake.take_terminals();
    let [terminal] = terminals.as_slice() else {
        panic!("one terminal, not {terminals:?}");
    };
    let expected = terminal_command(AgentKind::Claude, None);
    assert_eq!((terminal.program.clone(), terminal.args.clone()), expected);
    assert!(terminal.args.iter().any(|arg| arg == "--setting-sources"), "{terminal:?}");
}
