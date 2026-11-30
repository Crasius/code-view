//! The fills behind code spans and keys, painted from the laid-out rows rather than as egui's
//! section background. egui fills a section's line box, so the fill follows the line height
//! [`super::typeset`] gives code to put it on the prose baseline, and fills of stacked rows
//! touch. A chip here is balanced around its letters instead, as the web renderers pad inline
//! code: as much room above the capitals as below the baseline (the code font's descent, so
//! descenders stay inside, and a point of air), and never as tall as the row, so chips on
//! neighbouring rows keep apart. Where a row is too short for both (small code at a zoom below
//! 100 %), balance and the gap win: the room shrinks to what the row leaves and descenders may
//! reach past the chip's bottom.

use egui::{CornerRadius, FontId, Galley, Painter, Pos2, Rect, pos2};

use cv_base::theme;

use super::typeset::Fill;

/// How far a chip reaches past its first and last letter, and its corner radius, at scale 1.
const SIDE_PAD: f32 = 2.0;
const RADIUS: f32 = 3.0;
/// Air between a chip's edge and the code font's descent, at scale 1.
const AIR: f32 = 1.0;

/// Paints the `chips` (byte ranges of the galley text) of `galley`, painted at `pos`, behind it.
pub(super) fn paint(painter: &Painter, galley: &Galley, pos: Pos2, chips: &[Fill], scale: f32) {
    if chips.is_empty() {
        return;
    }
    let ppp = painter.pixels_per_point();
    // A length in points as whole pixels, and a position rounded to the pixel.
    let pixels = |points: f32| (points * ppp).round();
    let snap = |point: f32| pixels(point) / ppp;
    // Where the tessellator draws the galley: its position rounded to the pixel.
    let pos = pos2(snap(pos.x), snap(pos.y));
    let radius = CornerRadius::same((RADIUS * scale).round().clamp(0.0, f32::from(u8::MAX)) as u8);
    let mut chars = galley.text().char_indices().map(|(byte, _)| byte);
    for placed in &galley.rows {
        let row = &placed.row;
        let mut run: Option<(usize, usize, usize)> = None;
        let mut runs = Vec::new();
        for index in 0..row.glyphs.len() {
            let chip = chars
                .next()
                .and_then(|byte| chips.iter().position(|(range, _)| range.contains(&byte)));
            match (run, chip) {
                (Some((which, first, _)), Some(now)) if which == now => {
                    run = Some((which, first, index));
                }
                _ => {
                    runs.extend(run.take());
                    run = chip.map(|now| (now, index, index));
                }
            }
        }
        runs.extend(run);
        if placed.ends_with_newline {
            chars.next();
        }
        for (which, first, last) in runs {
            let (first, last) = (&row.glyphs[first], &row.glyphs[last]);
            let font = font_at(galley, chips[which].0.start);
            let cap = theme::fonts::line_metrics(painter.ctx(), &font).cap_height;
            let descent = first.font_height - first.font_ascent;
            let baseline = snap(pos.y + placed.pos.y + first.pos.y);
            // Where the capitals are drawn from: their top rounded to the pixel, as epaint does.
            let cap_top = snap(baseline - cap);
            // Whole pixels from the capitals' drawn top and from the baseline, so both sides get
            // the same room; at most half the row's height beside the capitals less a pixel.
            // Counted in pixels: the row and the capitals are whole pixels, and a zoom that is no
            // binary fraction makes their lengths in points fall a hair short.
            let free = (pixels(row.size.y) - pixels(baseline - cap_top)) / 2.0 - 1.0;
            let room = pixels(descent + AIR * scale).min(free.floor()).max(0.0) / ppp;
            let left = snap(pos.x + placed.pos.x + first.pos.x - SIDE_PAD * scale);
            let right = snap(pos.x + placed.pos.x + last.max_x() + SIDE_PAD * scale);
            let rect = Rect::from_min_max(pos2(left, cap_top - room), pos2(right, baseline + room));
            painter.rect_filled(rect, radius, chips[which].1);
        }
    }
}

/// The font of the section holding byte `byte` of the galley text.
fn font_at(galley: &Galley, byte: usize) -> FontId {
    galley
        .job
        .sections
        .iter()
        .find(|section| (section.byte_range.start.0..section.byte_range.end.0).contains(&byte))
        .map_or_else(FontId::default, |section| section.format.font_id.clone())
}
