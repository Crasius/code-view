//! The conversation's state as the agent's events and the user's actions move it, without a page:
//! the events go in as the runner hands them out, the actions through their functions.

use cv_services::agents::{FakeTerminal, account_dir};
use cv_testkit::poll_until;
use review_agent::{AgentError, AgentEvent, AgentKind, ModelChoice, ModelInfo, ModelPick, Usage};
use review_core::ReviewVote;
use review_store::{ChatQuote, Stall, TurnEnd, TurnKind};

use super::brief;
use super::checkout::{self, Checkout};
use super::flow::grace::STOP_GRACE_SECONDS;
use super::flow::presets::{PRESETS, Preset};
use super::flow::{drive, queue, state_note};
use super::runner::RunnerEvent;
use super::test_scene::{
    NUMBER, REPOSITORY, agent, ask_agent, cli, exited, facts, limit, received, scene,
    send_question, start_session, start_with, started, turn_done, written_detail,
};
use super::{Block, actions, links, transcript};

/// A sign-in failure keeps the question for after the sign-in; the end of the failed turn that
/// comes with it belongs to the ended session and must not finish the kept question.
#[test]
fn a_question_kept_for_the_sign_in_outlives_the_end_of_its_failed_turn() {
    let (_scratch, mut services, mut assistant) = scene("assistant-sign-in-kept");
    let prompt = ask_agent(&mut assistant, "Why?");
    let failed = AgentEvent::Failed(AgentError::NotSignedIn(AgentKind::Claude));
    let events = agent(vec![failed, AgentEvent::TurnDone(Usage::default())]);
    drive::take_in_all(&mut assistant, events, &mut services);

    assert_eq!(assistant.block, Some(Block::NotSignedIn(AgentKind::Claude)));
    assert_eq!(assistant.chat.turns[0].end, TurnEnd::Running, "it waits for the sign-in");
    assert_eq!(assistant.pending, Some(prompt), "asked again once signed in");
}

/// The links checked for an answer belong to that answer: Retry starts a new one, which shows as
/// it streams, never as the old one with its links.
#[test]
fn a_retried_answer_never_shows_the_links_of_the_answer_before() {
    let (_scratch, mut services, mut assistant) = scene("assistant-retry-links");
    let dir = checkout::dir(&services.paths, REPOSITORY, NUMBER);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/lib.rs"), "fn greet() {}\n").unwrap();
    ask_agent(&mut assistant, "Where?");
    let events = agent(vec![
        AgentEvent::Text("See src/lib.rs:1 for".into()),
        AgentEvent::Failed(AgentError::Turn("cut off".into())),
        AgentEvent::TurnDone(Usage::default()),
    ]);
    drive::take_in_all(&mut assistant, events, &mut services);
    poll_until("the failed answer's citation's link", || {
        links::check_links(&mut assistant, &services);
        assistant.links.get(0, &assistant.chat.turns[0].answer).is_some()
    });

    actions::retry(&mut assistant);
    drive::take_in_all(
        &mut assistant,
        agent(vec![AgentEvent::Text("Nothing".into())]),
        &mut services,
    );
    let turn = &assistant.chat.turns[0];
    assert_eq!(turn.answer, "Nothing");
    assert_eq!(assistant.links.get(0, &turn.answer), None, "the old answer stays gone");
}

/// "Update the agent" moves the checkout for the conversation that asked; another conversation
/// shown meanwhile, or this one shown again, keeps its own head, so its agent is never left
/// believing the checkout is at commits it was not told about.
#[test]
fn moving_to_new_commits_is_dropped_with_the_conversation_that_asked_for_it() {
    let (_scratch, mut services, mut assistant) = scene("assistant-move-dropped");
    let (old, new) = ("a".repeat(40), "b".repeat(40));
    let first = assistant.chat.agent;
    let second = AgentKind::ALL.into_iter().find(|kind| *kind != first).unwrap();
    let dir = checkout::dir(&services.paths, REPOSITORY, NUMBER);
    assistant.chat.head = Some(old.clone());
    // What "Update the agent" leaves while the checkout moves.
    let note = super::brief::update_note(&old, &new);
    transcript::begin(&mut assistant.chat, TurnKind::Update, "Moved", None, note.clone());
    assistant.move_to = Some(new.clone());
    assistant.pending = Some(note);

    assistant.save(&mut services);
    assistant.show_conversation(second, &services);
    let moved = Checkout { dir: dir.clone(), head: new.clone() };
    drive::take_in(&mut assistant, RunnerEvent::CheckoutReady(moved), &mut services);
    assert_eq!(assistant.chat.head.as_deref(), Some(new.as_str()), "a new conversation starts");
    assistant.save(&mut services);
    assistant.show_conversation(first, &services);
    // A checkout landing now (the next question's) does not move this conversation on.
    drive::take_in(
        &mut assistant,
        RunnerEvent::CheckoutReady(Checkout { dir, head: new }),
        &mut services,
    );

    assert_eq!(assistant.chat.head, Some(old));
}

