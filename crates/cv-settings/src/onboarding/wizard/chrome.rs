//! The pieces every wizard step shares: the failed check's callout, the token store's message
//! and the step footer.

use cv_base::theme::{self, icons};
use cv_widgets::buttons;
use egui::{Align, Layout, Ui};

use super::{Failure, VaultCheck};
use crate::onboarding::parts;

/// What the user asked for to fix the token.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Fix {
    /// Check the same token again.
    Recheck,
    /// Back to the token step with an empty field.
    NewToken,
}

/// Why the check failed: the problem's title and fix over the error, else the error alone, with a
/// new token, a paste button when `offers_paste` (the token step leaves it out: its field is right
/// there) and a retry.
pub(super) fn failed_callout(
    ui: &mut Ui,
    failure: &Failure,
    fix_url: &str,
    offers_paste: bool,
) -> Option<Fix> {
    let (title, body) = match &failure.problem {
        Some(problem) => (problem.title.as_str(), format!("{}\n{}", problem.fix, failure.message)),
        None => ("The token could not be checked", failure.message.clone()),
    };
    let mut fix = None;
    parts::callout(ui, parts::Tone::Error, title, &body, |ui| {
        parts::open_button(ui, true, "Create a new token", fix_url);
        if offers_paste
            && buttons::secondary_icon(ui, icons::CLIPBOARD_TEXT, "Paste a new token").clicked()
        {
            fix = Some(Fix::NewToken);
        }
        if buttons::secondary_icon(ui, icons::ARROW_CLOCKWISE, "Try again").clicked() {
            fix = Some(Fix::Recheck);
        }
    });
    fix
}

/// Back on the left, the step's actions on the right.
pub(super) fn footer(ui: &mut Ui, back: Option<&mut bool>, add_actions: impl FnOnce(&mut Ui)) {
    ui.add_space(theme::style::SPACE_XL);
    parts::divider(ui);
    ui.add_space(theme::style::SPACE_M);
    ui.horizontal(|ui| {
        if let Some(back) = back
            && buttons::secondary_icon(ui, icons::ARROW_LEFT, "Back").clicked()
        {
            *back = true;
        }
        ui.with_layout(Layout::right_to_left(Align::Center), add_actions);
    });
}

/// What the user chose in the keyring message.
#[derive(Default)]
pub(super) struct VaultChoice {
    pub(super) wants_recheck: bool,
    pub(super) wants_tokenless_save: bool,
}

/// The token store's problem with its fix: the commands to copy, the setup guide, a new check
/// and, where a connection is about to be saved, saving it without the token.
pub(super) fn vault_message(
    ui: &mut Ui,
    vault: &VaultCheck,
    offers_tokenless_save: bool,
) -> VaultChoice {
    let mut choice = VaultChoice::default();
    let VaultCheck::Problem(problem) = vault else {
        return choice;
    };
    let body = if problem.commands.is_empty() {
        problem.fix.clone()
    } else {
        format!("{}\n\n{}", problem.fix, problem.commands.join("\n"))
    };
    parts::callout(ui, parts::Tone::Warning, &problem.title, &body, |ui| {
        parts::open_button(ui, false, "Open the setup guide", problem.help_url);
        if !problem.commands.is_empty()
            && buttons::secondary_icon(ui, icons::COPY, "Copy commands").clicked()
        {
            ui.ctx().copy_text(problem.commands.join("\n"));
        }
        if buttons::secondary_icon(ui, icons::ARROW_CLOCKWISE, "Check again").clicked() {
            choice.wants_recheck = true;
        }
        if offers_tokenless_save
            && buttons::secondary_icon(ui, icons::FLOPPY_DISK, "Save without the token").clicked()
        {
            choice.wants_tokenless_save = true;
        }
    });
    choice
}
