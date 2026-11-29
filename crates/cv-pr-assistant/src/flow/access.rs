//! The access mode a session starts in: Read only, or the CLI's own Auto. It is a setting, not a
//! part of the conversation; a switch applies from the next question on: a running answer goes on
//! in its mode, and the next prompt ends a session started in the other mode and resumes the
//! conversation in the new one ([`restart_if_switched`]), with the [`note`] that tells the agent.
//! A block that only Auto raises (the CLI did not report what it loaded) lets the waiting question
//! go on once the mode is Read only again, and a turn the agent could not finish in Read only can
//! be asked again in Auto.

pub(crate) mod note;

use cv_services::Services;
use review_agent::AccessMode;

use crate::{Assistant, Block, actions};

/// Before a prompt goes to the running session: a session started in another mode than `setting`
/// ends, as a model switch ends it, so that the prompt starts the CLI again in `setting`, resumed.
/// Returns whether it ended the session.
pub(crate) fn restart_if_switched(assistant: &mut Assistant, setting: AccessMode) -> bool {
    let is_switched = assistant.runner.has_session() && assistant.session_access != Some(setting);
    if is_switched {
        actions::end_session(assistant);
    }
    is_switched
}

/// Stores `mode` as the setting, saved only when it changed. Back in Read only after a
/// [`Block::ConfigNotReported`], the waiting question goes on, as "Try again" lets it.
pub(crate) fn switch(assistant: &mut Assistant, services: &mut Services, mode: AccessMode) {
    if services.settings.assistant.access != mode {
        services.settings.assistant.access = mode;
        services.save_settings();
    }
    let is_unblocked = matches!(assistant.block, Some(Block::ConfigNotReported { .. }));
    if mode == AccessMode::ReadOnly && is_unblocked {
        assistant.block = None;
    }
}

/// Switches to Auto and asks the question of the last turn, `turn`, again, as Retry does; a turn
/// that is not the last, or one still running, is left as it is.
pub(crate) fn ask_again_in_auto(assistant: &mut Assistant, services: &mut Services, turn: usize) {
    let is_last = turn + 1 == assistant.chat.turns.len();
    if !is_last || assistant.is_busy() {
        return;
    }
    switch(assistant, services, AccessMode::Auto);
    actions::retry(assistant);
}

#[cfg(test)]
mod tests;