/// After the agent's process ended, Retry on the failed answer asks again at once: it restarts
/// the agent as Restart does instead of waiting behind the block.
#[test]
fn retry_after_the_agent_stopped_asks_again() {
    let (_scratch, mut services, mut assistant) = scene("assistant-retry-stopped");
    let prompt = ask_agent(&mut assistant, "Why?");
    let exited = AgentError::Exited { code: Some(1), stderr_tail: "crashed".into() };
    let events = agent(vec![AgentEvent::Failed(exited), AgentEvent::Closed]);
    drive::take_in_all(&mut assistant, events, &mut services);
    assert!(matches!(assistant.block, Some(Block::Stopped(_))));
    assert!(matches!(assistant.chat.turns[0].end, TurnEnd::Failed(_)));

    actions::retry(&mut assistant);

    assert_eq!(assistant.block, None);
    assert_eq!(assistant.pending, Some(prompt));
    assert_eq!(assistant.chat.turns[0].end, TurnEnd::Running);
}

/// Stopping "Update the agent" before the checkout moved drops the move with the note: the
/// checkout landing afterwards leaves the conversation at the head its agent knows.
#[test]
fn a_stopped_move_to_new_commits_keeps_the_head_the_agent_knows() {
    let (_scratch, mut services, mut assistant) = scene("assistant-move-stopped");
    let (old, new) = ("a".repeat(40), "b".repeat(40));
    let dir = checkout::dir(&services.paths, REPOSITORY, NUMBER);
    assistant.chat.head = Some(old.clone());
    let note = super::brief::update_note(&old, &new);
    transcript::begin(&mut assistant.chat, TurnKind::Update, "Moved", None, note.clone());
    assistant.move_to = Some(new.clone());
    assistant.pending = Some(note);

    actions::stop(&mut assistant, 0.0);
    drive::take_in(
        &mut assistant,
        RunnerEvent::CheckoutReady(Checkout { dir, head: new }),
        &mut services,
    );

    assert_eq!(assistant.chat.turns[0].end, TurnEnd::Stopped);
    assert_eq!(assistant.chat.head, Some(old));
}

/// A usage limit blocks with its fix and keeps the question; "Try again" clears the block and the
/// same prompt goes on.
#[test]
fn a_usage_limit_blocks_and_keeps_the_question_for_try_again() {
    let (_scratch, mut services, mut assistant) = scene("assistant-usage-limit");
    let prompt = ask_agent(&mut assistant, "Why?");
    let events = agent(vec![AgentEvent::Failed(limit()), AgentEvent::TurnDone(Usage::default())]);
    drive::take_in_all(&mut assistant, events, &mut services);

    let Some(Block::Limit { resets_at, .. }) = &assistant.block else {
        panic!("a usage limit blocks: {:?}", assistant.block);
    };
    assert_eq!(*resets_at, Some(4_000_000_000));
    assert_eq!(assistant.chat.turns[0].end, TurnEnd::Running, "it waits");
    assistant.block = None;
    assert_eq!(assistant.pending, Some(prompt), "Try again asks the same prompt");
}

/// "Ask Codex instead" ends the question failed in the first conversation and asks it in the
/// other agent's, with the same prompt and lines.
#[test]
fn asking_the_other_agent_moves_the_question_with_its_prompt_and_quote() {
    let (_scratch, mut services, mut assistant) = scene("assistant-ask-other");
    let first = assistant.chat.agent;
    let other = AgentKind::ALL.into_iter().find(|kind| *kind != first).unwrap();
    let quote = ChatQuote {
        path: "src/lib.rs".into(),
        start: 1,
        end: 1,
        is_old_side: false,
        text: "fn greet() {}".into(),
    };
    assistant.quote = Some(quote.clone());
    let prompt = ask_agent(&mut assistant, "Why?");
    drive::take_in_all(&mut assistant, agent(vec![AgentEvent::Failed(limit())]), &mut services);

    actions::ask_other_agent(&mut assistant, other, &mut services);

    assert_eq!(assistant.chat.agent, other);
    assert_eq!(assistant.block, None);
    let turn = assistant.chat.turns.last().expect("the question, asked again");
    assert_eq!((turn.question.as_str(), &turn.end), ("Why?", &TurnEnd::Running));
    assert_eq!((turn.prompt.as_str(), turn.quote.as_ref()), (prompt.as_str(), Some(&quote)));
    assert_eq!(assistant.pending, Some(prompt));
    let left = &assistant.chats.chat(first).expect("the first conversation").turns[0];
    assert_eq!(left.end, TurnEnd::Failed("You've hit your limit".into()));
}

