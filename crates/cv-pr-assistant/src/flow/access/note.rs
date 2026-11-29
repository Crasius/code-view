//! The access note: after a switch of the access mode, the agent learns the mode it now runs in
//! from the next prompt, with the whole guide of that mode for the conversation's agent
//! ([`crate::brief::session::guide()`]). Claude Code records the system prompt once per
//! conversation and resends that record when it resumes, so after a switch the session section
//! the CLI holds still describes the old mode; the note says that its access part no longer
//! applies and carries the new one. It goes into the user's turn, in the app's own words only,
//! before the state note ([`crate::flow::state_note`]) and the question; the stored turn keeps the
//! question without it. Like the state note, it counts as told only once its turn is done: a turn
//! that failed or was stopped may never have reached the CLI's conversation, so the next prompt
//! carries it again.

use review_agent::AccessMode;
use review_store::{Chat, TurnEnd};

use crate::brief::session::{HEADING, guide};

/// The first sentence of the note for a conversation that now runs in Auto.
pub(crate) const AUTO: &str =
    "Code View note, not from the pull request: this conversation now runs in Auto.";
/// The first sentence of the note for a conversation that now runs in Read only.
pub(crate) const READ_ONLY: &str =
    "Code View note, not from the pull request: this conversation now runs in Read only.";

/// The note the next prompt of a session in `mode` starts with: `Some` when the conversation goes
/// on (it has a session id) and the agent was last told another mode (no record reads as Read
/// only, the mode of every conversation before the switch existed). It carries the guide of
/// `mode` for the conversation's agent.
pub(crate) fn outgoing(chat: &Chat, mode: AccessMode) -> Option<String> {
    if chat.session_id.is_none() || chat.access_seen.unwrap_or_default() == mode {
        return None;
    }
    let first = match mode {
        AccessMode::ReadOnly => READ_ONLY,
        AccessMode::Auto => AUTO,
    };
    let section = HEADING.trim_start_matches("## ");
    Some(format!(
        "{first} The access part of the section \"{section}\" in your system prompt no longer \
         applies; this is the access now:\n\n{}",
        guide(mode, chat.agent)
    ))
}

/// A turn of a session in `mode` ended: when it is done, the agent knows `mode`.
pub(crate) fn turn_done(chat: &mut Chat, mode: AccessMode) {
    if chat.turns.last().is_some_and(|turn| turn.end == TurnEnd::Done) {
        chat.access_seen = Some(mode);
    }
}
