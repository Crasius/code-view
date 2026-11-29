//! The bottom of the card and the panel: the attached lines, the queued follow-up and the
//! composer. The composer is plain text: what the user types goes to the agent as written. Enter
//! asks, or queues while an answer runs ("Queue" beside Stop, [`crate::flow::queue`]); Shift+Enter
//! starts a new line; Esc stops the answer or collapses the panel. Its "Review presets" menu holds
//! the presets of [`crate::flow::presets`], which the empty conversation also lays out as buttons
//! ([`preset_buttons`]); a preset picked while an answer runs is queued like a typed follow-up.

use cv_base::theme::{self, icons, style};
use cv_widgets::{buttons, glyph, row};
use egui::{Event, Id, Key, KeyboardShortcut, Modifiers, RichText, TextEdit, Ui};

use crate::flow::presets;
use crate::flow::queue::{self, SLOT_TAKEN};
use crate::{Action, Assistant, turns};

/// The question being written grows up to this many lines, then scrolls inside the composer.
const INPUT_MAX_LINES: f32 = 8.0;
/// The menu at the composer that holds the presets.
const PRESETS_MENU: &str = "Review presets";

/// The attached lines, the queued follow-up and the composer.
pub(super) fn composer(ui: &mut Ui, assistant: &mut Assistant) -> Option<Action> {
    let attached = attached(ui, assistant);
    let queued = queued(ui, assistant);
    attached.or(queued).or(input(ui, assistant))
}

/// Whether a preset can go out now: asked when nothing runs, queued while the slot is free.
fn can_pick_preset(assistant: &Assistant) -> bool {
    !assistant.is_busy() || queue::can_queue(assistant)
}

/// The presets as a wrapped row of buttons, for the empty conversation. The buttons go straight
/// into the wrapping row: a child scope per button would not wrap and run past the column.
pub(super) fn preset_buttons(ui: &mut Ui, assistant: &Assistant) -> Option<Action> {
    let mut action = None;
    let is_enabled = can_pick_preset(assistant);
    ui.add_enabled_ui(is_enabled, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(style::SPACE_S, style::SPACE_S);
            for (index, preset) in presets::offered(assistant.quote.is_some()) {
                let button = buttons::secondary_icon(ui, preset.icon, preset.label);
                let button = button.on_hover_text(preset.question);
                if button.on_disabled_hover_text(SLOT_TAKEN).clicked() {
                    action = Some(Action::AskPreset(index));
                }
            }
        });
    });
    action
}

/// The icon button that opens the presets' menu: those `offered` with or without attached lines,
/// enabled while one can go out.
fn presets_menu(ui: &mut Ui, has_quote: bool, is_enabled: bool) -> Option<Action> {
    let button = buttons::icon(ui, icons::LIST_CHECKS, PRESETS_MENU);
    let mut action = None;
    egui::Popup::menu(&button).show(|ui| {
        ui.set_min_width(220.0);
        for (index, preset) in presets::offered(has_quote) {
            let item = ui.add_enabled_ui(is_enabled, |ui| {
                buttons::menu_item(ui, preset.icon, preset.label, None, None)
            });
            if item.inner.on_disabled_hover_text(SLOT_TAKEN).clicked() {
                action = Some(Action::AskPreset(index));
            }
        }
    });
    action
}

/// The lines the next question is about, with the button that drops them.
fn attached(ui: &mut Ui, assistant: &Assistant) -> Option<Action> {
    let quote = assistant.quote.as_ref()?;
    let palette = theme::palette(ui.ctx());
    let mut action = None;
    let text = format!("{}, {} attached", quote.path, turns::lines(quote));
    turns::bubble(ui, "Attached lines", |ui| {
        row::with_trailing_block(
            ui,
            |ui| {
                if buttons::icon(ui, icons::X, "Remove the attached lines").clicked() {
                    action = Some(Action::DropQuote);
                }
            },
            |ui| {
                let look = |text: &str| RichText::new(text).color(palette.text_secondary);
                glyph::truncated(ui, look(icons::QUOTES), look(&text));
            },
        );
    });
    ui.add_space(style::SPACE_S);
    action
}

