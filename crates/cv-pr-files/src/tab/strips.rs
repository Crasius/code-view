//! The strips above a text diff: what a whitespace-only change changed, with the switch that hides
//! such changes, and the quiet line for a connection whose comments on diff lines need the password
//! it lacks (GitBucket's web pages), which leads to the password field. Its "Not now" (an x)
//! hides it for every pull request of that connection until the app restarts, so it never nags.
//!
//! Bound: one flag per dismissed connection id in egui's temporary memory, none at idle.

use egui::{Id, Label, RichText, Sense, Ui, vec2};
use review_core::Credential;
use review_git::FileDiff;

use super::choices::toggle_ignore_whitespace;
use cv_base::theme::{self, icons, style};
use cv_pr_diff::whitespace_notice;
use cv_pr_session::session::PullRequestSession;
use cv_runtime::intents;
use cv_services::Services;
use cv_widgets::{buttons, glyph};

/// One line of text and the actions, as the whitespace banner: the diff below never moves.
const BANNER_HEIGHT: f32 = 32.0;

const TEXT: &str = "Line comments need your GitBucket password.";
const ADD_LABEL: &str = "Add password";
const LATER_LABEL: &str = "Not now";

/// The strips `diff` calls for, each acting on its own click.
pub(crate) fn show(
    ui: &mut Ui,
    session: &PullRequestSession,
    services: &mut Services,
    diff: &FileDiff,
) {
    if let Some(summary) = diff.whitespace()
        && whitespace_notice::banner(ui, summary, services.settings.ignore_whitespace)
    {
        toggle_ignore_whitespace(services);
    }
    let connection_id = &session.key.connection_id;
    if session.lines_need_password() && password(ui, connection_id) {
        intents::request_credential_fix(ui.ctx(), connection_id, Credential::Password);
    }
}

fn dismissed_id(connection_id: &str) -> Id {
    Id::unique(("password_hint_dismissed", connection_id))
}

/// The password strip, unless it was dismissed for `connection_id` in this run: `true` when "Add
/// password" was clicked.
fn password(ui: &mut Ui, connection_id: &str) -> bool {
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
                    // Icon only: the sentence keeps its room in the smallest window.
                    if buttons::icon(ui, icons::X, LATER_LABEL).clicked() {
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