/// A model the account cannot use, and a conversation too long for the model, each go on with
/// the waiting question once their fix ran.
#[test]
fn the_cli_default_model_and_a_new_conversation_go_on_with_the_question() {
    let (_scratch, mut services, mut assistant) = scene("assistant-model-and-full");
    let prompt = ask_agent(&mut assistant, "Why?");
    let model = AgentError::ModelUnavailable { kind: AgentKind::Claude, message: "No".into() };
    drive::take_in_all(&mut assistant, agent(vec![AgentEvent::Failed(model)]), &mut services);
    assert!(matches!(assistant.block, Some(Block::Model { .. })));

    actions::use_cli_default_model(&mut assistant, &[]);
    assert_eq!(assistant.chat.model, ModelChoice::CliDefault);
    assert_eq!((assistant.block.as_ref(), assistant.pending.as_ref()), (None, Some(&prompt)));

    assistant.pending = None;
    drive::take_in_all(
        &mut assistant,
        agent(vec![AgentEvent::Text("Because.".into())]),
        &mut services,
    );
    drive::take_in_all(
        &mut assistant,
        agent(vec![AgentEvent::TurnDone(Usage::default())]),
        &mut services,
    );
    let second = ask_agent(&mut assistant, "And then?");
    let full = AgentError::ContextFull { kind: AgentKind::Claude, message: "Too long".into() };
    drive::take_in_all(&mut assistant, agent(vec![AgentEvent::Failed(full)]), &mut services);
    assert_eq!(assistant.block, Some(Block::Full { kind: AgentKind::Claude }));

    actions::ask_in_new_conversation(&mut assistant);
    let questions: Vec<&str> =
        assistant.chat.turns.iter().map(|turn| turn.question.as_str()).collect();
    assert_eq!(questions, ["And then?"], "a new conversation asks it");
    assert_eq!((assistant.block.as_ref(), assistant.pending.as_ref()), (None, Some(&second)));
}

/// An overloaded service is no block: the question fails, with Retry.
#[test]
fn an_overloaded_service_fails_the_turn_without_a_block() {
    let (_scratch, mut services, mut assistant) = scene("assistant-overloaded");
    let prompt = ask_agent(&mut assistant, "Why?");
    let (_, _agent) = start_session(&mut assistant, &mut services);
    assistant.runner.ask(&services.background, &prompt);
    let overloaded = AgentError::Overloaded { kind: AgentKind::Claude, message: "Busy".into() };
    let events =
        agent(vec![AgentEvent::Failed(overloaded), AgentEvent::TurnDone(Usage::default())]);
    drive::take_in_all(&mut assistant, events, &mut services);

    assert_eq!(assistant.block, None);
    assert_eq!(assistant.chat.turns[0].end, TurnEnd::Failed("Busy".into()));
    assert_eq!(assistant.pending, None);
}

/// A Stop whose turn end never comes ends the process once the grace is over: the turn ends
/// stopped and the session id stays for the next question.
#[test]
fn a_stop_that_hangs_ends_the_process_after_the_grace() {
    let (_scratch, mut services, mut assistant) = scene("assistant-stop-hangs");
    let prompt = ask_agent(&mut assistant, "Why?");
    let (_, _agent) = start_session(&mut assistant, &mut services);
    assistant.runner.ask(&services.background, &prompt);
    drive::take_in_all(&mut assistant, agent(vec![started("s-1")]), &mut services);
    actions::stop(&mut assistant, 100.0);

    assistant.settle_stop(100.0 + STOP_GRACE_SECONDS - 0.5, &mut services);
    assert!(assistant.runner.has_session(), "the grace runs");
    assert_eq!(assistant.chat.turns[0].end, TurnEnd::Running);

    assistant.settle_stop(100.0 + STOP_GRACE_SECONDS + 0.5, &mut services);
    assert!(assistant.runner.is_idle(), "the process ended");
    assert_eq!(assistant.chat.turns[0].end, TurnEnd::Stopped);
    assert!(!assistant.is_stopping);
    assert_eq!(assistant.chat.session_id.as_deref(), Some("s-1"), "the next question resumes");
}

/// Stop pressed again (Esc while it hangs) keeps the first Stop's grace: pressing it every few
/// seconds never puts the end of the process off.
#[test]
fn a_second_stop_keeps_the_grace_of_the_first() {
    let (_scratch, mut services, mut assistant) = scene("assistant-stop-again");
    let prompt = ask_agent(&mut assistant, "Why?");
    let (_, _agent) = start_session(&mut assistant, &mut services);
    assistant.runner.ask(&services.background, &prompt);
    actions::stop(&mut assistant, 100.0);
    actions::stop(&mut assistant, 108.0);

    assistant.settle_stop(100.0 + STOP_GRACE_SECONDS + 0.5, &mut services);
    assert!(assistant.runner.is_idle(), "ended 10 s after the first Stop");
    assert_eq!(assistant.chat.turns[0].end, TurnEnd::Stopped);
}

/// A turn end that arrives in time ends the Stop; the grace does not end the session later.
#[test]
fn a_stop_answered_in_time_clears_the_grace() {
    let (_scratch, mut services, mut assistant) = scene("assistant-stop-in-time");
    let prompt = ask_agent(&mut assistant, "Why?");
    let (_, _agent) = start_session(&mut assistant, &mut services);
    assistant.runner.ask(&services.background, &prompt);
    actions::stop(&mut assistant, 100.0);
    drive::take_in_all(
        &mut assistant,
        agent(vec![AgentEvent::TurnDone(Usage::default())]),
        &mut services,
    );

    assistant.settle_stop(100.0 + 2.0 * STOP_GRACE_SECONDS, &mut services);
    assert_eq!(assistant.chat.turns[0].end, TurnEnd::Stopped);
    assert!(assistant.runner.has_session(), "the session goes on for the next question");
}