/// The queued follow-up: its question on one line, when it goes out, and its buttons. While the
/// answer it waits for runs: "Edit" (with the composer empty) and "Remove"; after an answer that
/// did not finish, "Send now" too.
fn queued(ui: &mut Ui, assistant: &Assistant) -> Option<Action> {
    let queued = assistant.queued.as_ref()?;
    let palette = theme::palette(ui.ctx());
    let waits = queue::waits_for_answer(assistant);
    let can_edit = assistant.composer.trim().is_empty();
    // While an answer runs the slot is taken by this follow-up, so the text can only be cleared.
    let edit_blocked = if assistant.is_busy() {
        "Clear the question you are writing first"
    } else {
        "Send or clear the question you are writing first"
    };
    let mut action = None;
    turns::bubble(ui, "Queued follow-up", |ui| {
        row::with_trailing_block(
            ui,
            |ui| {
                if buttons::icon(ui, icons::X, "Remove").clicked() {
                    action = Some(Action::RemoveQueued);
                }
                let edit = ui
                    .add_enabled_ui(can_edit, |ui| buttons::icon(ui, icons::PENCIL_SIMPLE, "Edit"));
                if edit.inner.on_disabled_hover_text(edit_blocked).clicked() {
                    action = Some(Action::EditQueued);
                }
                if !waits
                    && buttons::secondary_icon(ui, icons::PAPER_PLANE_RIGHT, "Send now").clicked()
                {
                    action = Some(Action::SendQueued);
                }
            },
            |ui| {
                let question = RichText::new(&queued.question.text).color(palette.text);
                ui.add(egui::Label::new(question).truncate());
                let note = if waits {
                    "Sends when the answer is done"
                } else {
                    "Not sent: the answer did not finish"
                };
                let note =
                    RichText::new(note).size(style::SMALL_SIZE).color(palette.text_secondary);
                ui.add(egui::Label::new(note).wrap());
            },
        );
    });
    ui.add_space(style::SPACE_S);
    action
}

/// The question being written, as plain text, with Ask at its right end, or Stop while the agent
/// answers ("Queue" beside it while there is text), and the presets' menu. Enter asks or queues,
/// Shift+Enter starts a new line, Esc stops the answer or collapses the panel.
fn input(ui: &mut Ui, assistant: &mut Assistant) -> Option<Action> {
    let palette = theme::palette(ui.ctx());
    let id = Id::unique(("assistant_composer", &assistant.key));
    let is_busy = assistant.is_busy();
    let has_text = !assistant.composer.trim().is_empty();
    let can_queue = queue::can_queue(assistant);
    let (has_quote, can_pick) = (assistant.quote.is_some(), can_pick_preset(assistant));
    let action = keys(ui, assistant, id);
    let hint = if assistant.chat.turns.is_empty() {
        "Ask anything about this pull request"
    } else {
        "Follow up…"
    };
    let is_stopping = assistant.is_stopping;
    let grab_focus = std::mem::take(&mut assistant.focus_composer);
    let mut picked = None;
    let margin = egui::Margin::same(style::SPACE_S as i8);
    let frame = egui::Frame::new().fill(palette.surface).corner_radius(style::RADIUS_CARD);
    let shown = frame.inner_margin(margin).show(ui, |ui| {
        row::with_trailing_block(
            ui,
            |ui| {
                let pressed = if is_busy {
                    let stop = buttons::secondary_busy(ui, icons::SQUARE, "Stop", is_stopping);
                    let stop = stop.on_hover_text("Stop the answer (Esc)");
                    let queue = has_text && queue_button(ui, can_queue);
                    if stop.clicked() && !is_stopping {
                        Some(Pressed::Stop)
                    } else {
                        queue.then_some(Pressed::Queue)
                    }
                } else {
                    let ask = ui.add_enabled_ui(has_text, |ui| {
                        buttons::primary_busy(ui, icons::PAPER_PLANE_RIGHT, "Ask", false)
                    });
                    let ask =
                        ask.inner.on_hover_text("Ask (Enter). Shift+Enter starts a new line.");
                    ask.clicked().then_some(Pressed::Ask)
                };
                picked = presets_menu(ui, has_quote, can_pick);
                pressed
            },
            |ui| question_field(ui, &mut assistant.composer, id, hint, grab_focus),
        )
        .0
    });
    let border = if ui.memory(|memory| memory.has_focus(id)) {
        egui::Stroke::new(2.0, palette.accent)
    } else {
        egui::Stroke::new(1.0, palette.border_strong)
    };
    let rect = shown.response.rect;
    ui.painter().rect_stroke(rect, style::RADIUS_CARD, border, egui::StrokeKind::Inside);
    ui.interact(rect, id.with("frame"), egui::Sense::hover())
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Group, true, "Question composer"));
    let pressed = shown.inner.map(|pressed| match pressed {
        Pressed::Ask => Action::Ask(assistant.composer.clone()),
        Pressed::Queue => Action::Queue(assistant.composer.clone()),
        Pressed::Stop => Action::Stop,
    });
    action.or(picked).or(pressed)
}

