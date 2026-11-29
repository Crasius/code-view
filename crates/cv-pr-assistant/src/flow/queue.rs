//! One follow-up written while an answer runs. It waits in a row above the composer and goes out
//! by itself once the running answer is done; after a stopped or failed answer (or once another
//! conversation shows or another question goes out) it is kept in its row until "Send now", and no
//! later answer sends it. "Edit" puts it back into the composer, "Remove" drops it. The slot holds
//! one: a second follow-up waits in the composer.
//!
//! Like the composer's draft, the slot belongs to the page, not to an agent's conversation, and is
//! not stored. The mini chat queues nothing: its input waits while an answer runs.

use review_store::TurnEnd;

use crate::Assistant;
use crate::actions::{Question, ask_prompt};
use crate::flow::presets::Preset;

/// The queued follow-up, and whether it still waits for the running answer; once kept, only
/// "Send now" sends it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Queued {
    pub question: Question,
    pub waits: bool,
}

/// Why the queue takes nothing now, as the disabled "Queue" and the presets' entries say it.
pub(crate) const SLOT_TAKEN: &str = "One follow-up is queued already";

/// Whether a question asked now waits in the slot: an answer runs and the slot is free.
pub(crate) fn can_queue(assistant: &Assistant) -> bool {
    assistant.is_busy() && assistant.queued.is_none()
}

/// `question` waits for the running answer in the slot.
fn put(assistant: &mut Assistant, question: Question) {
    assistant.queued = Some(Queued { question, waits: true });
}

/// The composer's `text` with the attached lines becomes the queued follow-up, and the composer
/// empties. Returns whether it was queued: only while an answer runs and the slot is free.
pub(crate) fn queue(assistant: &mut Assistant, text: &str) -> bool {
    let text = text.trim();
    if text.is_empty() || !can_queue(assistant) {
        return false;
    }
    let quote = assistant.quote.take();
    put(assistant, Question::new(text, text, quote));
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
    let question = Question::new(preset.question, preset.prompt, assistant.quote.take());
    if is_busy {
        put(assistant, question);
    } else {
        ask_prompt(assistant, question);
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
    assistant.composer = queued.question.text;
    if queued.question.quote.is_some() {
        assistant.quote = queued.question.quote;
    }
    assistant.focus_composer = true;
}

/// "Send now": the follow-up kept after an answer that did not finish is asked.
pub(crate) fn send_now(assistant: &mut Assistant) {
    if assistant.is_busy() {
        return;
    }
    if let Some(queued) = assistant.queued.take() {
        ask_prompt(assistant, queued.question);
    }
}

/// The running turn just ended: done (not stopped, not failed, not blocked), the follow-up that
/// waited for it is asked at once; otherwise it stays for "Send now".
pub(crate) fn after_turn(assistant: &mut Assistant) {
    let is_done = assistant.chat.turns.last().is_some_and(|turn| turn.end == TurnEnd::Done);
    let waits = assistant.queued.as_ref().is_some_and(|queued| queued.waits);
    if is_done && waits && assistant.block.is_none() {
        send_now(assistant);
    }
}

/// The follow-up stops waiting for an answer: it is kept for "Send now".
pub(crate) fn keep(assistant: &mut Assistant) {
    if let Some(queued) = &mut assistant.queued {
        queued.waits = false;
    }
}

/// Once no answer runs, the follow-up is kept: the answer it waited for ended without sending it
/// (stopped, failed, or another conversation shows), and no later answer may send it.
pub(crate) fn settle(assistant: &mut Assistant) {
    if !assistant.is_busy() {
        keep(assistant);
    }
}

/// Whether the queued follow-up waits for the running answer (also one blocked until its fix), or
/// was kept and waits for "Send now".
pub(crate) fn waits_for_answer(assistant: &Assistant) -> bool {
    assistant.is_busy() && assistant.queued.as_ref().is_some_and(|queued| queued.waits)
}
