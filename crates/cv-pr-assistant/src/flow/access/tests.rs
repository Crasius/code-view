//! The access mode as the user switches it: the setting, its save, a question asked again in
//! Auto, the session a switch ends at the next question, the brief and prompt a session starts
//! with, and the note that tells the agent.

use cv_services::Services;
use review_agent::{AccessMode, AgentError, AgentEvent, AgentKind, SessionConfig, Usage};
use review_core::PullRequestDetail;
use review_store::{AppSettings, Chat, DEFAULT_INSTRUCTIONS, InstructionsKind, TurnEnd};

use super::note::{self, AUTO, READ_ONLY};
use super::{ask_again_in_auto, restart_if_switched, switch};
use crate::brief::session::guide;
use crate::flow::drive;
use crate::test_scene::{
    agent, ask_agent, cli, exited, facts, received, scene, send_question, start_with, started,
    turn_done, written_detail,
};
use crate::{Assistant, Block, actions};

/// The first line of each mode's access guide.
const AUTO_LINE: &str = "Access: auto.\n";
const READ_ONLY_LINE: &str = "Access: read only.\n";

/// The session the drive would start now for the conversation's agent, about `detail`.
fn config(
    assistant: &mut Assistant,
    services: &Services,
    detail: &PullRequestDetail,
) -> SessionConfig {
    let workdir = services.paths.cache_dir().to_path_buf();
    let cli = cli(AgentKind::Claude);
    drive::session_config(assistant, &services.settings, cli, &[], &facts(detail), workdir)
}

/// `question` after the note for a Claude conversation now in `mode`, as the prompt goes out.
fn noted(mode: AccessMode, question: &str) -> String {
    let chat = Chat {
        agent: AgentKind::Claude,
        session_id: Some("s".into()),
        access_seen: Some(other(mode)),
        ..Chat::default()
    };
    let note = note::outgoing(&chat, mode).expect("the note");
    format!("{note}\n\n{question}")
}

/// The mode that is not `mode`.
fn other(mode: AccessMode) -> AccessMode {
    match mode {
        AccessMode::ReadOnly => AccessMode::Auto,
        AccessMode::Auto => AccessMode::ReadOnly,
    }
}

/// A fresh session starts in the setting's mode and keeps the prompt it started with, with the
/// mode the agent was told.
#[test]
fn a_fresh_session_starts_in_the_setting_and_keeps_its_prompt() {
    let (_scratch, mut services, mut assistant) = scene("assistant-access-fresh");
    switch(&mut assistant, &mut services, AccessMode::Auto);
    let detail = written_detail();
    let config = config(&mut assistant, &services, &detail);
    assert_eq!((config.access, config.resume.as_deref()), (AccessMode::Auto, None));
    assert_eq!(assistant.session_access, Some(AccessMode::Auto));
    assert_eq!(assistant.chat.access_seen, Some(AccessMode::Auto));
    let started = assistant.chat.started_with.as_ref().expect("the started prompt");
    assert_eq!(started.text, config.brief);
    assert_eq!(started.instructions, DEFAULT_INSTRUCTIONS);
    assert_eq!((started.access, started.kind), (AccessMode::Auto, InstructionsKind::Default));
    assert!(started.at_ms > 0, "the time it started");
    assert!(config.brief.contains(guide(AccessMode::Auto, AgentKind::Claude)), "{}", config.brief);
}