/// "Queue" beside Stop: disabled with its reason while a follow-up waits already. Whether it was
/// clicked.
fn queue_button(ui: &mut Ui, can_queue: bool) -> bool {
    let queue =
        ui.add_enabled_ui(can_queue, |ui| buttons::secondary_icon(ui, icons::CLOCK, "Queue"));
    let queue = if can_queue {
        queue.inner.on_hover_text("Send when the answer is done (Enter)")
    } else {
        queue.inner.on_disabled_hover_text(SLOT_TAKEN)
    };
    queue.clicked()
}

/// The text field of the composer, growing up to [`INPUT_MAX_LINES`] before it scrolls.
fn question_field(ui: &mut Ui, composer: &mut String, id: Id, hint: &str, grab_focus: bool) {
    egui::ScrollArea::vertical()
        .id_salt("assistant_composer_scroll")
        .max_height(INPUT_MAX_LINES * ui.text_style_height(&egui::TextStyle::Body) + 8.0)
        .auto_shrink([false, true])
        .stick_to_bottom(true)
        .show(ui, |ui| {
            let edit = TextEdit::multiline(composer)
                .id(id)
                .hint_text(hint)
                .desired_rows(1)
                .desired_width(f32::INFINITY)
                .frame(egui::Frame::NONE.inner_margin(egui::Margin::same(4)))
                .return_key(KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter));
            let response = ui.add(edit);
            if grab_focus {
                response.request_focus();
            }
        });
}

/// The composer's button that was clicked.
enum Pressed {
    Ask,
    Queue,
    Stop,
}

/// What Enter and Esc in the focused input `id` ask for: the question (queued while an answer
/// runs), or stopping the answer or collapsing the panel. Esc also leaves the input.
fn keys(ui: &Ui, assistant: &Assistant, id: Id) -> Option<Action> {
    if !ui.memory(|memory| memory.has_focus(id)) {
        return None;
    }
    let (send, escape) = take_keys(ui);
    if escape {
        ui.memory_mut(|memory| memory.surrender_focus(id));
        return if assistant.is_busy() {
            Some(Action::Stop)
        } else {
            assistant.is_expanded.then_some(Action::Collapse)
        };
    }
    let has_text = !assistant.composer.trim().is_empty();
    if !send || !has_text {
        return None;
    }
    let text = assistant.composer.clone();
    if assistant.is_busy() {
        queue::can_queue(assistant).then_some(Action::Queue(text))
    } else {
        Some(Action::Ask(text))
    }
}

/// Takes Enter (alone or with Ctrl or Cmd, not with Shift) and Esc out of this frame's input before
/// the text edit sees them: whether to ask, whether to stop or leave.
fn take_keys(ui: &Ui) -> (bool, bool) {
    let (mut send, mut escape) = (false, false);
    ui.input_mut(|input| {
        input.events.retain(|event| match event {
            Event::Key { key: Key::Enter, pressed: true, modifiers, .. }
                if !modifiers.shift && !modifiers.alt =>
            {
                send = true;
                false
            }
            Event::Key { key: Key::Escape, pressed: true, .. } => {
                escape = true;
                false
            }
            _ => true,
        });
    });
    (send, escape)
}
