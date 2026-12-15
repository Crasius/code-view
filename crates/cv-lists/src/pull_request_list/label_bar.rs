//! The label filter's bar under the list header: one chip per label of the filter, in the label's
//! color with an x that drops it, and the button that clears them all. It shows only while the
//! filter names a label, the same on the overview and every repository's list, so a filter set on
//! one page never hides rows unseen on another. A row's label chip adds a label (`list_rows`,
//! `item`); every label must match (`list_rows::filter`).

use cv_base::theme::{self, icons, motion, style};
use cv_widgets::buttons::{self, SUBTLE_HEIGHT};
use cv_widgets::{badges, row};
use egui::{Align2, FontId, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use review_core::Label;

use super::list_rows::{CLEAR_LABELS, ListAction};
use super::toolbar::HEADER_ROW;

/// Between the x and the chip's right edge, and between the name and the x.
const CHIP_INSET: f32 = 8.0;
/// Every item of the bar is as tall as the clear button beside the chips, so all of them share
/// one middle: items of other heights sit at other heights in a wrapping row.
const ITEM_HEIGHT: f32 = SUBTLE_HEIGHT;

/// Above and below the bar's items: a bar of one row is [`HEADER_ROW`] tall, the header's own.
const BAR_INSET: f32 = (HEADER_ROW - ITEM_HEIGHT) / 2.0;

/// The bar for `labels`; returns what a click asked for. Its items wrap to further rows when the
/// labels outgrow the width.
pub(crate) fn show(ui: &mut Ui, labels: &[Label]) -> Option<ListAction> {
    let mut action = None;
    // The insets alone set the room above and below, not the item spacing around them.
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.add_space(BAR_INSET);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().interact_size.y = ITEM_HEIGHT;
            ui.spacing_mut().item_spacing = vec2(style::SPACE_S, style::SPACE_S);
            funnel(ui);
            for label in labels {
                if chip(ui, label) {
                    action = Some(ListAction::ToggleLabel(label.clone()));
                }
            }
            if buttons::subtle(ui, icons::X, CLEAR_LABELS).clicked() {
                action = Some(ListAction::ClearLabels);
            }
        });
        ui.add_space(BAR_INSET);
    });
    action
}

/// The funnel that leads the bar: its glyph's width, on the bar's left edge, the items' height.
fn funnel(ui: &mut Ui) {
    let palette = theme::palette(ui.ctx());
    let (rect, response) = ui.allocate_exact_size(vec2(icons::SIZE, ITEM_HEIGHT), Sense::hover());
    let font = icons::rest_font(&palette, icons::SIZE);
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        icons::FUNNEL,
        font,
        palette.text_secondary,
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, "Label filter"));
    response.on_hover_text("Lists show pull requests with every one of these labels");
}

/// One label of the filter: its name in its color and an x; true when clicked.
fn chip(ui: &mut Ui, label: &Label) -> bool {
    let palette = theme::palette(ui.ctx());
    let font = FontId::proportional(style::SMALL_SIZE);
    let name = ui.painter().layout_no_wrap(label.name.clone(), font, palette.text);
    let x_size = icons::SIZE_SMALL;
    let width = CHIP_INSET + name.size().x + CHIP_INSET + x_size + CHIP_INSET;
    let (rect, response) = ui.allocate_exact_size(vec2(width, ITEM_HEIGHT), Sense::click());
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
        Align2::CENTER_CENTER,
        icons::X,
        icons::rest_font(&palette, x_size),
        x_color,
    );
    cv_widgets::focus::ring(ui, &response, rect);
    response.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(words).clicked()
}