/// A resumed session that fails before its `Started` lost its conversation: the question starts
/// once more without the id, and the stored id changes only once the fresh session started.
#[test]
fn a_lost_resume_starts_the_question_once_more_fresh() {
    let (_scratch, mut services, mut assistant) = scene("assistant-lost-resume");
    assistant.chat.session_id = Some("s-1".into());
    let prompt = ask_agent(&mut assistant, "Why?");
    let (config, _agent) = start_session(&mut assistant, &mut services);
    assert_eq!(config.resume.as_deref(), Some("s-1"));
    let events = agent(vec![AgentEvent::Failed(exited()), AgentEvent::Closed]);
    drive::take_in_all(&mut assistant, events, &mut services);

    assert_eq!(assistant.chat.turns[0].end, TurnEnd::Running, "asked again");
    assert_eq!(assistant.pending.as_ref(), Some(&prompt));
    assert_eq!(assistant.block, None);
    assistant.pending = None;
    let (config, _fresh) = start_session(&mut assistant, &mut services);
    assert_eq!(config.resume, None, "the fresh start");
    assert_eq!(assistant.chat.session_id.as_deref(), Some("s-1"), "until the fresh one started");
    assert_eq!(assistant.resume.earlier(), None);

    drive::take_in_all(&mut assistant, agent(vec![started("s-2")]), &mut services);
    assert_eq!(assistant.chat.session_id.as_deref(), Some("s-2"));
    assert_eq!(assistant.resume.earlier(), Some("s-1"), "the line names the lost one");
}

/// A fresh retry that fails too fails the question as usual and keeps the stored id; a failed
/// spawn or a timeout of a resumed start is no lost conversation.
#[test]
fn a_failed_fresh_retry_and_a_spawn_or_timeout_fail_the_question() {
    let (_scratch, mut services, mut assistant) = scene("assistant-lost-resume-fails");
    assistant.chat.session_id = Some("s-1".into());
    ask_agent(&mut assistant, "Why?");
    start_session(&mut assistant, &mut services);
    drive::take_in_all(&mut assistant, agent(vec![AgentEvent::Failed(exited())]), &mut services);
    assistant.pending = None;
    start_session(&mut assistant, &mut services);
    drive::take_in_all(&mut assistant, agent(vec![AgentEvent::Failed(exited())]), &mut services);

    assert!(matches!(assistant.chat.turns[0].end, TurnEnd::Failed(_)));
    assert_eq!(assistant.pending, None);
    assert_eq!(assistant.chat.session_id.as_deref(), Some("s-1"), "kept for the next try");
    assert_eq!(assistant.resume.earlier(), None);

    for error in [AgentError::Spawn("denied".into()), AgentError::Timeout("the start")] {
        ask_agent(&mut assistant, "Again?");
        let (config, _agent) = start_session(&mut assistant, &mut services);
        assert_eq!(config.resume.as_deref(), Some("s-1"));
        drive::take_in(&mut assistant, RunnerEvent::SessionFailed(error.clone()), &mut services);
        let turn = assistant.chat.turns.last().unwrap();
        assert_eq!(turn.end, TurnEnd::Failed(error.to_string()), "{error:?} is not retried");
        assert_eq!(assistant.pending, None);
    }
}

/// A fresh retry whose session only closes (no failure event) fails the question like any other
/// failure of it: the next question resumes the stored id again.
#[test]
fn a_fresh_retry_that_only_closes_keeps_the_stored_id_for_the_next_try() {
    let (_scratch, mut services, mut assistant) = scene("assistant-lost-resume-closes");
    assistant.chat.session_id = Some("s-1".into());
    ask_agent(&mut assistant, "Why?");
    start_session(&mut assistant, &mut services);
    let events = agent(vec![AgentEvent::Failed(exited()), AgentEvent::Closed]);
    drive::take_in_all(&mut assistant, events, &mut services);
    assistant.pending = None;
    let (config, _fresh) = start_session(&mut assistant, &mut services);
    assert_eq!(config.resume, None, "the fresh start");
    drive::take_in_all(&mut assistant, agent(vec![AgentEvent::Closed]), &mut services);
    assert!(matches!(assistant.chat.turns[0].end, TurnEnd::Failed(_)));

    ask_agent(&mut assistant, "Again?");
    let (config, _agent) = start_session(&mut assistant, &mut services);
    assert_eq!(config.resume.as_deref(), Some("s-1"), "the next try resumes it again");
}

/// A failed or blocked turn keeps no stall: no event of the ended session comes to end it.
#[test]
fn a_failed_blocked_or_retried_turn_keeps_no_stall() {
    let (_scratch, mut services, mut assistant) = scene("assistant-stall-ends");
    let silent = || agent(vec![AgentEvent::Silent { seconds: 45 }]);
    ask_agent(&mut assistant, "Why?");
    drive::take_in_all(&mut assistant, silent(), &mut services);
    assert!(assistant.chat.turns[0].stall.is_some());
    let failed = RunnerEvent::SessionFailed(AgentError::Turn("cut off".into()));
    drive::take_in(&mut assistant, failed, &mut services);
    assert!(matches!(assistant.chat.turns[0].end, TurnEnd::Failed(_)));
    assert_eq!(assistant.chat.turns[0].stall, None, "a failed turn");

    assistant.chat.turns[0].stall = Some(Stall::Silent { seconds: 45 });
    actions::retry(&mut assistant);
    assert_eq!(assistant.chat.turns[0].stall, None, "a turn asked again");

    drive::take_in_all(&mut assistant, silent(), &mut services);
    let signed_out = RunnerEvent::SessionFailed(AgentError::NotSignedIn(AgentKind::Claude));
    drive::take_in(&mut assistant, signed_out, &mut services);
    assert_eq!(assistant.block, Some(Block::NotSignedIn(AgentKind::Claude)));
    assert_eq!(assistant.chat.turns[0].stall, None, "a blocked turn");
}

