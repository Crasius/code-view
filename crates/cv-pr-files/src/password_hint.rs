//! The quiet strip above a diff on a connection whose comments on diff lines need the password it
//! lacks (GitBucket's web pages): it says so and leads to the password field. "Not now" hides it
//! for every pull request of that connection until the app restarts, so it never nags.
//!
//! Bound: one flag per dismissed connection id in egui's temporary memory, none at idle.

use egui::{Id, Label, RichText, Sense, Ui, vec2};

use cv_base::theme::{self, icons, style};
use cv_widgets::{buttons, glyph};

/// One line of text and the actions, as the whitespace banner: the diff below never moves.
const BANNER_HEIGHT: f32 = 32.0;

pub(crate) const TEXT: &str = "Add your GitBucket password to comment on lines.";
pub(crate) const ADD_LABEL: &str = "Add password";
pub(crate) const LATER_LABEL: &str = "Not now";

fn dismissed_id(connection_id: &str) -> Id {
    Id::unique(("password_hint_dismissed", connection_id))
}

/// The strip, unless it was dismissed for `connection_id` in this run: `true` when "Add password"
/// was clicked.
pub(crate) fn show(ui: &mut Ui, connection_id: &str) -> bool {
    let dismissed = dismissed_id(connection_id);
    if ui.ctx().data(|data| data.get_temp::<bool>(dismissed).unwrap_or(false)) {
        return false;
    }
    let palette = theme::palette(ui.ctx());
    let mut add = false;
    egui::Frame::new()
        .fill(palette.surface_subtle)
        .stroke(egui::Stroke::NONE)
        .inner_margin(egui::Margin::symmetric(12, 0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), BANNER_HEIGHT),
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    if buttons::subtle(ui, icons::X, LATER_LABEL)
                        .on_hover_text("Hide this until Code View restarts")
                        .clicked()
                    {
                        ui.ctx().data_mut(|data| data.insert_temp(dismissed, true));
                    }
                    if buttons::subtle(ui, icons::KEY, ADD_LABEL)
                        .on_hover_text("Open the connection's sign-in step at the password")
                        .clicked()
                    {
                        add = true;
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        glyph::decorative(
                            ui,
                            RichText::new(icons::INFO)
                                .font(icons::state_font(&palette, icons::SIZE_SMALL, false))
                                .color(palette.text_secondary),
                        );
                        let response = ui.add(
                            Label::new(
                                RichText::new(TEXT).color(palette.text).size(style::BODY_SIZE),
                            )
                            .truncate()
                            .sense(Sense::hover()),
                        );
                        response.widget_info(|| {
                            egui::WidgetInfo::labeled(egui::Role::Label, true, TEXT)
                        });
                    });
                },
            );
        });
    add
}
