//! The agent's requests to the reviewer (run a command, change a file, answer a question) while
//! they wait for an answer. A request is kept in [`Assistant::asks`], never stored, and the step
//! it is about waits with the request's title, so the activity shows what the agent waits for; a
//! request about no known step adds a row of its own. An answer goes to the session at once and
//! stays on the step as its outcome. A request ends unanswered when the CLI withdraws it, when
//! the turn or the process ends, and at Stop, which takes the requests away whatever the CLI sends
//! afterwards.

use cv_services::agent_names::cli_name;
use review_agent::{AgentEvent, Ask, AskAnswer};
use review_store::{AskOutcome, ChatStep, ChatStepKind};

use crate::{Assistant, transcript};

/// Takes in `event` before the transcript does: a request is kept, its withdrawal or the end of
/// the turn or the process ends the open ones.
pub(crate) fn take_in(assistant: &mut Assistant, event: &AgentEvent) {
    match event {
        AgentEvent::Asks(ask) => keep(assistant, ask),
        AgentEvent::AskEnded { id } => {
            if let Some(index) = assistant.asks.iter().position(|ask| ask.id == *id) {
                let ask = assistant.asks.remove(index);
                settle(assistant, &ask, AskOutcome::Unanswered);
            }
        }
        AgentEvent::TurnDone(_) | AgentEvent::Failed(_) | AgentEvent::Closed => end_all(assistant),
        _ => {}
    }
}

/// The reviewer's `answer` to the request `id`: it goes to the session and stays on its step. A
/// request answered already, or ended, takes no second answer.
pub(crate) fn answer(assistant: &mut Assistant, id: &str, answer: AskAnswer) {
    let Some(index) = assistant.asks.iter().position(|ask| ask.id == id) else {
        return;
    };
    let ask = assistant.asks.remove(index);
    let outcome = outcome(&answer);
    assistant.runner.answer(id, answer);
    settle(assistant, &ask, outcome);
}

/// Ends every open request unanswered.
pub(crate) fn end_all(assistant: &mut Assistant) {
    for ask in std::mem::take(&mut assistant.asks) {
        settle(assistant, &ask, AskOutcome::Unanswered);
    }
}

/// Keeps `ask` and lets its step wait with its title; without a step of its id, a row of its own.
fn keep(assistant: &mut Assistant, ask: &Ask) {
    if assistant.asks.iter().any(|open| open.id == ask.id) {
        return;
    }
    let title = ask.title(cli_name(assistant.chat.agent));
    if let Some(turn) = transcript::running(&mut assistant.chat) {
        let id = step_id(ask);
        match turn.steps.iter_mut().rev().find(|step| step.id == id) {
            Some(step) => {
                step.is_waiting = true;
                step.waiting_title = Some(title);
            }
            None => turn.steps.push(ChatStep {
                tool: ask.tool.clone(),
                detail: title.clone(),
                kind: Some(ChatStepKind::Other),
                id: id.to_owned(),
                started_ms: Some(transcript::now_ms()),
                is_waiting: true,
                waiting_title: Some(title),
                ..ChatStep::default()
            }),
        }
    }
    assistant.asks.push(ask.clone());
}

/// The id of the step `ask` is about: its call's, or its own for a row of its own.
fn step_id(ask: &Ask) -> &str {
    ask.step.as_deref().unwrap_or(&ask.id)
}

/// The step of `ask` stops waiting and keeps `outcome`; a step that no longer waits keeps its own.
/// A row of the request's own ends with it, since no call's end ever comes for it.
fn settle(assistant: &mut Assistant, ask: &Ask, outcome: AskOutcome) {
    let Some(turn) = assistant.chat.turns.last_mut() else {
        return;
    };
    let id = step_id(ask);
    if let Some(step) = turn.steps.iter_mut().rev().find(|step| step.id == id && step.is_waiting) {
        step.is_waiting = false;
        step.waiting_title = None;
        step.asked = Some(outcome);
        if ask.step.is_none() {
            let now = transcript::now_ms();
            step.duration_ms = step.started_ms.map(|started| now.saturating_sub(started));
        }
    }
}

/// What the reviewer's answer becomes on the step.
fn outcome(answer: &AskAnswer) -> AskOutcome {
    match answer {
        AskAnswer::Allow => AskOutcome::Allowed,
        AskAnswer::AllowForSession => AskOutcome::AllowedForSession,
        AskAnswer::Deny(reason) => AskOutcome::Denied(reason.clone()),
        AskAnswer::Answers(answers) => {
            let labels: Vec<&str> =
                answers.iter().flat_map(|(_, labels)| labels).map(String::as_str).collect();
            AskOutcome::Answered(labels.join(", "))
        }
    }
}

#[cfg(test)]
mod tests;
