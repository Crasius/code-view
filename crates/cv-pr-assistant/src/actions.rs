//! What the user does in the card or panel: ask (with attached lines, or a review preset), queue
//! a follow-up while an answer runs, stop, retry, switch agent, model or effort, start over (and
//! undo that), continue in a terminal, sign in or update the CLI, move the agent to new commits,
//! and the fixes of a blocked question (ask the other agent, the CLI's default model, a new
//! conversation), the access mode and the answers to the agent's requests, and what becomes of a
//! checkout that holds the agent's changes ([`changes`]). [`act`] carries out the [`Action`] a
//! view returned.
//!
//! Terminals for the CLI's own account commands (sign in, update) open in the app's cache folder
//! ([`agents::account_dir`]), never in the pull request's checkout, whose settings files the
//! pull request's author writes; only the terminals that go on with a conversation open there,
//! and they mark the checkout as holding an agent's work: whatever runs in them can write.

use cv_pr_session::session::PullRequestSession;
use cv_services::agent_names::cli_name;
use cv_services::{Services, agents};
use review_agent::{AgentKind, ModelChoice, ModelInfo};
use review_core::short_sha;
use review_store::{Chat, ChatQuote, TurnEnd, TurnKind};

use super::flow::presets::PRESETS;
use super::flow::{access, asks, changes, queue};
use super::{Action, Assistant, Block, brief, checkout, links, runner, transcript};

/// Asks `question`, with the attached lines when `with_quote` (the mini chat's follow-up leaves
/// them for the card); the prompt goes once checkout and session are there. Returns whether the
/// question went out: only then may the caller empty its draft.
pub(super) fn ask(assistant: &mut Assistant, question: &str, with_quote: bool) -> bool {
    let question = question.trim();
    if question.is_empty() || assistant.is_busy() {
        return false;
    }
    let quote = if with_quote { assistant.quote.take() } else { None };
    ask_prompt(assistant, Question::new(question, question, quote));
    true
}

/// A question as it goes out: the text the conversation shows, the prompt that is sent and the
/// attached lines it is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Question {
    pub text: String,
    pub prompt: String,
    pub quote: Option<ChatQuote>,
}

impl Question {
    /// Shows `text` and sends `asked`, after the lines of `quote` when there are some.
    pub(crate) fn new(text: &str, asked: &str, quote: Option<ChatQuote>) -> Self {
        let prompt = match &quote {
            Some(quote) => quoted_prompt(quote, asked),
            None => asked.to_owned(),
        };
        Self { text: text.to_owned(), prompt, quote }
    }
}

/// Opens the turn for `question`; its prompt waits for checkout and session. A follow-up still
/// queued waits for "Send now" from here on: the answer it waited for is over.
pub(crate) fn ask_prompt(assistant: &mut Assistant, question: Question) {
    let Question { text, prompt, quote } = question;
    transcript::begin(&mut assistant.chat, TurnKind::Question, &text, quote, prompt.clone());
    assistant.pending = Some(prompt);
    assistant.block = None;
    assistant.previous = None;
    assistant.shows_prompt = false;
    queue::keep(assistant);
}

/// The question the running turn asks, if one runs.
fn waiting(assistant: &mut Assistant) -> Option<Question> {
    let turn = transcript::running(&mut assistant.chat)?;
    let (text, prompt, quote) = (turn.question.clone(), turn.prompt.clone(), turn.quote.clone());
    Some(Question { text, prompt, quote })
}