/// A switch while an answer runs ends nothing; the next question ends the session and resumes it
/// in the new mode, its prompt after the access note. A failed turn may never have reached the
/// conversation, so its retry carries the note again; after a done turn the next prompt has none.
#[test]
fn a_switch_restarts_at_the_next_question_and_tells_the_agent_until_a_turn_is_done() {
    let (_scratch, mut services, mut assistant) = scene("assistant-access-next");
    let detail = written_detail();
    let fresh = config(&mut assistant, &services, &detail);
    assert_eq!(fresh.access, AccessMode::ReadOnly, "the default");
    let (_, mut first) = start_with(&mut assistant, &mut services, fresh);
    send_question(&mut assistant, &services, "Why?", &facts(&detail));
    drive::take_in_all(&mut assistant, agent(vec![started("s-1")]), &mut services);

    switch(&mut assistant, &mut services, AccessMode::Auto);
    assert!(assistant.runner.has_session(), "the running answer goes on");
    assert_eq!(assistant.pending, None, "no prompt waits, so the drive restarts nothing");
    drive::take_in_all(&mut assistant, turn_done(), &mut services);
    assert_eq!(received(&mut first), ["Why?"], "no interrupt");

    let prompt = ask_agent(&mut assistant, "And now?");
    assert!(restart_if_switched(&mut assistant, services.settings.assistant.access));
    assert!(!assistant.runner.has_session(), "the Read only session ended");
    assert_eq!(assistant.session_access, None);
    let resumed = config(&mut assistant, &services, &detail);
    assert_eq!((resumed.access, resumed.resume.as_deref()), (AccessMode::Auto, Some("s-1")));
    let (_, mut second) = start_with(&mut assistant, &mut services, resumed);
    assert!(!restart_if_switched(&mut assistant, AccessMode::Auto), "the mode matches");
    drive::send(&mut assistant, &services.background, &prompt, Some(&facts(&detail)));
    let failed = AgentEvent::Failed(AgentError::Turn("cut off".into()));
    let events = vec![started("s-1"), failed, AgentEvent::TurnDone(Usage::default())];
    drive::take_in_all(&mut assistant, agent(events), &mut services);
    assert!(matches!(assistant.chat.turns[1].end, TurnEnd::Failed(_)));
    assert_eq!(assistant.chat.access_seen, Some(AccessMode::ReadOnly), "not told yet");

    actions::retry(&mut assistant);
    let prompt = assistant.pending.take().expect("the retried prompt");
    drive::send(&mut assistant, &services.background, &prompt, Some(&facts(&detail)));
    drive::take_in_all(&mut assistant, turn_done(), &mut services);
    assert_eq!(assistant.chat.access_seen, Some(AccessMode::Auto));
    send_question(&mut assistant, &services, "Third?", &facts(&detail));
    let auto = noted(AccessMode::Auto, "And now?");
    assert_eq!(received(&mut second), [auto.clone(), auto, "Third?".to_owned()]);
    assert_eq!(assistant.chat.turns[1].prompt, "And now?", "the stored turn has no note");
}

/// A resumed session is told the instructions the conversation started with, even after the
/// setting's changed, and the access of the mode it runs in now. A lost resume starts fresh and
/// keeps the prompt of that start.
#[test]
fn a_resume_keeps_the_first_instructions_with_the_mode_it_runs_in() {
    let (_scratch, mut services, mut assistant) = scene("assistant-access-resume-brief");
    services.settings.assistant.set_instructions("First instructions.");
    let detail = written_detail();
    let fresh = config(&mut assistant, &services, &detail);
    assert!(fresh.brief.starts_with("First instructions.\n\n"), "{}", fresh.brief);
    assert!(fresh.brief.contains(READ_ONLY_LINE), "{}", fresh.brief);
    let (_, _first) = start_with(&mut assistant, &mut services, fresh);
    send_question(&mut assistant, &services, "Why?", &facts(&detail));
    drive::take_in_all(&mut assistant, agent(vec![started("s-1")]), &mut services);
    drive::take_in_all(&mut assistant, turn_done(), &mut services);

    services.settings.assistant.set_instructions("Later instructions.");
    switch(&mut assistant, &mut services, AccessMode::Auto);
    let _prompt = ask_agent(&mut assistant, "Can you fix it?");
    assert!(restart_if_switched(&mut assistant, AccessMode::Auto));
    let resumed = config(&mut assistant, &services, &detail);
    assert_eq!(resumed.resume.as_deref(), Some("s-1"));
    assert!(resumed.brief.starts_with("First instructions.\n\n"), "{}", resumed.brief);
    assert!(!resumed.brief.contains("Later instructions."), "{}", resumed.brief);
    assert!(resumed.brief.contains(AUTO_LINE), "{}", resumed.brief);
    assert!(!resumed.brief.contains(READ_ONLY_LINE), "{}", resumed.brief);
    let kept = assistant.chat.started_with.clone().expect("the started prompt");
    assert_eq!(
        (kept.instructions.as_str(), kept.access),
        ("First instructions.", AccessMode::ReadOnly)
    );

    let (_, _second) = start_with(&mut assistant, &mut services, resumed);
    let lost = agent(vec![AgentEvent::Failed(exited())]);
    drive::take_in_all(&mut assistant, lost, &mut services);
    let retry = config(&mut assistant, &services, &detail);
    assert_eq!(retry.resume, None, "the fresh retry");
    let replaced = assistant.chat.started_with.clone().expect("the new started prompt");
    assert_eq!(replaced.instructions, "Later instructions.");
    assert_eq!((replaced.access, replaced.kind), (AccessMode::Auto, InstructionsKind::Edited));
    assert_eq!(replaced.text, retry.brief);
}

