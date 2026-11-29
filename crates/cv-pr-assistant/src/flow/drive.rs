//! How a waiting question gets to the agent, and how the agent's reports come back. Each frame
//! [`advance`] moves the waiting prompt one step: the checkout of the head, then the
//! CLI's session started with the pull request's brief in the access mode of the setting, then
//! the prompt itself, after the access note ([`access::note`]) and the [`state_note`] when they
//! are due. A session started in another mode than the setting ends before the next prompt and
//! starts again, resumed ([`access::restart_if_switched`]). What the runner finished since the
//! last frame goes into the conversation in order ([`take_in_all`]); the end of a done answer
//! counts its notes as seen and sends the queued follow-up ([`queue`]). A checkout that holds
//! the agent's changes blocks like a failure, and the question waits for the user's choice
//! ([`super::changes`]).
//!
//! A conversation keeps the prompt it started with ([`review_store::StartedPrompt`]): a resume is
//! told the instructions it started with, with the session section of the mode it runs in now.

use std::path::{Path, PathBuf};

use cv_pr_session::session::PullRequestSession;
use cv_runtime::background::Background;
use cv_runtime::toasts::ToastAction;
use cv_services::Services;
use cv_services::agents::Detection;
use review_agent::{AccessMode, AgentCli, AgentEvent, ModelInfo, ModelPick, SessionConfig};
use review_store::{AppSettings, StartedPrompt, TurnEnd};

use crate::brief::{self, Facts};
use crate::checkout::OnChanges;
use crate::flow::{access, asks, failures, queue, state_note};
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
            // A clean tree's move cleared the marker; a session in Auto may still write.
            if assistant.session_access == Some(AccessMode::Auto) {
                crate::runner::mark_work(&services.background, &checkout.dir);
            }
            assistant.checkout = Some(checkout);
            assistant.links.to_check = (0..assistant.chat.turns.len()).collect();
        }
        RunnerEvent::CheckoutChanged(changes) => {
            let (files, more, commits) = (changes.files, changes.more, changes.commits);
            assistant.block = Some(Block::CheckoutChanged { files, more, commits });
        }
        RunnerEvent::CheckoutOrphaned => assistant.block = Some(Block::CheckoutOrphaned),
        RunnerEvent::CheckoutFailed(message) => {
            assistant.block = Some(Block::Checkout(message));
        }
        RunnerEvent::PatchReady(Ok(patch)) => {
            services.background.ctx().copy_text(patch);
            services.toasts.success("Copied the changes as a patch.");
        }
        RunnerEvent::PatchReady(Err(message)) => {
            let key = &assistant.key;
            let dir = checkout::dir(&services.paths, &key.repository_key, key.number);
            services.toasts.error(message, ToastAction::open_folder(dir));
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
            let mode = assistant.session_access.unwrap_or_default();
            access::note::turn_done(&mut assistant.chat, mode);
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
            assistant.session_access = None;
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
    if assistant.pending.is_none() {
        // The choice about a changed checkout belongs to the question that waited for it.
        assistant.on_changes = OnChanges::Ask;
    }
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
    // A running answer has no pending prompt, so a switch never cuts it.
    let setting = services.settings.assistant.access;
    if !access::restart_if_switched(assistant, setting) && assistant.runner.has_session() {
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
    let on_changes = std::mem::take(&mut assistant.on_changes);
    assistant.runner.prepare_checkout(background, mirror.git.clone(), head, dir, on_changes);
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
    let access = services.settings.assistant.access;
    if !is_marked_for(assistant, &services.background, access, &workdir) {
        return;
    }
    let config = session_config(assistant, &services.settings, cli, models, &facts, workdir);
    assistant.runner.start(&services.agents, &services.background, config);
}

/// Whether a session in `access` may start in `workdir`: one in Auto only once the checkout is
/// marked as holding an agent's work ([`crate::runner::Runner::mark_before_start`]), which the
/// first calls start on the background.
pub(crate) fn is_marked_for(
    assistant: &mut Assistant,
    background: &Background,
    access: AccessMode,
    workdir: &Path,
) -> bool {
    access != AccessMode::Auto || assistant.runner.mark_before_start(background, workdir)
}

/// How the session starts: `cli` on the conversation's model and effort (of its `models`), in
/// `workdir`, in the access mode of the settings, with the brief of `facts`, resuming the stored
/// session. A fresh start (the fresh retry of a lost resume too) builds the brief from the
/// settings' instructions and keeps it as the conversation's started prompt; its brief carries
/// the state line and the mode, which the conversation then counts as seen ([`state_note`],
/// [`access::note`]). A resume is told the instructions the conversation started with, or the
/// settings' for a conversation of an earlier version, which stores nothing.
pub(crate) fn session_config(
    assistant: &mut Assistant,
    settings: &AppSettings,
    cli: AgentCli,
    models: &[ModelInfo],
    facts: &Facts<'_>,
    workdir: PathBuf,
) -> SessionConfig {
    let settings = &settings.assistant;
    let mode = settings.access;
    let agent = assistant.chat.agent;
    let resume = assistant.resume.resume_for(assistant.chat.session_id.as_deref());
    let brief = if resume.is_some() {
        let started = assistant.chat.started_with.as_ref();
        let instructions =
            started.map_or(settings.instructions(), |started| started.instructions.as_str());
        brief::brief(facts, instructions, mode, agent)
    } else {
        state_note::seen_in_brief(&mut assistant.chat, facts);
        let instructions = settings.instructions();
        let text = brief::brief(facts, instructions, mode, agent);
        let kind = settings.instructions_kind();
        let started = StartedPrompt::new(&text, instructions, mode, kind, transcript::now_ms());
        assistant.chat.started_with = Some(started);
        assistant.chat.access_seen = Some(mode);
        text
    };
    assistant.session_access = Some(mode);
    SessionConfig { cli, pick: pick(assistant, models), workdir, brief, resume, access: mode }
}

/// The model and effort the conversation starts its CLI with, from the CLI's `models`.
pub(crate) fn pick(assistant: &Assistant, models: &[ModelInfo]) -> ModelPick {
    let effort = assistant.chat.effort.as_deref();
    review_agent::resolve_model(assistant.chat.agent, &assistant.chat.model, models)
        .with_effort(effort, models)
}

/// Sends `prompt` to the running session: first the note about the access mode when the agent
/// was last told another one ([`access::note`]), then the note about the pull request's state
/// when that changed since the conversation saw it ([`state_note`]), then the prompt.
pub(crate) fn send(
    assistant: &mut Assistant,
    background: &Background,
    prompt: &str,
    facts: Option<&Facts<'_>>,
) {
    let (prompt, noted) = state_note::outgoing(&assistant.chat, facts, prompt);
    assistant.state_sent = noted;
    let mode = assistant.session_access.unwrap_or_default();
    let prompt = match access::note::outgoing(&assistant.chat, mode) {
        Some(note) => format!("{note}\n\n{prompt}"),
        None => prompt,
    };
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