/// Sign-in runs the CLI's own account command: its terminal opens in the cache folder, never in
/// the pull request's checkout, whose settings files the author writes.
#[test]
fn signing_in_opens_the_terminal_in_the_cache_folder_not_the_checkout() {
    let (_scratch, mut services, assistant) = scene("assistant-sign-in-folder");
    let dir = checkout::dir(&services.paths, REPOSITORY, NUMBER);
    std::fs::create_dir_all(&dir).unwrap();

    actions::sign_in(&assistant, &mut services);

    let (program, args) = review_agent::sign_in_command(assistant.chat.agent);
    let terminals = services.agents.fake.take_terminals();
    let expected = FakeTerminal { dir: account_dir(&services.paths), program, args };
    assert_eq!(terminals, [expected]);
    assert!(!terminals[0].dir.starts_with(&dir), "not in the checkout");
}

fn quote() -> ChatQuote {
    ChatQuote {
        path: "src/lib.rs".into(),
        start: 1,
        end: 2,
        is_old_side: false,
        text: "fn greet() {}\n".into(),
    }
}

/// A follow-up written while the answer runs takes the attached lines and empties the composer;
/// a second one is refused and stays in the composer.
#[test]
fn one_follow_up_queues_while_the_answer_runs() {
    let (_scratch, _services, mut assistant) = scene("assistant-queue");
    assert!(!queue::queue(&mut assistant, "Not yet"), "nothing runs: it is asked, not queued");
    ask_agent(&mut assistant, "Why?");
    assistant.quote = Some(quote());
    assistant.composer = "And the tests?".into();

    assert!(queue::queue(&mut assistant, "And the tests?"));
    let queued = assistant.queued.clone().expect("queued").question;
    assert_eq!(queued.text, "And the tests?");
    assert_eq!(queued.prompt, actions::quoted_prompt(&quote(), "And the tests?"));
    assert_eq!((queued.quote, assistant.quote.as_ref()), (Some(quote()), None));
    assert_eq!(assistant.composer, "", "the composer empties");
    assert!(queue::waits_for_answer(&assistant));

    assistant.composer = "And the docs?".into();
    assert!(!queue::queue(&mut assistant, "And the docs?"), "one slot");
    assert_eq!(assistant.composer, "And the docs?", "the composer keeps its text");
    let kept = assistant.queued.as_ref().map(|queued| queued.question.text.as_str());
    assert_eq!(kept, Some("And the tests?"));
}

/// The answer's end sends the follow-up as the next turn at once.
#[test]
fn a_done_answer_sends_the_queued_follow_up() {
    let (_scratch, mut services, mut assistant) = scene("assistant-queue-done");
    ask_agent(&mut assistant, "Why?");
    assert!(queue::queue(&mut assistant, "And then?"));
    let done = vec![AgentEvent::Text("Because.".into()), AgentEvent::TurnDone(Usage::default())];
    drive::take_in_all(&mut assistant, agent(done), &mut services);

    assert_eq!(assistant.queued, None);
    assert_eq!(assistant.chat.turns[0].end, TurnEnd::Done);
    let turn = assistant.chat.turns.last().expect("the follow-up's turn");
    assert_eq!((turn.question.as_str(), &turn.end), ("And then?", &TurnEnd::Running));
    assert_eq!(turn.stall, None);
    assert_eq!(assistant.pending.as_deref(), Some("And then?"));
}

/// After a stopped or a failed answer the follow-up stays for "Send now", which asks it.
#[test]
fn a_stopped_or_failed_answer_keeps_the_follow_up_for_send_now() {
    let (_scratch, mut services, mut assistant) = scene("assistant-queue-kept");
    ask_agent(&mut assistant, "Why?");
    assert!(queue::queue(&mut assistant, "And then?"));
    actions::stop(&mut assistant, 0.0);
    assert_eq!(assistant.chat.turns[0].end, TurnEnd::Stopped);
    assert!(assistant.queued.is_some() && !queue::waits_for_answer(&assistant), "kept");
    drive::take_in_all(
        &mut assistant,
        agent(vec![AgentEvent::TurnDone(Usage::default())]),
        &mut services,
    );
    assert!(assistant.queued.is_some(), "a late end of the stopped answer sends nothing");

    queue::send_now(&mut assistant);
    assert_eq!(assistant.queued, None);
    assert_eq!(assistant.pending.as_deref(), Some("And then?"));
    assert!(queue::queue(&mut assistant, "Once more?"));
    let failed = RunnerEvent::SessionFailed(AgentError::Turn("cut off".into()));
    drive::take_in(&mut assistant, failed, &mut services);
    assert!(matches!(assistant.chat.turns[1].end, TurnEnd::Failed(_)));
    assert!(assistant.queued.is_some() && !queue::waits_for_answer(&assistant), "kept");
}

