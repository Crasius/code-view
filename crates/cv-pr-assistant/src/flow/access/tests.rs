//! The access mode as the user switches it: the setting, its save, and a question asked again in
//! Auto.

use review_agent::{AccessMode, AgentError, AgentEvent, AgentKind};
use review_store::{AppSettings, TurnEnd};

use super::{ask_again_in_auto, switch};
use crate::Block;
use crate::flow::drive;
use crate::test_scene::{agent, ask_agent, scene};

/// A switch stores the mode and saves the settings; switching to the mode already set saves
/// nothing.
#[test]
fn a_switch_stores_the_mode_and_saves_it_once() {
    let (_scratch, mut services, mut assistant) = scene("assistant-access-switch");
    let file = services.paths.settings_file();
    switch(&mut assistant, &mut services, AccessMode::Auto);
    assert_eq!(services.settings.assistant.access, AccessMode::Auto);
    let saved = AppSettings::load(&file).expect("the settings were saved");
    assert_eq!(saved.assistant.access, AccessMode::Auto);

    std::fs::remove_file(&file).expect("remove the saved settings");
    switch(&mut assistant, &mut services, AccessMode::Auto);
    assert!(!file.exists(), "the same mode again saves nothing");
}

/// Back in Read only, a question blocked because the CLI did not report its files goes on.
#[test]
fn read_only_lets_a_question_blocked_by_an_unreported_configuration_go_on() {
    let (_scratch, mut services, mut assistant) = scene("assistant-access-unblock");
    let prompt = ask_agent(&mut assistant, "Why?");
    let failed = AgentEvent::Failed(AgentError::ConfigNotReported { kind: AgentKind::Claude });
    drive::take_in_all(&mut assistant, agent(vec![failed]), &mut services);
    assert_eq!(assistant.block, Some(Block::ConfigNotReported { kind: AgentKind::Claude }));

    switch(&mut assistant, &mut services, AccessMode::ReadOnly);
    assert_eq!(assistant.block, None);
    assert_eq!(assistant.pending, Some(prompt), "the same prompt goes on");
}

/// Asked again in Auto, the last turn's question runs again with its prompt, and the mode is
/// Auto from now on.
#[test]
fn asking_again_in_auto_leaves_a_running_question_with_the_same_prompt() {
    let (_scratch, mut services, mut assistant) = scene("assistant-access-again");
    let prompt = ask_agent(&mut assistant, "Can you fix it?");
    let failed = AgentEvent::Failed(AgentError::Turn("refused".into()));
    drive::take_in_all(&mut assistant, agent(vec![failed]), &mut services);
    assert!(matches!(assistant.chat.turns[0].end, TurnEnd::Failed(_)));

    ask_again_in_auto(&mut assistant, &mut services, 0);
    assert_eq!(services.settings.assistant.access, AccessMode::Auto);
    assert_eq!(assistant.chat.turns[0].end, TurnEnd::Running);
    assert_eq!(assistant.pending, Some(prompt));
}
