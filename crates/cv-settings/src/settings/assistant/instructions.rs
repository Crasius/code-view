//! Settings → Assistant → Instructions for the agent: the text a new conversation's system prompt
//! starts with, in a field in the code font, as tall as its text: at least [`FIELD_ROWS`] lines,
//! and past [`FIELD_MAX_LINES`] it scrolls inside itself, wherever it sits in the page. Each
//! change goes into the settings in memory at once, so a conversation started from another page
//! takes the text even when the field was never left;
//! the settings file is written when the field loses the focus and after [`QUIET_SECS`] without
//! typing, never per key; the app writes the settings once more as the window closes, so text
//! typed into the focused field survives the close. The field's own text lives in egui memory,
//! seeded from the settings, so it keeps what the user typed (trailing whitespace too) while the
//! settings hold the stored form.
//! A text equal to the default stores nothing (the default follows the app), an empty one stores
//! the choice of none. Under the field: whether the default, an edited or an empty text is in use,
//! "Reset to default", and where an open conversation's prompt shows. Conversations already open
//! keep theirs.

use std::time::Duration;

use cv_base::theme::{self, style};
use cv_services::Services;
use cv_widgets::{buttons, row};
use egui::{Align, Id, RichText, TextEdit, Ui};
use review_store::{DEFAULT_INSTRUCTIONS, InstructionsKind, MAX_INSTRUCTIONS_CHARS};

use super::rows::INSTRUCTIONS_LABEL;

/// The field's least height, in lines of the code font.
const FIELD_ROWS: usize = 12;
/// Longer text than this many lines scrolls inside the field instead of pushing the page down
/// (our own number): 18 lines, about 300 points, leave the row's label and the line under the
/// field in view together in a 960 × 540 window, the smallest the layout audit inspects.
const FIELD_MAX_LINES: f32 = 18.0;
/// Seconds without typing after which the text is saved while the field keeps the focus; our own
/// number.
const QUIET_SECS: f64 = 1.0;
const RESET: &str = "Reset to default";
const RESET_HINT: &str = "Replaces your text with Code View's default instructions";
const RESET_DISABLED_HINT: &str = "This is the default text";
const APPLIES: &str = concat!(
    "Applies to new conversations. An open conversation keeps the instructions it started with; ",
    "its chip menu shows the prompt."
);

/// The text in the field and when it was last typed into, while the settings file does not hold
/// it yet.
#[derive(Clone, Default)]
struct Draft {
    text: String,
    unsaved_since: Option<f64>,
}

/// The line under the field for the instructions in use.
fn state_text(kind: InstructionsKind) -> &'static str {
    match kind {
        InstructionsKind::Default => "Default text",
        InstructionsKind::Edited => "Edited",
        InstructionsKind::Empty => "Empty: the agent gets only what Code View adds",
    }
}

/// The field, its state with "Reset to default", and the line on open conversations; true when
/// the settings are to be saved.
pub(super) fn control(ui: &mut Ui, services: &mut Services) -> bool {
    let palette = theme::palette(ui.ctx());
    let id = Id::unique("settings_assistant_instructions");
    let now = services.now();
    let settings = &mut services.settings.assistant;
    let mut draft = ui
        .data_mut(|data| data.remove_temp::<Draft>(id))
        .unwrap_or_else(|| Draft { text: settings.instructions().to_owned(), unsaved_since: None });
    let font = theme::fonts::code_font(style::BODY_SIZE);
    // The page around the field scrolls too, so egui would size the field's own scroll area by
    // the height left below the field's place in the page's view, down to its least of 64 points
    // for a field below the view's first screen. The cap as the least height keeps the field as
    // tall as its text up to the cap wherever it sits; only longer text scrolls inside it.
    let cap = ui.fonts_mut(|fonts| fonts.row_height(&font)) * FIELD_MAX_LINES + style::SPACE_S;
    let output = egui::ScrollArea::vertical()
        .id_salt(id.with("scroll"))
        .max_height(cap)
        .min_scrolled_height(cap)
        .show(ui, |ui| {
            ui.add(
                TextEdit::multiline(&mut draft.text)
                    .id(id.with("field"))
                    .font(font)
                    .desired_rows(FIELD_ROWS)
                    .desired_width(f32::INFINITY)
                    .char_limit(MAX_INSTRUCTIONS_CHARS),
            )
        });
    let field = output.inner;
    let is_enabled = ui.is_enabled();
    field.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::MultilineTextInput, is_enabled, INSTRUCTIONS_LABEL)
    });
    if field.changed() {
        // The field's own scroll area keeps the caret inside the part it shows; the page brings
        // that part into its view, so the caret stays on screen while the field grows.
        ui.scroll_to_rect(output.inner_rect, None);
        settings.set_instructions(&draft.text);
        draft.unsaved_since = Some(now);
    }
    let mut changed = false;
    if let Some(since) = draft.unsaved_since {
        let rest = QUIET_SECS - (now - since);
        if field.lost_focus() || rest <= 0.0 {
            draft.unsaved_since = None;
            changed = true;
        } else {
            ui.ctx().request_repaint_after(Duration::from_secs_f64(rest));
        }
    }
    // Left alone, the field shows what is stored: the default again after an equal text, or a
    // text cut to the limit.
    if draft.unsaved_since.is_none() && !field.has_focus() && draft.text != settings.instructions()
    {
        settings.instructions().clone_into(&mut draft.text);
    }

    ui.add_space(style::SPACE_S);
    let kind = settings.instructions_kind();
    let is_reset = ui
        .horizontal(|ui| {
            row::with_trailing(
                ui,
                Align::Center,
                |ui| {
                    ui.add_enabled_ui(kind != InstructionsKind::Default, |ui| {
                        buttons::text_link(ui, RESET, RESET_HINT)
                    })
                    .inner
                    .on_disabled_hover_text(RESET_DISABLED_HINT)
                    .clicked()
                },
                |ui| ui.label(RichText::new(state_text(kind)).color(palette.text_secondary)),
            )
            .0
        })
        .inner;
    if is_reset {
        settings.instructions = None;
        draft = Draft { text: DEFAULT_INSTRUCTIONS.to_owned(), unsaved_since: None };
        changed = true;
    }
    ui.add_space(style::SPACE_S);
    ui.add(egui::Label::new(RichText::new(APPLIES).color(palette.text_secondary)).wrap());
    ui.data_mut(|data| data.insert_temp(id, draft));
    changed
}

#[cfg(test)]
mod tests {
    use review_store::InstructionsKind;

    use super::state_text;

    #[test]
    fn the_state_names_where_the_instructions_come_from() {
        assert_eq!(state_text(InstructionsKind::Default), "Default text");
        assert_eq!(state_text(InstructionsKind::Edited), "Edited");
        assert_eq!(
            state_text(InstructionsKind::Empty),
            "Empty: the agent gets only what Code View adds"
        );
    }
}
