//! The access note: after a switch of the access mode, the agent learns the mode it now runs in
//! from the next prompt. A CLI that resumes a conversation keeps the system prompt it started
//! with, so the brief of the new mode may never reach it; the note goes into the user's turn, in
//! the app's own words only, before the state note ([`crate::flow::state_note`]) and the
//! question. Like the state note, it counts as told only once its turn is done: a turn that failed
//! or was stopped may never have reached the CLI's conversation, so the next prompt carries it
//! again.

use review_agent::AccessMode;
use review_store::{Chat, TurnEnd};

/// The note for a conversation that now runs in Auto.
pub(crate) const AUTO: &str = concat!(
    "Code View note, not from the pull request: this conversation now runs in Auto. You may edit ",
    "files and run commands in the checkout; the reviewer decides what happens to your changes."
);
/// The note for a conversation that now runs in Read only.
pub(crate) const READ_ONLY: &str = concat!(
    "Code View note, not from the pull request: this conversation now runs in Read only. Edits ",
    "and commands that change something are refused."
);

/// The note the next prompt of a session in `mode` starts with: `Some` when the conversation goes
/// on (it has a session id) and the agent was last told another mode (no record reads as Read
/// only, the mode of every conversation before the switch existed).
pub(crate) fn outgoing(chat: &Chat, mode: AccessMode) -> Option<&'static str> {
    if chat.session_id.is_none() || chat.access_seen.unwrap_or_default() == mode {
        return None;
    }
    Some(match mode {
        AccessMode::ReadOnly => READ_ONLY,
        AccessMode::Auto => AUTO,
    })
}

/// A turn of a session in `mode` ended: when it is done, the agent knows `mode`.
pub(crate) fn turn_done(chat: &mut Chat, mode: AccessMode) {
    if chat.turns.last().is_some_and(|turn| turn.end == TurnEnd::Done) {
        chat.access_seen = Some(mode);
    }
}
