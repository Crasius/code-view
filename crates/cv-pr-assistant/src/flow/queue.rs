//! One follow-up written while an answer runs. It waits in a row above the composer and goes out
//! by itself once the running answer is done; after a stopped or failed answer (or once another
//! conversation shows) it stays in its row until "Send now". "Edit" puts it back into the
//! composer, "Remove" drops it. The slot holds one: a second follow-up waits in the composer.
//!
//! Like the composer's draft, the slot belongs to the page, not to an agent's conversation, and is
//! not stored. The mini chat queues nothing: its input waits while an answer runs.

use review_store::{ChatQuote, TurnEnd};

use crate::Assistant;
use crate::actions::{ask_prompt, quoted_prompt};
use crate::flow::presets::Preset;

/// The queued follow-up: the question as shown, the prompt that is sent and its attached lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Queued {
    pub question: String,
    pub prompt: String,
    pub quote: Option<ChatQuote>,
}

/// Why the queue takes nothing now, as the disabled "Queue" and the presets' entries say it.
pub(crate) const SLOT_TAKEN: &str = "One follow-up is queued already";

/// Whether a question asked now waits in the slot: an answer runs and the slot is free.
pub(crate) fn can_queue(assistant: &Assistant) -> bool {
    assistant.is_busy() && assistant.queued.is_none()
}

/// The composer's `text` with the attached lines becomes the queued follow-up, and the composer
/// empties. Returns whether it was queued: only while an answer runs and the slot is free.
pub(crate) fn queue(assistant: &mut Assistant, text: &str) -> bool {
    let question = text.trim();
    if question.is_empty() || !can_queue(assistant) {
        return false;
    }
    let quote = assistant.quote.take();
    let prompt = match &quote {
        Some(quote) => quoted_prompt(quote, question),
        None => question.to_owned(),
    };
    assistant.queued = Some(Queued { question: question.to_owned(), prompt, quote });
    assistant.composer.clear();
    true
}

/// `preset` with the attached lines, asked now, or queued while an answer runs; nothing while the
/// slot is taken or the preset needs lines that are not attached.
pub(crate) fn ask_preset(assistant: &mut Assistant, preset: &Preset) {
    let is_busy = assistant.is_busy();
    let has_room = !is_busy || assistant.queued.is_none();
    if !has_room || (preset.needs_quote && assistant.quote.is_none()) {
        return;
    }
    let quote = assistant.quote.take();
    let prompt = match &quote {
        Some(quote) => quoted_prompt(quote, preset.prompt),
        None => preset.prompt.to_owned(),
    };
    if is_busy {
        assistant.queued = Some(Queued { question: preset.question.to_owned(), prompt, quote });
    } else {
        ask_prompt(assistant, preset.question, prompt, quote);
    }
}

/// "Edit": the queued question and its lines go back into the empty composer.
pub(crate) fn edit(assistant: &mut Assistant) {
    if !assistant.composer.trim().is_empty() {
        return;
    }
    let Some(queued) = assistant.queued.take() else {
        return;
    };
    assistant.composer = queued.question;
    if queued.quote.is_some() {
        assistant.quote = queued.quote;
    }
    assistant.focus_composer = true;
}

/// "Send now": the follow-up kept after an answer that did not finish is asked.
pub(crate) fn send_now(assistant: &mut Assistant) {
    if assistant.is_busy() {
        return;
    }
    if let Some(queued) = assistant.queued.take() {
        ask_prompt(assistant, &queued.question, queued.prompt, queued.quote);
    }
}

/// The running turn just ended: done (not stopped, not failed, not blocked), the follow-up is
/// asked at once; otherwise it stays for "Send now".
pub(crate) fn after_turn(assistant: &mut Assistant) {
    let is_done = assistant.chat.turns.last().is_some_and(|turn| turn.end == TurnEnd::Done);
    if is_done && assistant.block.is_none() {
        send_now(assistant);
    }
}

/// Whether the queued follow-up waits for the running answer (also one blocked until its fix), or
/// was kept after one that did not finish and waits for "Send now".
pub(crate) fn waits_for_answer(assistant: &Assistant) -> bool {
    assistant.is_busy()
}
