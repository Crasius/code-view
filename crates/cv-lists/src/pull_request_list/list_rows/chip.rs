//! The rounded count and label chips of card headers, section headers and rows.

use std::sync::Arc;

use cv_base::theme::style;
use egui::{Color32, Galley, Painter, Rect, Stroke, StrokeKind};

use super::{CHIP_HEIGHT, CHIP_PADDING_X};

/// The width of a chip around `galley`; never narrower than high, so one digit sits in a circle.
pub(super) fn chip_width(galley: &Galley) -> f32 {
    (galley.size().x + CHIP_PADDING_X).max(CHIP_HEIGHT)
}

/// Paints the chip `rect` filled with `fill`, inside `stroke` when given, with `galley` centered
/// in `text`.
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
    painter.galley(rect.center() - galley.size() / 2.0, galley, text);
}