pub(crate) fn act(
    assistant: &mut Assistant,
    action: Action,
    session: &PullRequestSession,
    services: &mut Services,
) {
    match action {
        Action::Ask(question) => {
            if ask(assistant, &question, true) {
                assistant.composer.clear();
            }
        }
        Action::AskPreset(index) => {
            if let Some(preset) = PRESETS.get(index) {
                queue::ask_preset(assistant, preset);
            }
        }
        Action::Queue(text) => {
            queue::queue(assistant, &text);
        }
        Action::EditQueued => queue::edit(assistant),
        Action::RemoveQueued => assistant.queued = None,
        Action::SendQueued => queue::send_now(assistant),
        Action::Stop => stop(assistant, services.now()),
        Action::Retry => retry(assistant),
        Action::SwitchAgent(agent) => {
            if agent != assistant.chat.agent {
                assistant.save(services);
                assistant.show_conversation(agent, services);
            }
        }
        Action::SwitchModel(choice) => {
            let models = listed_models(assistant.chat.agent, services);
            switch_model(assistant, choice, &models);
        }
        Action::SwitchEffort(effort) => switch_effort(assistant, effort),
        Action::NewConversation => new_conversation(assistant),
        Action::UndoNewConversation => undo_new_conversation(assistant),
        Action::ContinueInTerminal => continue_in_terminal(assistant, services),
        Action::SignIn => sign_in(assistant, services),
        Action::UpdateCli => update_cli(assistant, services),
        Action::CheckAgain => {
            services.agents.check_again(assistant.chat.agent);
            assistant.block = None;
        }
        Action::Resume => assistant.block = None,
        Action::UpdateAgent => update_agent(assistant, session),
        Action::AskOtherAgent(agent) => ask_other_agent(assistant, agent, services),
        Action::UseCliDefaultModel => {
            let models = listed_models(assistant.chat.agent, services);
            use_cli_default_model(assistant, &models);
        }
        Action::AskInNewConversation => ask_in_new_conversation(assistant),
        Action::OpenEarlierConversation => open_earlier_conversation(assistant, services),
        Action::DismissRestarted => assistant.resume.dismiss(),
        Action::Expand => {
            assistant.is_expanded = true;
            assistant.focus_composer = true;
        }
        Action::Collapse => assistant.is_expanded = false,
        Action::DropQuote => assistant.quote = None,
        Action::Access(mode) => access::switch(assistant, services, mode),
        Action::AnswerAsk(id, answer) => asks::answer(assistant, &id, answer),
        Action::AskAgainInAuto(turn) => access::ask_again_in_auto(assistant, services, turn),
        Action::ShowPrompt(shows) => assistant.shows_prompt = shows,
        Action::CopyChanges => changes::copy(assistant, services),
        Action::OpenCheckout => changes::open(assistant, services),
        Action::DiscardAndMove => changes::discard_and_move(assistant),
        Action::KeepCheckout => changes::keep(assistant),
        Action::DiscardOrphan => changes::discard_orphan(assistant),
    }
    queue::settle(assistant);
    assistant.save(services);
}

/// Stops the answer, asked at `now` (egui's clock): the grace for its end starts; Stop asked again
/// (Esc while it hangs) keeps the grace's first time. A question still waiting for its checkout or
/// session is dropped. The agent's open requests go at once, whatever the CLI sends afterwards.
pub(super) fn stop(assistant: &mut Assistant, now: f64) {
    asks::end_all(assistant);
    if assistant.runner.has_session() && assistant.pending.is_none() {
        assistant.runner.interrupt();
        assistant.is_stopping = true;
        assistant.grace.ask(now);
    } else {
        assistant.pending = None;
        assistant.move_to = None;
        transcript::stop(&mut assistant.chat);
    }
}

/// Asks the last, failed question again; an agent whose process ended starts again for it, as
/// Restart would start it.
pub(super) fn retry(assistant: &mut Assistant) {
    if let Some(turn) = assistant.chat.turns.last_mut() {
        turn.answer.clear();
        turn.steps.clear();
        turn.usage = None;
        turn.stall = None;
        turn.end = TurnEnd::Running;
        assistant.pending = Some(turn.prompt.clone());
        assistant.block = None;
    }
}

/// The models `agent`'s CLI listed, or none while they are not known.
fn listed_models(agent: AgentKind, services: &mut Services) -> Vec<ModelInfo> {
    match services.agents.models(agent, &services.background) {
        Some(Ok(models)) => models.to_vec(),
        Some(Err(_)) | None => Vec::new(),
    }
}