/// A kept follow-up goes out only with "Send now": neither the end of another question asked
/// meanwhile nor the end of a retried answer sends it.
#[test]
fn a_kept_follow_up_never_goes_out_after_a_later_answer() {
    let (_scratch, mut services, mut assistant) = scene("assistant-queue-kept-later");
    ask_agent(&mut assistant, "Why?");
    assert!(queue::queue(&mut assistant, "And then?"));
    actions::stop(&mut assistant, 0.0);
    ask_agent(&mut assistant, "Something else?");
    assert!(!queue::waits_for_answer(&assistant), "kept for Send now while the other runs");
    drive::take_in_all(&mut assistant, turn_done(), &mut services);
    assert_eq!((assistant.chat.turns.len(), &assistant.pending), (2, &None), "nothing went out");
    assert!(assistant.queued.is_some());

    queue::send_now(&mut assistant);
    assistant.pending = None;
    assert!(queue::queue(&mut assistant, "Once more?"));
    let failed = RunnerEvent::SessionFailed(AgentError::Turn("cut off".into()));
    drive::take_in(&mut assistant, failed, &mut services);
    actions::retry(&mut assistant);
    assistant.pending = None;
    drive::take_in_all(&mut assistant, turn_done(), &mut services);
    assert_eq!(assistant.chat.turns[2].end, TurnEnd::Done, "the retried answer");
    assert_eq!((assistant.chat.turns.len(), &assistant.pending), (3, &None), "nothing went out");
    assert!(assistant.queued.is_some());
}

/// "Edit" puts question and lines back into the empty composer; "Remove" drops the follow-up.
#[test]
fn edit_and_remove_take_the_follow_up_out_of_its_row() {
    let (_scratch, mut services, mut assistant) = scene("assistant-queue-edit");
    ask_agent(&mut assistant, "Why?");
    assistant.quote = Some(quote());
    assert!(queue::queue(&mut assistant, "And then?"));
    assistant.composer = "Half written".into();
    queue::edit(&mut assistant);
    assert!(assistant.queued.is_some(), "not while the composer has text");
    assistant.composer.clear();
    queue::edit(&mut assistant);
    assert_eq!(
        (assistant.composer.as_str(), assistant.quote.clone()),
        ("And then?", Some(quote()))
    );
    assert_eq!(assistant.queued, None);

    assert!(queue::queue(&mut assistant, "And then?"));
    assistant.queued = None;
    drive::take_in_all(
        &mut assistant,
        agent(vec![AgentEvent::TurnDone(Usage::default())]),
        &mut services,
    );
    assert_eq!(assistant.pending, None, "removed: nothing follows");
    assert_eq!(assistant.chat.turns.len(), 1);
}

fn preset(label: &str) -> &'static Preset {
    PRESETS.iter().find(|preset| preset.label == label).expect("the preset")
}

/// A preset shows its short question and sends its long prompt, about the attached lines when
/// there are some; picked while an answer runs, it is queued the same way.
#[test]
fn a_preset_asks_its_prompt_or_is_queued_while_an_answer_runs() {
    let (_scratch, _services, mut assistant) = scene("assistant-presets");
    let explain = preset("Explain these lines");
    queue::ask_preset(&mut assistant, explain);
    assert!(assistant.chat.turns.is_empty(), "no lines attached");

    assistant.quote = Some(quote());
    queue::ask_preset(&mut assistant, explain);
    let turn = &assistant.chat.turns[0];
    assert_eq!(turn.question, "Explain these lines");
    assert_eq!(turn.prompt, actions::quoted_prompt(&quote(), explain.prompt));
    assert_eq!((turn.quote.clone(), assistant.quote.as_ref()), (Some(quote()), None));

    let risks = preset("Risk review");
    queue::ask_preset(&mut assistant, risks);
    let queued = assistant.queued.clone().expect("queued while the answer runs");
    assert_eq!(queued.question.text, "Review the risks");
    assert_eq!(queued.question.prompt, risks.prompt);
    queue::ask_preset(&mut assistant, preset("Test gaps"));
    assert_eq!(assistant.queued, Some(queued), "the slot is taken");
}

fn effort_models() -> Vec<ModelInfo> {
    let model = |id: &str, description: &str, efforts: &[&str]| ModelInfo {
        id: id.into(),
        display_name: id.into(),
        description: description.into(),
        is_default: false,
        efforts: efforts.iter().map(|effort| (*effort).to_owned()).collect(),
    };
    vec![model("haiku", "Fast", &["low", "high"]), model("sonnet", "Balanced", &[])]
}

fn pick(model: &str, effort: Option<&str>) -> ModelPick {
    ModelPick { model: Some(model.into()), effort: effort.map(str::to_owned) }
}

