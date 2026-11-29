//! The access mode a session starts in: Read only, or the CLI's own Auto. It is a setting, not a
//! part of the conversation; a switch applies from the next session on. A block that only Auto
//! raises (the CLI did not report what it loaded) lets the waiting question go on once the mode is
//! Read only again, and a turn the agent could not finish in Read only can be asked again in Auto.

use cv_services::Services;
use review_agent::AccessMode;

use crate::{Assistant, Block, actions};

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