/// Back in Read only, the next prompt tells the agent so.
#[test]
fn switching_back_to_read_only_sends_the_read_only_note() {
    let (_scratch, mut services, mut assistant) = scene("assistant-access-back");
    switch(&mut assistant, &mut services, AccessMode::Auto);
    let detail = written_detail();
    let fresh = config(&mut assistant, &services, &detail);
    let (_, _first) = start_with(&mut assistant, &mut services, fresh);
    send_question(&mut assistant, &services, "Fix it.", &facts(&detail));
    drive::take_in_all(&mut assistant, agent(vec![started("s-1")]), &mut services);
    drive::take_in_all(&mut assistant, turn_done(), &mut services);

    switch(&mut assistant, &mut services, AccessMode::ReadOnly);
    let prompt = ask_agent(&mut assistant, "Is it right?");
    assert!(restart_if_switched(&mut assistant, AccessMode::ReadOnly));
    let resumed = config(&mut assistant, &services, &detail);
    assert_eq!(resumed.access, AccessMode::ReadOnly);
    let (_, mut second) = start_with(&mut assistant, &mut services, resumed);
    drive::send(&mut assistant, &services.background, &prompt, Some(&facts(&detail)));
    assert_eq!(received(&mut second), [noted(AccessMode::ReadOnly, "Is it right?")]);
}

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

/// The note tells a conversation whose access changed the whole guide of the new mode, for the
/// conversation's own agent, after the sentence walkthroughs match on and the one that sets the
/// session section's access aside; a conversation already told the mode, or without a session,
/// gets none.
#[test]
fn the_switch_note_carries_the_new_mode_s_guide_for_the_conversation_s_agent() {
    for agent in AgentKind::ALL {
        for mode in AccessMode::ALL {
            let chat = Chat {
                agent,
                session_id: Some("s-1".into()),
                access_seen: Some(other(mode)),
                ..Chat::default()
            };
            let note = note::outgoing(&chat, mode).expect("a note after a switch");
            let first = if mode == AccessMode::Auto { AUTO } else { READ_ONLY };
            assert!(note.starts_with(first), "{note}");
            assert!(note.contains("no longer applies"), "{note}");
            assert!(note.ends_with(&format!("\n\n{}", guide(mode, agent))), "{note}");
            for theirs in AgentKind::ALL.into_iter().filter(|theirs| *theirs != agent) {
                assert!(!note.contains(guide(mode, theirs)), "{theirs:?}'s guide in {note}");
            }
            assert!(!note.contains(guide(other(mode), agent)), "the old mode's guide in {note}");

            let told = Chat { access_seen: Some(mode), ..chat.clone() };
            assert_eq!(note::outgoing(&told, mode), None, "already told");
            let fresh = Chat { session_id: None, ..chat };
            assert_eq!(note::outgoing(&fresh, mode), None, "no conversation to go on");
        }
    }
}