/// The conversation's model from the next start on; the chip offers no model while an answer
/// runs, so the next question starts the CLI on this one, resumed. An effort the new model does
/// not list (of `models`) goes.
pub(super) fn switch_model(assistant: &mut Assistant, choice: ModelChoice, models: &[ModelInfo]) {
    let listed = review_agent::model_efforts(assistant.chat.agent, &choice, models);
    let keeps = |effort: &String| listed.contains(effort);
    assistant.chat.effort = assistant.chat.effort.take().filter(keeps);
    assistant.chat.model = choice;
    end_session(assistant);
}

/// The conversation's effort from the next start on, `None` for the model's own; like a model,
/// it starts the CLI anew for the next question, resumed.
pub(super) fn switch_effort(assistant: &mut Assistant, effort: Option<String>) {
    assistant.chat.effort = effort;
    end_session(assistant);
}

/// Ends the CLI so that the next question starts it with the conversation's model, effort and the
/// access mode of the setting.
pub(crate) fn end_session(assistant: &mut Assistant) {
    assistant.runner.end();
    assistant.model_in_use = None;
    assistant.session_access = None;
}

/// The model was not available: the CLI's default answers, and the waiting question goes on.
pub(super) fn use_cli_default_model(assistant: &mut Assistant, models: &[ModelInfo]) {
    switch_model(assistant, ModelChoice::CliDefault, models);
    assistant.block = None;
}

/// The usage limit of this agent was reached: the waiting question ends failed here, and the
/// conversation with `agent` shows and asks it, with the same prompt and lines.
pub(super) fn ask_other_agent(
    assistant: &mut Assistant,
    agent: AgentKind,
    services: &mut Services,
) {
    let reason = assistant.block.as_ref().and_then(Block::message).map(str::to_owned);
    let Some(waiting) = waiting(assistant) else {
        return;
    };
    let message = reason.unwrap_or_else(|| format!("Asked {} instead.", cli_name(agent)));
    if let Some(turn) = transcript::running(&mut assistant.chat) {
        turn.stall = None;
        turn.end = TurnEnd::Failed(message);
    }
    assistant.pending = None;
    assistant.save(services);
    assistant.show_conversation(agent, services);
    ask_prompt(assistant, waiting);
}

/// The conversation is too long for the model: a new one starts, as "New conversation" does, and
/// asks the waiting question.
pub(super) fn ask_in_new_conversation(assistant: &mut Assistant) {
    let Some(waiting) = waiting(assistant) else {
        return;
    };
    new_conversation(assistant);
    ask_prompt(assistant, waiting);
}

/// Puts this agent's conversation away for Undo and starts an empty one; a running answer stops,
/// the checkout stays.
pub(super) fn new_conversation(assistant: &mut Assistant) {
    restart(assistant);
    let fresh = Chat {
        agent: assistant.chat.agent,
        model: assistant.chat.model.clone(),
        effort: assistant.chat.effort.clone(),
        head: assistant.checkout.as_ref().map(|checkout| checkout.head.clone()),
        ..Chat::default()
    };
    let mut old = std::mem::replace(&mut assistant.chat, fresh);
    if !old.turns.is_empty() {
        transcript::stop(&mut old);
        assistant.previous = Some(old);
    }
    assistant.chats.remove(assistant.chat.agent);
    assistant.resume.forget();
}

/// Brings back the conversation [`new_conversation`] put away; its session resumes with the next
/// question.
pub(super) fn undo_new_conversation(assistant: &mut Assistant) {
    let Some(old) = assistant.previous.take() else {
        return;
    };
    restart(assistant);
    assistant.chat = old;
    assistant.links.to_check = (0..assistant.chat.turns.len()).collect();
}

/// Ends the CLI and what waited for it, before another conversation shows: the agent's open
/// requests end unanswered on the conversation that made them, and the calls' details go.
fn restart(assistant: &mut Assistant) {
    asks::end_all(assistant);
    assistant.details.clear();
    assistant.shows_prompt = false;
    end_session(assistant);
    assistant.pending = None;
    assistant.move_to = None;
    assistant.block = None;
    assistant.stop_settled();
    assistant.resume.end_start();
    assistant.links = links::LinkedAnswers::default();
    assistant.mini.close();
}

