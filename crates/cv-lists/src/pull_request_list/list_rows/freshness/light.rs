//! The two marks that say a listing or a row is not current yet, shared by a row's left edge
//! ([`super::edge`], down the row) and a card's refresh bar ([`super::refresh_bar`], along the
//! card):
//! - updating: a faint track with a short accent light travelling along it, one pass after the
//!   other; under reduced motion the light rests in the middle. Only this one asks for frames;
//! - waiting: round, still dots along the strip, clear of its ends.
//!
//! The strip's thickness is the mark's: the light fills it across, a dot is as wide as it.

use cv_base::theme::{Palette, motion};
use egui::{Color32, Painter, Rect, Shape, Ui, pos2};

/// The gap between two waiting dots, and their inset from the strip's ends.
const DOT_GAP: f32 = 4.0;
const DOT_INSET: f32 = 6.0;

/// Which way a strip runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Axis {
    /// Top to bottom: a row's edge.
    Vertical,
    /// Left to right: a card's refresh bar.
    Horizontal,
}

impl Axis {
    /// The light's length: a card is many times as wide as a row is high, so its light is longer.
    fn light(self) -> f32 {
        match self {
            Self::Vertical => 24.0,
            Self::Horizontal => 72.0,
        }
    }

    /// The seconds of one pass; the card's light has the longer way, so it takes its time.
    fn pass(self) -> f64 {
        match self {
            Self::Vertical => 1.4,
            Self::Horizontal => 2.0,
        }
    }

    /// The strip's start and end along the axis.
    fn along(self, strip: Rect) -> (f32, f32) {
        match self {
            Self::Vertical => (strip.top(), strip.bottom()),
            Self::Horizontal => (strip.left(), strip.right()),
        }
    }

    /// The part of `strip` from `start` to `end` along the axis, the full strip across.
    fn span(self, strip: Rect, start: f32, end: f32) -> Rect {
        match self {
            Self::Vertical => Rect::from_x_y_ranges(strip.x_range(), start..=end),
            Self::Horizontal => Rect::from_x_y_ranges(start..=end, strip.y_range()),
        }
    }

    /// The point `at` along the axis, in the middle of the strip across.
    fn point(self, strip: Rect, at: f32) -> egui::Pos2 {
        match self {
            Self::Vertical => pos2(strip.center().x, at),
            Self::Horizontal => pos2(at, strip.center().y),
        }
    }

    /// How thick the strip is across.
    fn thickness(self, strip: Rect) -> f32 {
        match self {
            Self::Vertical => strip.width(),
            Self::Horizontal => strip.height(),
        }
    }
}

/// Updating: the faint track and the light travelling along it.
pub(super) fn paint_updating(
    ui: &Ui,
    painter: &Painter,
    (strip, axis): (Rect, Axis),
    palette: &Palette,
) {
    painter.rect_filled(strip, 0.0, palette.accent.gamma_multiply(0.18));
    paint_light(ui, painter, (strip, axis), palette.accent.gamma_multiply(0.75));
}

/// Waiting: still dots along the strip, in `color`.
pub(super) fn paint_waiting(painter: &Painter, (strip, axis): (Rect, Axis), color: Color32) {
    let radius = axis.thickness(strip) / 2.0;
    let (start, end) = axis.along(strip);
    let mut at = start + DOT_INSET + radius;
    while at <= end - DOT_INSET - radius {
        painter.circle_filled(axis.point(strip, at), radius, color);
        at += 2.0 * radius + DOT_GAP;
    }
}

/// The light, one pass from before the strip's start to past its end; under reduced motion it
/// rests in the middle.
fn paint_light(ui: &Ui, painter: &Painter, (strip, axis): (Rect, Axis), color: Color32) {
    let (start, end) = axis.along(strip);
    let light = axis.light();
    let lead = if motion::is_reduced(ui.ctx()) {
        f32::midpoint(start, end) - light / 2.0
    } else {
        ui.ctx().request_repaint();
        let pass = axis.pass();
        let phase = (ui.input(|input| input.time) % pass / pass) as f32;
        start - light + (end - start + light) * motion::ease_in_out_cubic(phase)
    };
    let lit = axis.span(strip, lead, lead + light);
    painter.add(Shape::rect_filled(lit.intersect(strip), 0.0, color));
}