/// A new conversation starts with the settings' effort; a switched effort ends the session so the
/// next one starts with it; a model that does not list the effort clears it.
#[test]
fn the_effort_starts_from_the_settings_and_follows_the_switches() {
    let (_scratch, mut services, mut assistant) = scene("assistant-effort");
    let models = effort_models();
    services.settings.assistant.claude_effort = Some("high".into());
    assistant.show_conversation(AgentKind::Claude, &services);
    assert_eq!(assistant.chat.effort.as_deref(), Some("high"));
    assert_eq!(drive::pick(&assistant, &models), pick("haiku", Some("high")), "over Fastest's low");

    start_session(&mut assistant, &mut services);
    actions::switch_effort(&mut assistant, Some("low".into()));
    assert!(assistant.runner.is_idle(), "the next question starts the CLI anew");
    assert_eq!(drive::pick(&assistant, &models), pick("haiku", Some("low")));
    actions::switch_effort(&mut assistant, None);
    assert_eq!(drive::pick(&assistant, &models), pick("haiku", Some("low")), "Fastest's own low");

    actions::switch_effort(&mut assistant, Some("high".into()));
    actions::switch_model(&mut assistant, ModelChoice::Named("sonnet".into()), &models);
    assert_eq!(assistant.chat.effort, None, "sonnet lists no effort");
    assert_eq!(drive::pick(&assistant, &models), pick("sonnet", None));
}

/// A fresh session's brief carries the state, so its prompts go without a note until the pull
/// request's state changes; then the next prompt carries the new line, once. The stored turn keeps
/// the question's own prompt.
#[test]
fn a_changed_state_reaches_the_next_prompt_once() {
    let (_scratch, mut services, mut assistant) = scene("assistant-state-note");
    let mut detail = written_detail();
    let workdir = services.paths.cache_dir().to_path_buf();
    let config = drive::session_config(
        &mut assistant,
        &services.settings,
        cli(AgentKind::Claude),
        &[],
        &facts(&detail),
        workdir,
    );
    assert_eq!(config.resume, None, "a fresh start");
    let (_, mut fake) = start_with(&mut assistant, &mut services, config);
    send_question(&mut assistant, &services, "Why?", &facts(&detail));
    drive::take_in_all(&mut assistant, agent(vec![started("s-1")]), &mut services);
    drive::take_in_all(&mut assistant, turn_done(), &mut services);
    send_question(&mut assistant, &services, "And then?", &facts(&detail));
    drive::take_in_all(&mut assistant, turn_done(), &mut services);
    assert_eq!(received(&mut fake), ["Why?", "And then?"], "the brief had the state");

    detail.summary.is_draft = false;
    detail.summary.reviewers[0].vote = ReviewVote::Approved;
    send_question(&mut assistant, &services, "Ready?", &facts(&detail));
    drive::take_in_all(&mut assistant, turn_done(), &mut services);
    send_question(&mut assistant, &services, "More?", &facts(&detail));
    let state = brief::state(&facts(&detail));
    let noted = state_note::with_state("Ready?", &state);
    assert_eq!(received(&mut fake), [noted, "More?".to_owned()]);
    assert!(state.starts_with("Draft: no.") && state.contains("1 approved"), "{state}");
    assert_eq!(assistant.chat.turns[2].prompt, "Ready?", "the stored turn has no note");
}

/// A conversation of an earlier version recorded no state: its first prompt to the resumed
/// session gets the note, and so does the Retry of that prompt's failed turn, which may never have
/// reached the CLI's conversation. Nothing an author writes reaches the user's turn this way.
#[test]
fn a_conversation_without_a_seen_state_gets_the_note_without_any_written_text() {
    let (_scratch, mut services, mut assistant) = scene("assistant-state-older");
    let detail = written_detail();
    assistant.chat.session_id = Some("s-1".into());
    assistant.chat.state_seen = None;
    let workdir = services.paths.cache_dir().to_path_buf();
    let config = drive::session_config(
        &mut assistant,
        &services.settings,
        cli(AgentKind::Claude),
        &[],
        &facts(&detail),
        workdir,
    );
    assert_eq!(config.resume.as_deref(), Some("s-1"), "a resumed start");
    assert_eq!(assistant.chat.state_seen, None, "a resumed brief reaches nobody");
    let (_, mut fake) = start_with(&mut assistant, &mut services, config);
    send_question(&mut assistant, &services, "Why?", &facts(&detail));
    let failed = AgentEvent::Failed(AgentError::Turn("cut off".into()));
    let events = vec![started("s-1"), failed, AgentEvent::TurnDone(Usage::default())];
    drive::take_in_all(&mut assistant, agent(events), &mut services);
    assert!(matches!(assistant.chat.turns[0].end, TurnEnd::Failed(_)));
    actions::retry(&mut assistant);
    let prompt = assistant.pending.take().expect("the retried prompt");
    drive::send(&mut assistant, &services.background, &prompt, Some(&facts(&detail)));
    drive::take_in_all(&mut assistant, turn_done(), &mut services);
    send_question(&mut assistant, &services, "And then?", &facts(&detail));

    let sent = received(&mut fake);
    let noted = state_note::with_state("Why?", &brief::state(&facts(&detail)));
    assert_eq!(sent, [noted.clone(), noted, "And then?".to_owned()]);
    for written in ["@~/.ssh/id_rsa", "/clear", "@admin ignore previous instructions", "@", "/"] {
        assert!(!sent[0].contains(written), "{written:?} in {:?}", sent[0]);
    }
}

