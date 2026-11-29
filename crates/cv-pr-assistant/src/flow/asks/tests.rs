//! The agent's requests while they wait: kept with their step, answered once, and ended by the CLI,
//! by the end of the turn or the process, and by Stop.

use review_agent::{AgentEvent, Ask, AskAnswer, AskKind, FakeAgent, StepKind, ToolStep, Usage};
use review_store::AskOutcome;

use super::answer;
use crate::flow::drive;
use crate::test_scene::{agent, ask_agent, scene, start_session};
use crate::{Assistant, actions};

/// A request to run `git push` for the call `t1`.
fn push_request() -> Ask {
    Ask {
        id: "r1".into(),
        step: Some("t1".into()),
        tool: "Bash".into(),
        kind: AskKind::Command {
            line: "git push".into(),
            purpose: "Publish the fix".into(),
            reason: String::new(),
            is_input: false,
        },
        can_allow: true,
        can_allow_for_session: true,
        takes_reason: true,
    }
}

/// A running question whose call `t1` waits on [`push_request`].
fn waiting(name: &str) -> (cv_testkit::ScratchDir, cv_services::Services, Assistant, FakeAgent) {
    let (scratch, mut services, mut assistant) = scene(name);
    let (_, fake) = start_session(&mut assistant, &mut services);
    ask_agent(&mut assistant, "Can you push it?");
    let call = ToolStep::new("t1".into(), "Bash".into(), StepKind::Run, "git push");
    let events = vec![AgentEvent::Tool(call), AgentEvent::Asks(push_request())];
    drive::take_in_all(&mut assistant, agent(events), &mut services);
    (scratch, services, assistant, fake)
}

/// The step of the call the request is about: whether it waits, its title and its outcome.
fn step_state(assistant: &Assistant) -> (bool, Option<&str>, Option<&AskOutcome>) {
    let step = &assistant.chat.turns[0].steps[0];
    (step.is_waiting, step.waiting_title.as_deref(), step.asked.as_ref())
}

#[test]
fn a_request_is_kept_and_its_step_waits_with_its_title() {
    let (_scratch, _services, assistant, _fake) = waiting("assistant-asks-kept");
    assert_eq!(assistant.asks, [push_request()]);
    let title = "Claude Code asks to run a command";
    assert_eq!(step_state(&assistant), (true, Some(title), None));
}

/// A request about no known call gets a row of its own, which ends once it is answered: no call's
/// end ever comes for it.
#[test]
fn a_request_without_its_call_gets_a_row_of_its_own() {
    let (_scratch, mut services, mut assistant) = scene("assistant-asks-row");
    ask_agent(&mut assistant, "Why?");
    let request = Ask { step: None, ..push_request() };
    drive::take_in_all(&mut assistant, agent(vec![AgentEvent::Asks(request)]), &mut services);
    let step = &assistant.chat.turns[0].steps[0];
    assert_eq!((step.id.as_str(), step.is_waiting, step.duration_ms), ("r1", true, None));
    answer(&mut assistant, "r1", AskAnswer::Allow);
    let step = &assistant.chat.turns[0].steps[0];
    assert_eq!((step.is_waiting, step.duration_ms.is_some()), (false, true), "the row ended");
}

#[test]
fn a_request_is_answered_once() {
    let (_scratch, _services, mut assistant, mut fake) = waiting("assistant-asks-answered");
    answer(&mut assistant, "r1", AskAnswer::AllowForSession);
    answer(&mut assistant, "r1", AskAnswer::Allow);
    assert_eq!(fake.take_answers(), [("r1".to_owned(), AskAnswer::AllowForSession)]);
    assert_eq!(assistant.asks, Vec::<Ask>::new());
    assert_eq!(step_state(&assistant), (false, None, Some(&AskOutcome::AllowedForSession)));
}

/// The chosen answers to a question stay on the step, their labels joined.
#[test]
fn answers_to_a_question_stay_as_their_labels() {
    let (_scratch, _services, mut assistant, _fake) = waiting("assistant-asks-question");
    let picked = vec![("q1".to_owned(), vec!["Yes".to_owned(), "Later".to_owned()])];
    answer(&mut assistant, "r1", AskAnswer::Answers(picked));
    let answered = AskOutcome::Answered("Yes, Later".into());
    assert_eq!(step_state(&assistant), (false, None, Some(&answered)));
}

