//! The fills behind code spans, keys and marked words, painted from the laid-out rows rather than
//! as egui's section background. egui fills a section's line box, so the fill follows the line
//! height [`super::typeset`] gives code to put it on the prose baseline, and fills of stacked rows
//! touch. A chip here is balanced around its letters instead, as the web renderers pad inline
//! code: as much room above the capitals as below the baseline (the code font's descent, so
//! descenders stay inside, and a point of air), and never as tall as the row, so chips on
//! neighbouring rows keep apart. Where a row is too short for both (small code at a zoom below
//! 100 %), balance and the gap win: the room shrinks to what the row leaves and descenders may
//! reach past the chip's bottom. A marked word fills its row from top to bottom, code or prose
//! alike, so the marks of one row line up and cover the chips in them.

use egui::{CornerRadius, FontId, Galley, Painter, Pos2, Rect, pos2};

use cv_base::theme::{self, style as tokens};

use super::typeset::Fill;

/// Paints the `chips` (byte ranges of the galley text) of `galley`, painted at `pos`, behind it.
pub fn paint(painter: &Painter, galley: &Galley, pos: Pos2, chips: &[Fill], scale: f32) {
    if chips.is_empty() {
        return;
    }
    let ppp = painter.pixels_per_point();
    // A length in points as whole pixels, and a position rounded to the pixel.
    let pixels = |points: f32| (points * ppp).round();
    let snap = |point: f32| pixels(point) / ppp;
    // Where the tessellator draws the galley: its position rounded to the pixel.
    let pos = pos2(snap(pos.x), snap(pos.y));
    let radius = (f32::from(tokens::RADIUS_CODE) * scale).round().clamp(0.0, f32::from(u8::MAX));
    let radius = CornerRadius::same(radius as u8);
    for run in glyph_runs(galley, chips) {
        let placed = &galley.rows[run.row];
        let row = &placed.row;
        let (first, last) = (&row.glyphs[run.first], &row.glyphs[run.last]);
        let font = font_at(galley, chips[run.fill].0.start);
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
        let room =
            pixels(descent + tokens::SPACE_CODE_AIR * scale).min(free.floor()).max(0.0) / ppp;
        let side = tokens::SPACE_CODE_X * scale;
        let left = snap(pos.x + placed.pos.x + first.pos.x - side);
        let right = snap(pos.x + placed.pos.x + last.max_x() + side);
        let rect = Rect::from_min_max(pos2(left, cap_top - room), pos2(right, baseline + room));
        painter.rect_filled(rect, radius, chips[run.fill].1);
    }
}

/// Paints the marked words `marks` (byte ranges of the galley text) of `galley`, painted at `pos`,
/// behind it and over its chips: each over its row's full height and a point wider on each side.
pub(crate) fn paint_marks(
    painter: &Painter,
    galley: &Galley,
    pos: Pos2,
    marks: &[Fill],
    scale: f32,
) {
    if marks.is_empty() {
        return;
    }
    let ppp = painter.pixels_per_point();
    let snap = |point: f32| (point * ppp).round() / ppp;
    let pos = pos2(snap(pos.x), snap(pos.y));
    let side = scale;
    for run in glyph_runs(galley, marks) {
        let placed = &galley.rows[run.row];
        let row = &placed.row;
        let (first, last) = (&row.glyphs[run.first], &row.glyphs[run.last]);
        let top = snap(pos.y + placed.pos.y);
        let rect = Rect::from_min_max(
            pos2(snap(pos.x + placed.pos.x + first.pos.x - side), top),
            pos2(snap(pos.x + placed.pos.x + last.max_x() + side), snap(top + row.size.y)),
        );
        painter.rect_filled(rect, 0, marks[run.fill].1);
    }
}

/// Neighbouring glyphs of one row inside the same fill.
struct GlyphRun {
    row: usize,
    /// The index of the fill in the fills asked for.
    fill: usize,
    first: usize,
    last: usize,
}

/// The runs of glyphs of `galley` inside `fills` (byte ranges of the galley text), row by row.
fn glyph_runs(galley: &Galley, fills: &[Fill]) -> Vec<GlyphRun> {
    let mut chars = galley.text().char_indices().map(|(byte, _)| byte);
    let mut runs = Vec::new();
    for (row_index, placed) in galley.rows.iter().enumerate() {
        let mut run: Option<GlyphRun> = None;
        for index in 0..placed.row.glyphs.len() {
            let fill = chars
                .next()
                .and_then(|byte| fills.iter().position(|(range, _)| range.contains(&byte)));
            match (&mut run, fill) {
                (Some(open), Some(now)) if open.fill == now => open.last = index,
                _ => {
                    runs.extend(run.take());
                    run = fill.map(|now| GlyphRun {
                        row: row_index,
                        fill: now,
                        first: index,
                        last: index,
                    });
                }
            }
        }
        runs.extend(run);
        if placed.ends_with_newline {
            chars.next();
        }
    }
    runs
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
