//! How a waiting question gets to the agent, and how the agent's reports come back. Each frame
//! [`advance`] moves the waiting prompt one step: the checkout of the head, then the
//! CLI's session started with the pull request's brief, then the prompt itself, after the
//! [`state_note`] when one is due. What the runner finished since the last frame goes into the
//! conversation in order ([`take_in_all`]); the end of a done answer counts its state
//! note as seen and sends the queued follow-up ([`queue`]).

use std::path::PathBuf;

use cv_pr_session::session::PullRequestSession;
use cv_runtime::background::Background;
use cv_services::Services;
use cv_services::agents::Detection;
use review_agent::{AccessMode, AgentCli, AgentEvent, ModelInfo, ModelPick, SessionConfig};
use review_store::TurnEnd;

use crate::brief::{self, Facts};
use crate::flow::{asks, failures, queue, state_note};
use crate::runner::RunnerEvent;
use crate::transcript::{self, Applied};
use crate::{Assistant, Block, checkout};

/// Takes in what finished since the last frame, in order. Once an event ended the session (a
/// missing sign-in, the process gone), the agent events after it belong to the ended session:
/// the end of its failed turn would otherwise finish the question kept for after the fix.
pub(crate) fn take_in_all(
    assistant: &mut Assistant,
    finished: Vec<RunnerEvent>,
    services: &mut Services,
) {
    let generation = assistant.runner.generation();
    for event in finished {
        let is_ended = assistant.runner.generation() != generation;
        if !(is_ended && matches!(event, RunnerEvent::Agent(_))) {
            take_in(assistant, event, services);
        }
    }
}

pub(crate) fn take_in(assistant: &mut Assistant, event: RunnerEvent, services: &mut Services) {
    let was_busy = assistant.is_busy();
    match event {
        RunnerEvent::CheckoutReady(checkout) => {
            if assistant.chat.head.is_none() || assistant.move_to.take().is_some() {
                assistant.chat.head = Some(checkout.head.clone());
            }
            assistant.checkout = Some(checkout);
            assistant.links.to_check = (0..assistant.chat.turns.len()).collect();
        }
        RunnerEvent::CheckoutFailed(message) => {
            assistant.block = Some(Block::Checkout(message));
        }
        RunnerEvent::SessionFailed(error) => failures::fail(assistant, &error),
        RunnerEvent::Agent(event) => {
            asks::take_in(assistant, &event);
            agent_event(assistant, event, was_busy);
        }
    }
    queue::settle(assistant);
    assistant.save(services);
}

/// Takes one event of the agent into the conversation, after its requests saw it.
fn agent_event(assistant: &mut Assistant, event: AgentEvent, was_busy: bool) {
    match transcript::apply(&mut assistant.chat, &mut assistant.details, event) {
        Applied::Progress => {}
        Applied::Started { model } => {
            assistant.model_in_use = Some(model);
            assistant.resume.started();
        }
        Applied::TurnDone => {
            turn_done(assistant);
            state_note::turn_done(assistant);
            // Only the end of the answer it waited for sends the follow-up.
            if was_busy {
                queue::after_turn(assistant);
            }
        }
        Applied::Failed(error) => failures::fail(assistant, &error),
        Applied::Closed => {
            // A fresh retry that closes before its `Started` failed: the stored id stays
            // for the next try, which resumes it again.
            assistant.resume.end_start();
            assistant.runner.end();
            assistant.stop_settled();
            if assistant.pending.is_none() && !assistant.is_busy() {
                assistant.block = Some(Block::Stopped("The agent's process ended.".to_owned()));
            }
        }
    }
}

fn turn_done(assistant: &mut Assistant) {
    let index = assistant.chat.turns.len().saturating_sub(1);
    if assistant.is_stopping
        && let Some(turn) = assistant.chat.turns.last_mut()
    {
        turn.end = TurnEnd::Stopped;
    }
    assistant.stop_settled();
    assistant.links.to_check.push(index);
}

/// Moves a waiting question on: checkout, then session, then the prompt.
pub(crate) fn advance(
    assistant: &mut Assistant,
    session: &PullRequestSession,
    services: &mut Services,
) {
    assistant.waiting = None;
    if assistant.block.is_some() || assistant.pending.is_none() {
        return;
    }
    if assistant.runner.is_preparing() {
        assistant.waiting = Some("Preparing the checkout…");
        return;
    }
    let Some(detail) = session.detail.ready() else {
        assistant.waiting = Some("Loading the pull request…");
        return;
    };
    let wanted = assistant
        .move_to
        .clone()
        .or_else(|| assistant.checkout.is_none().then(|| detail.head_sha.clone()));
    if let Some(head) = wanted {
        start_checkout(assistant, session, &services.background, &services.paths, head);
        return;
    }
    if assistant.runner.has_session() {
        if let Some(prompt) = assistant.pending.take() {
            send(assistant, &services.background, &prompt, facts(session).as_ref());
        }
        return;
    }
    if !assistant.runner.is_starting() {
        start_session(assistant, session, services);
    }
}