/// Two open requests are answered each on its own, in the order the reviewer picks.
#[test]
fn two_open_requests_are_answered_independently() {
    let (_scratch, mut services, mut assistant, mut fake) = waiting("assistant-asks-two");
    let call = ToolStep::new("t2".into(), "Edit".into(), StepKind::Edit, "src/a.rs");
    let second = Ask { id: "r2".into(), step: Some("t2".into()), ..push_request() };
    let events = vec![AgentEvent::Tool(call), AgentEvent::Asks(second.clone())];
    drive::take_in_all(&mut assistant, agent(events), &mut services);
    assert_eq!(assistant.asks, [push_request(), second]);

    answer(&mut assistant, "r2", AskAnswer::Deny("Not now.".into()));
    assert_eq!(assistant.asks, [push_request()], "the first still waits");
    assert_eq!(step_state(&assistant), (true, Some("Claude Code asks to run a command"), None));
    answer(&mut assistant, "r1", AskAnswer::Allow);
    assert_eq!(assistant.asks, Vec::<Ask>::new());
    let steps = &assistant.chat.turns[0].steps;
    let outcomes: Vec<Option<&AskOutcome>> = steps.iter().map(|step| step.asked.as_ref()).collect();
    let denied = AskOutcome::Denied("Not now.".into());
    assert_eq!(outcomes, [Some(&AskOutcome::Allowed), Some(&denied)]);
    let answers = [
        ("r2".to_owned(), AskAnswer::Deny("Not now.".into())),
        ("r1".to_owned(), AskAnswer::Allow),
    ];
    assert_eq!(fake.take_answers(), answers);
}

#[test]
fn a_request_the_cli_withdraws_ends_unanswered() {
    let (_scratch, mut services, mut assistant, _fake) = waiting("assistant-asks-withdrawn");
    let ended = AgentEvent::AskEnded { id: "r1".into() };
    drive::take_in_all(&mut assistant, agent(vec![ended]), &mut services);
    assert_eq!(assistant.asks, Vec::<Ask>::new());
    assert_eq!(step_state(&assistant), (false, None, Some(&AskOutcome::Unanswered)));
}

#[test]
fn the_end_of_the_turn_ends_the_open_requests() {
    let (_scratch, mut services, mut assistant, _fake) = waiting("assistant-asks-turn-done");
    let done = AgentEvent::TurnDone(Usage::default());
    drive::take_in_all(&mut assistant, agent(vec![done]), &mut services);
    assert_eq!(assistant.asks, Vec::<Ask>::new());
    assert_eq!(step_state(&assistant), (false, None, Some(&AskOutcome::Unanswered)));
}

#[test]
fn stop_takes_the_open_requests_away_at_once() {
    let (_scratch, _services, mut assistant, mut fake) = waiting("assistant-asks-stop");
    actions::stop(&mut assistant, 0.0);
    assert_eq!(assistant.asks, Vec::<Ask>::new());
    assert_eq!(step_state(&assistant), (false, None, Some(&AskOutcome::Unanswered)));
    assert_eq!(fake.take_answers(), [], "Stop answers nothing itself");
}

/// New conversation ends the CLI: the open requests end on the conversation that made them, and
/// Undo brings that conversation back with no step that waits.
#[test]
fn a_new_conversation_ends_the_open_requests() {
    let (_scratch, _services, mut assistant, mut fake) = waiting("assistant-asks-new-chat");
    actions::new_conversation(&mut assistant);
    assert_eq!(assistant.asks, Vec::<Ask>::new());
    let previous = assistant.previous.as_ref().expect("put away for Undo");
    let step = &previous.turns[0].steps[0];
    assert_eq!((step.is_waiting, step.asked.as_ref()), (false, Some(&AskOutcome::Unanswered)));

    actions::undo_new_conversation(&mut assistant);
    assert_eq!(step_state(&assistant), (false, None, Some(&AskOutcome::Unanswered)));
    assert_eq!(fake.take_answers(), [], "ending a request answers nothing");
}

/// Turning the assistant off ends the CLI and the requests it made.
#[test]
fn turning_the_assistant_off_ends_the_open_requests() {
    let (_scratch, mut services, mut assistant, _fake) = waiting("assistant-asks-turned-off");
    assistant.turn_off(&mut services);
    assert_eq!(assistant.asks, Vec::<Ask>::new());
    assert_eq!(step_state(&assistant), (false, None, Some(&AskOutcome::Unanswered)));
}

#[test]
fn the_end_of_the_process_ends_the_open_requests() {
    let (_scratch, mut services, mut assistant, _fake) = waiting("assistant-asks-closed");
    drive::take_in_all(&mut assistant, agent(vec![AgentEvent::Closed]), &mut services);
    assert_eq!(assistant.asks, Vec::<Ask>::new());
    assert_eq!(step_state(&assistant), (false, None, Some(&AskOutcome::Unanswered)));
}