/// "Update the agent": moves the checkout to the new head, then tells the agent.
fn update_agent(assistant: &mut Assistant, session: &PullRequestSession) {
    let (Some(detail), Some(old)) = (session.detail.ready(), assistant.chat.head.clone()) else {
        return;
    };
    if assistant.is_busy() {
        return;
    }
    let prompt = brief::update_note(&old, &detail.head_sha);
    let question = format!("Moved to the new commits ({})", short_sha(&detail.head_sha));
    transcript::begin(&mut assistant.chat, TurnKind::Update, &question, None, prompt.clone());
    assistant.move_to = Some(detail.head_sha.clone());
    assistant.pending = Some(prompt);
}

/// Runs `program` with `args` in a terminal that goes on with this conversation: in the checkout,
/// once there is one, which is first marked on the background as holding an agent's work. The
/// terminal does not wait for the marker: while the pull request is open, its repository copy is
/// held anyway.
fn go_on_in_terminal(
    assistant: &Assistant,
    services: &mut Services,
    program: &str,
    args: &[String],
) {
    let dir = checkout::dir(&services.paths, &assistant.key.repository_key, assistant.key.number);
    let dir = if dir.is_dir() {
        runner::mark_work(&services.background, &dir);
        dir
    } else {
        services.paths.cache_dir().to_path_buf()
    };
    agents::run_in_terminal(services, &dir, program, args);
}

/// The agent's CLI in a terminal: this conversation's session resumed, or a fresh one in the
/// checkout before the first answer.
pub(super) fn continue_in_terminal(assistant: &Assistant, services: &mut Services) {
    if assistant.terminal_block().is_some() {
        return;
    }
    let session_id = assistant.chat.session_id.as_deref();
    let (program, args) = review_agent::terminal_command(assistant.chat.agent, session_id);
    go_on_in_terminal(assistant, services, &program, &args);
}

/// The agent's CLI signs in, in a terminal in the cache folder.
pub(super) fn sign_in(assistant: &Assistant, services: &mut Services) {
    let (program, args) = review_agent::sign_in_command(assistant.chat.agent);
    agents::run_in_terminal(services, &agents::account_dir(&services.paths), &program, &args);
}

/// The agent's CLI updates itself, in a terminal in the cache folder; a CLI without its own update
/// command offers none.
fn update_cli(assistant: &Assistant, services: &mut Services) {
    let Some((program, args)) = review_agent::update_command(assistant.chat.agent) else {
        return;
    };
    agents::run_in_terminal(services, &agents::account_dir(&services.paths), &program, &args);
}

/// The conversation the CLI could not continue, resumed in a terminal in the checkout: it may
/// still open there, where the app's session could not.
fn open_earlier_conversation(assistant: &Assistant, services: &mut Services) {
    let Some(earlier) = assistant.resume.earlier() else {
        return;
    };
    let (program, args) = review_agent::terminal_command(assistant.chat.agent, Some(earlier));
    go_on_in_terminal(assistant, services, &program, &args);
}

/// The prompt for a question about quoted lines.
pub(crate) fn quoted_prompt(quote: &ChatQuote, question: &str) -> String {
    let side = if quote.is_old_side { "base" } else { "head" };
    let lines = if quote.start == quote.end {
        format!("line {}", quote.start)
    } else {
        format!("lines {}-{}", quote.start, quote.end)
    };
    format!(
        "About {}, {lines} of the {side} version:\n```\n{}\n```\n\n{question}",
        quote.path,
        quote.text.trim_end_matches('\n')
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quoted_question_names_the_lines_and_their_side() {
        let quote = ChatQuote {
            path: "Billing/InvoiceIssuer.cs".into(),
            start: 77,
            end: 78,
            is_old_side: false,
            text: "if (vat != VatStatus.Invalid)\n    return Treatment.ReverseCharge;\n".into(),
        };
        assert_eq!(
            quoted_prompt(&quote, "Why this change?"),
            "About Billing/InvoiceIssuer.cs, lines 77-78 of the head version:\n```\nif (vat != \
             VatStatus.Invalid)\n    return Treatment.ReverseCharge;\n```\n\nWhy this change?"
        );
    }
}