fn start_checkout(
    assistant: &mut Assistant,
    session: &PullRequestSession,
    background: &Background,
    paths: &review_store::AppPaths,
    head: String,
) {
    if let Some(message) = session.mirror.error() {
        assistant.block = Some(Block::Checkout(message.to_owned()));
        return;
    }
    let Some(mirror) = session.mirror.ready() else {
        assistant.waiting = Some("Fetching the pull request…");
        return;
    };
    assistant.waiting = Some("Preparing the checkout…");
    let dir = checkout::dir(paths, &assistant.key.repository_key, assistant.key.number);
    assistant.runner.prepare_checkout(background, mirror.git.clone(), head, dir);
}

fn start_session(assistant: &mut Assistant, session: &PullRequestSession, services: &mut Services) {
    let kind = assistant.chat.agent;
    assistant.waiting = Some("Starting the agent…");
    let cli = match services.agents.detection(kind, &services.background) {
        Detection::Checking => return,
        Detection::Missing(error) => {
            let error = error.clone();
            failures::fail(assistant, &error);
            return;
        }
        Detection::Installed(cli) => cli.clone(),
    };
    let models = match services.agents.models(kind, &services.background) {
        None => return,
        Some(Ok(models)) => models,
        // Without the list, Fastest cannot be picked: the CLI's own default answers.
        Some(Err(_)) => &[],
    };
    let (Some(facts), Some(checkout)) = (facts(session), &assistant.checkout) else {
        return;
    };
    if session.files().is_none() && session.files_fast.error().is_none() {
        assistant.waiting = Some("Listing the changed files…");
        return;
    }
    let workdir = checkout.dir.clone();
    let config = session_config(assistant, cli, models, &facts, workdir);
    assistant.runner.start(&services.agents, &services.background, config);
}

/// How the session starts: `cli` on the conversation's model and effort (of its `models`), in
/// `workdir`, with the brief of `facts`, resuming the stored session. A fresh start's brief
/// carries the state line, which the conversation then counts as seen ([`state_note`]).
pub(crate) fn session_config(
    assistant: &mut Assistant,
    cli: AgentCli,
    models: &[ModelInfo],
    facts: &Facts<'_>,
    workdir: PathBuf,
) -> SessionConfig {
    let resume = assistant.resume.resume_for(assistant.chat.session_id.as_deref());
    if resume.is_none() {
        state_note::seen_in_brief(&mut assistant.chat, facts);
    }
    SessionConfig {
        cli,
        pick: pick(assistant, models),
        workdir,
        brief: brief::brief(facts),
        resume,
        access: AccessMode::ReadOnly,
    }
}

/// The model and effort the conversation starts its CLI with, from the CLI's `models`.
pub(crate) fn pick(assistant: &Assistant, models: &[ModelInfo]) -> ModelPick {
    let effort = assistant.chat.effort.as_deref();
    review_agent::resolve_model(assistant.chat.agent, &assistant.chat.model, models)
        .with_effort(effort, models)
}

/// Sends `prompt` to the running session, after the note about the pull request's state when
/// that changed since the conversation saw it ([`state_note`]).
pub(crate) fn send(
    assistant: &mut Assistant,
    background: &Background,
    prompt: &str,
    facts: Option<&Facts<'_>>,
) {
    let (prompt, noted) = state_note::outgoing(&assistant.chat, facts, prompt);
    assistant.state_sent = noted;
    assistant.runner.ask(background, &prompt);
}

/// What the page knows about the pull request, for the brief and the state note alike; `None`
/// until its details loaded.
fn facts(session: &PullRequestSession) -> Option<Facts<'_>> {
    Some(Facts {
        detail: session.detail.ready()?,
        merge_base: session.mirror.ready().map(|mirror| mirror.merge_base.as_str()),
        files: session.files().map_or(&[], |files| files.as_slice()),
        threads: session.threads.ready().map_or(&[], Vec::as_slice),
        runs: session.runs.ready().map_or(&[], AsRef::as_ref),
    })
}