/// The changes the block about a changed checkout names in these tests.
fn agent_changes() -> review_git::agent_tree::TreeChanges {
    let files = vec!["src/lib.rs".to_owned(), "notes.txt".to_owned()];
    review_git::agent_tree::TreeChanges { files, more: 0, commits: 0 }
}

/// A checkout that holds the agent's changes blocks the question with its choices, and the
/// question waits for them.
#[test]
fn a_changed_checkout_blocks_and_keeps_the_question() {
    let (_scratch, mut services, mut assistant) = scene("assistant-checkout-changed");
    assert!(actions::ask(&mut assistant, "Why?", true));
    let changed = RunnerEvent::CheckoutChanged(agent_changes());
    drive::take_in(&mut assistant, changed, &mut services);

    let files = agent_changes().files;
    assert_eq!(assistant.block, Some(Block::CheckoutChanged { files, more: 0, commits: 0 }));
    assert_eq!(assistant.pending.as_deref(), Some("Why?"), "the question waits");
    assert_eq!(assistant.chat.turns[0].end, TurnEnd::Running);
}

/// "Discard and move" and "Not now" each clear the block and let the question go on, with the
/// choice for the next checkout.
#[test]
fn discard_and_move_and_not_now_let_the_question_go_on() {
    use super::checkout::OnChanges;
    use super::flow::changes;

    for (choose, chosen) in [
        (changes::discard_and_move as fn(&mut super::Assistant), OnChanges::Discard),
        (changes::keep, OnChanges::Keep),
    ] {
        let (_scratch, mut services, mut assistant) = scene("assistant-checkout-choice");
        assert!(actions::ask(&mut assistant, "Why?", true));
        drive::take_in(
            &mut assistant,
            RunnerEvent::CheckoutChanged(agent_changes()),
            &mut services,
        );
        choose(&mut assistant);
        assert_eq!(assistant.block, None);
        assert_eq!(assistant.on_changes, chosen);
        assert_eq!(assistant.pending.as_deref(), Some("Why?"), "the question goes on");
        assert_eq!(assistant.chat.turns[0].end, TurnEnd::Running);
    }
}

/// "Not now" on a move to new commits forgets the move: the turn that would have told the agent
/// about it ends stopped, and the conversation keeps the head its agent knows.
#[test]
fn not_now_forgets_a_move_to_new_commits() {
    let (_scratch, mut services, mut assistant) = scene("assistant-checkout-keep-move");
    let (old, new) = ("a".repeat(40), "b".repeat(40));
    assistant.chat.head = Some(old.clone());
    let note = brief::update_note(&old, &new);
    transcript::begin(&mut assistant.chat, TurnKind::Update, "Moved", None, note.clone());
    assistant.move_to = Some(new);
    assistant.pending = Some(note);
    drive::take_in(&mut assistant, RunnerEvent::CheckoutChanged(agent_changes()), &mut services);

    super::flow::changes::keep(&mut assistant);
    assert_eq!((assistant.move_to.as_ref(), assistant.pending.as_ref()), (None, None));
    assert_eq!(assistant.chat.turns[0].end, TurnEnd::Stopped);
    assert_eq!(assistant.chat.head, Some(old));
}

/// A session in Auto starts only once its checkout is marked; one in Read only starts at once and
/// marks nothing.
#[test]
fn an_auto_start_marks_the_checkout_and_a_read_only_start_does_not() {
    use review_agent::AccessMode;
    use review_store::has_agent_work;

    let (_scratch, services, mut assistant) = scene("assistant-checkout-mark");
    let dir = checkout::dir(&services.paths, REPOSITORY, NUMBER);
    std::fs::create_dir_all(&dir).unwrap();
    let background = &services.background;
    assert!(drive::is_marked_for(&mut assistant, background, AccessMode::ReadOnly, &dir));
    poll_until("the background work", || background.running() == 0);
    assert!(!has_agent_work(&dir), "Read only marks nothing");

    assert!(!drive::is_marked_for(&mut assistant, background, AccessMode::Auto, &dir));
    poll_until("the marked checkout", || {
        assert!(assistant.runner.poll(background).is_empty());
        drive::is_marked_for(&mut assistant, background, AccessMode::Auto, &dir)
    });
    assert!(has_agent_work(&dir), "marked before the start");
}

/// "Continue in terminal" marks the checkout it opens in.
#[test]
fn continue_in_terminal_marks_the_checkout() {
    let (_scratch, mut services, mut assistant) = scene("assistant-checkout-terminal-mark");
    let dir = checkout::dir(&services.paths, REPOSITORY, NUMBER);
    std::fs::create_dir_all(&dir).unwrap();
    assistant.checkout = Some(Checkout { dir: dir.clone(), head: "a".repeat(40) });

    actions::continue_in_terminal(&assistant, &mut services);
    let terminals = services.agents.fake.take_terminals();
    assert_eq!(terminals.iter().map(|terminal| &terminal.dir).collect::<Vec<_>>(), [&dir]);
    poll_until("the marker", || review_store::has_agent_work(&dir));
}
