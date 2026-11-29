//! An agent's changes in the checkout are the user's. When a question would move a checkout that
//! holds changes, or one that lost its repository copy while marked as holding the agent's work,
//! the checkout stays as it is and a block asks ([`crate::checkout`]). Its buttons:
//!
//! - "Copy changes as a patch" builds the patch on the background and puts it on the clipboard.
//! - "Open folder" shows the checkout in the file manager.
//! - "Discard and move" throws the changes away and moves the checkout; the question goes on.
//! - "Not now" keeps the checkout and its changes where they are: the question goes on there, and
//!   a move to new commits is forgotten, so "Update the agent" offers it again.
//! - "Discard and start over" removes a checkout without its repository copy and checks it out
//!   again.
//!
//! Each choice clears the block and sets what the next checkout does with the changes
//! ([`OnChanges`]); a choice that no question takes up before it ends is forgotten
//! ([`super::drive::advance`]).

use std::path::PathBuf;

use cv_services::Services;
use review_store::{AppPaths, TurnKind};

use crate::checkout::{self, OnChanges};
use crate::{Assistant, transcript};

/// The checkout folder of this conversation's pull request.
pub(crate) fn checkout_dir(assistant: &Assistant, paths: &AppPaths) -> PathBuf {
    checkout::dir(paths, &assistant.key.repository_key, assistant.key.number)
}

/// "Copy changes as a patch": the patch arrives as `RunnerEvent::PatchReady`.
pub(crate) fn copy(assistant: &mut Assistant, services: &Services) {
    let dir = checkout_dir(assistant, &services.paths);
    assistant.runner.copy_changes(&services.background, dir);
}

/// "Open folder": the checkout in the file manager.
pub(crate) fn open(assistant: &Assistant, services: &mut Services) {
    let dir = checkout_dir(assistant, &services.paths);
    services.toasts.open_folder(&services.background.ctx(), &dir);
}

/// "Discard and move" and "Discard and start over": the next checkout throws the changes away
/// (a tree without its repository copy goes whole) and moves; the waiting question goes on after
/// it.
pub(crate) fn discard(assistant: &mut Assistant) {
    assistant.on_changes = OnChanges::Discard;
    assistant.block = None;
}

/// "Not now": the checkout stays at its commit with its changes, and the waiting question goes
/// on there. A move to new commits is forgotten; the turn that would have told the agent about
/// it ends stopped, since nothing moved.
pub(crate) fn keep(assistant: &mut Assistant) {
    assistant.on_changes = OnChanges::Keep;
    assistant.block = None;
    if assistant.move_to.take().is_some()
        && transcript::running(&mut assistant.chat)
            .is_some_and(|turn| turn.kind == TurnKind::Update)
    {
        assistant.pending = None;
        transcript::stop(&mut assistant.chat);
    }
}
