//! The blocks about the checkout's configuration, with the fake CLIs: a session that read a file of
//! the pull request's checkout stops, and its question goes to the other agent; a session that did
//! not report what it loaded goes on in Read only. Each block offers an action whatever is
//! installed. No real CLI, no network.
//! `cargo test -p review-app assistant_failures`

use egui::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use review_agent::{AccessMode, AgentError, AgentEvent, AgentKind, FakeAgent};

use super::super::assistant_script::{
    RUNNING_QUESTION, ask, install_claude, install_codex, running_turn, wait_for_prompts,
    wait_for_session,
};
use super::super::github_mock::{GitHubHost, open_pull_request};
use super::super::walkthrough::{app, copied, has, press_button, wait_until};
use super::{ReviewApp, has_button};
use cv_testkit::{Clicks, ScratchDir};

/// What the checkout block says about Codex and the pull request's AGENTS.md.
const FROM_CHECKOUT: &str = concat!(
    "Codex read AGENTS.md from the pull request's checkout, so Code View stopped this session ",
    "before the first question."
);

/// What the block about the unreported files says about Claude Code.
const NOT_REPORTED: &str = concat!(
    "Claude Code did not report which instruction and configuration files it loaded, ",
    "so Code View cannot run it in Auto."
);

/// The pull request open with Codex installed and chosen, and Claude Code as well when
/// `with_claude`; the Codex session started for the question, its prompt arrived.
fn codex_asked(
    name: &str,
    with_claude: bool,
) -> (Harness<'static, ReviewApp>, GitHubHost, ScratchDir, FakeAgent) {
    let scratch = ScratchDir::new(name);
    let host = GitHubHost::with_pull_request(scratch.path());
    let mut harness = app(&scratch, &[host.connection("gh", "Acme")]);
    install_codex(&harness);
    if with_claude {
        install_claude(&harness, true);
    }
    harness.state_mut().services.settings.assistant.agent = AgentKind::Codex;
    open_pull_request(&mut harness);
    ask(&mut harness, RUNNING_QUESTION);
    let (config, mut codex) = wait_for_session(&mut harness);
    assert_eq!(config.cli.kind, AgentKind::Codex);
    assert_eq!(wait_for_prompts(&mut harness, &mut codex), [Some(RUNNING_QUESTION.to_owned())]);
    (harness, host, scratch, codex)
}

/// Codex read the pull request's AGENTS.md and stopped.
fn read_agents_file(codex: &FakeAgent) {
    let file = "AGENTS.md".to_owned();
    codex.emit(AgentEvent::Failed(AgentError::CheckoutConfig { kind: AgentKind::Codex, file }));
    codex.emit(AgentEvent::Closed);
}

/// A session that read a file of the checkout stops with its own block; "Ask Claude Code instead"
/// asks the same question there.
#[test]
fn a_session_that_read_the_checkouts_configuration_moves_the_question_to_the_other_agent() {
    let (mut harness, _host, _scratch, codex) = codex_asked("assistant-checkout-config", true);
    read_agents_file(&codex);
    wait_until(&mut harness, "the checkout block with the other agent", |harness| {
        has(harness, FROM_CHECKOUT) && has_button(harness, "Ask Claude Code instead")
    });
    assert!(has(&harness, "AGENTS.md"), "the block names the file");
    assert!(has_button(&harness, "Copy details"));

    press_button(&mut harness, "Ask Claude Code instead");
    let (config, mut claude) = wait_for_session(&mut harness);
    assert_eq!(config.cli.kind, AgentKind::Claude);
    assert_eq!(wait_for_prompts(&mut harness, &mut claude), [Some(RUNNING_QUESTION.to_owned())]);
}

/// With no other agent installed, the block still offers its details to copy: the sentence and
/// the file.
#[test]
fn without_the_other_agent_the_checkout_block_offers_its_details() {
    let (mut harness, _host, _scratch, codex) =
        codex_asked("assistant-checkout-config-alone", false);
    read_agents_file(&codex);
    wait_until(&mut harness, "the checkout block", |harness| {
        has(harness, FROM_CHECKOUT) && has_button(harness, "Copy details")
    });
    assert!(!has(&harness, "Ask Claude Code instead"), "Claude Code is not installed");
    harness.click_at(harness.get_by_role_and_label(Role::Button, "Copy details").rect());
    let details = format!(
        "{FROM_CHECKOUT}
AGENTS.md"
    );
    assert_eq!(copied(&mut harness), Some(details));
}

/// A session in Auto that did not report what it loaded blocks; "Switch to Read only" stores the
/// mode and asks the same question in a session that starts Read only.
#[test]
fn an_unreported_configuration_goes_on_in_read_only() {
    let (mut harness, agent, _scratch) = running_turn("assistant-config-not-reported");
    harness.state_mut().services.settings.assistant.access = AccessMode::Auto;
    let error = AgentError::ConfigNotReported { kind: AgentKind::Claude };
    agent.emit(AgentEvent::Failed(error));
    agent.emit(AgentEvent::Closed);
    wait_until(&mut harness, "the block about the unreported files", |harness| {
        has(harness, NOT_REPORTED)
    });
    assert!(has_button(&harness, "Copy details"));

    press_button(&mut harness, "Switch to Read only");
    let (config, mut claude) = wait_for_session(&mut harness);
    assert_eq!(harness.state().services.settings.assistant.access, AccessMode::ReadOnly);
    // Every session starts Read only until the setting reaches the session's configuration.
    assert_eq!(config.access, AccessMode::ReadOnly);
    assert_eq!(wait_for_prompts(&mut harness, &mut claude), [Some(RUNNING_QUESTION.to_owned())]);
}
