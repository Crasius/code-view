//! The rounded count and label chips of card headers, section headers and rows.

use std::sync::Arc;

use cv_base::theme::{fonts, style};
use egui::{Color32, Galley, Painter, Rect, Stroke, StrokeKind};

use super::{CHIP_HEIGHT, CHIP_PADDING_X};

/// The width of a chip around `galley`; never narrower than high, so one digit sits in a circle.
pub(super) fn chip_width(galley: &Galley) -> f32 {
    (galley.size().x + CHIP_PADDING_X).max(CHIP_HEIGHT)
}

/// Paints the chip `rect` filled with `fill`, inside `stroke` when given, with `galley` in `text`,
/// its words' optical centre on the chip's middle: centring the text's box would set it low, as
/// the box keeps room under the baseline.
pub(super) fn paint_chip(
    painter: &Painter,
    rect: Rect,
    galley: Arc<Galley>,
    (fill, text): (Color32, Color32),
    stroke: Option<Stroke>,
) {
    painter.rect_filled(rect, style::RADIUS_CHIP, fill);
    if let Some(stroke) = stroke {
        painter.rect_stroke(rect, style::RADIUS_CHIP, stroke, StrokeKind::Inside);
    }
    let top = fonts::optical_top(painter, &galley, rect.center().y);
    let left = rect.center().x - galley.size().x / 2.0;
    painter.galley(egui::pos2(left, top), galley, text);
}
