//! The label filter's bar under the list header: one chip per label of the filter, in the label's
//! color with an x that drops it, and the button that clears them all. It shows only while the
//! filter names a label, the same on the overview and every repository's list, so a filter set on
//! one page never hides rows unseen on another. A row's label chip adds a label (`list_rows`,
//! `item`); every label must match (`list_rows::filter`).

use cv_base::theme::{self, icons, motion, style};
use cv_widgets::{badges, buttons, glyph, row};
use egui::{FontId, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use review_core::Label;

use super::list_rows::{CLEAR_LABELS, ListAction};
use super::toolbar::HEADER_ROW;

/// Between the x and the chip's right edge, and between the name and the x.
const CHIP_INSET: f32 = 8.0;
/// A chip of the bar: one line of small text with room above and below.
const CHIP_HEIGHT: f32 = 24.0;

/// The bar for `labels`; returns what a click asked for.
pub(crate) fn show(ui: &mut Ui, labels: &[Label]) -> Option<ListAction> {
    let palette = theme::palette(ui.ctx());
    let mut action = None;
    ui.horizontal_wrapped(|ui| {
        ui.set_min_height(HEADER_ROW);
        ui.spacing_mut().item_spacing = vec2(style::SPACE_S, style::SPACE_XS);
        let funnel = egui::RichText::new(icons::FUNNEL)
            .font(icons::rest_font(&palette, icons::SIZE))
            .color(palette.text_secondary);
        glyph::named(ui, funnel, "Label filter")
            .on_hover_text("Lists show pull requests with every one of these labels");
        for label in labels {
            if chip(ui, label) {
                action = Some(ListAction::ToggleLabel(label.clone()));
            }
        }
        if buttons::subtle(ui, icons::X, CLEAR_LABELS).clicked() {
            action = Some(ListAction::ClearLabels);
        }
    });
    action
}

/// One label of the filter: its name in its color and an x; true when clicked.
fn chip(ui: &mut Ui, label: &Label) -> bool {
    let palette = theme::palette(ui.ctx());
    let font = FontId::proportional(style::SMALL_SIZE);
    let name = ui.painter().layout_no_wrap(label.name.clone(), font, palette.text);
    let x_size = icons::SIZE_SMALL;
    let width = CHIP_INSET + name.size().x + CHIP_INSET + x_size + CHIP_INSET;
    let (rect, response) = ui.allocate_exact_size(vec2(width, CHIP_HEIGHT), Sense::click());
    let words = format!("Remove label filter {}", label.name);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &words));
    let painter = ui.painter();
    painter.rect_filled(rect, style::RADIUS_CHIP, badges::label_fill(label, &palette));
    let hover = row::hover_amount(ui, &response);
    let ring = motion::mix(palette.accent, palette.accent_text, hover);
    painter.rect_stroke(rect, style::RADIUS_CHIP, Stroke::new(1.5, ring), StrokeKind::Inside);
    let top = theme::fonts::optical_top(painter, &name, rect.center().y);
    painter.galley(pos2(rect.left() + CHIP_INSET, top), name, palette.text);
    let x_center = pos2(rect.right() - CHIP_INSET - x_size / 2.0, rect.center().y);
    let x_color = motion::mix(palette.text_secondary, palette.text, hover);
    painter.text(
        x_center,
        egui::Align2::CENTER_CENTER,
        icons::X,
        icons::rest_font(&palette, x_size),
        x_color,
    );
    cv_widgets::focus::ring(ui, &response, rect);
    response.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(words).clicked()
}
