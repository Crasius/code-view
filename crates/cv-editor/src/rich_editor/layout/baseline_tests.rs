//! Where inline code sits in the editor's rows: on the prose baseline of its row, as in the
//! rendered comment, with its fill painted as a chip rather than as the section's background.

use std::cell::RefCell;
use std::rc::Rc;

use cv_base::theme::{self, Palette};
use egui_kittest::Harness;
use review_core::ProviderKind;

use super::lay_out;
use crate::rich_editor::parse::parse;

/// A paragraph and a heading, each with code between prose: "Hg" gives a capital and a descender.
const SOURCE: &str = "Hg `Hg` Hg\n\n# Hg `Hg` Hg";
/// The galley text of each block: the code's "Hg" starts at the fourth character.
const CODE_GLYPH: usize = 3;
const PIXELS_PER_POINT: [f32; 4] = [1.0, 1.25, 1.5, 2.0];

/// What is off in the blocks of [`SOURCE`] laid out at the context's pixel density.
fn failures(ctx: &egui::Context) -> Vec<String> {
    let palette = Palette::LIGHT;
    let doc = parse(SOURCE, ProviderKind::GitHub);
    let ppp = ctx.pixels_per_point();
    let mut failures = Vec::new();
    for (index, block) in doc.blocks.iter().enumerate() {
        let laid = lay_out(ctx, block, &palette, 600.0, None, ProviderKind::GitHub);
        let row = &laid.galley.rows[0].row;
        let (prose, code) = (&row.glyphs[0], &row.glyphs[CODE_GLYPH]);
        let shift = (code.pos.y - prose.pos.y) * ppp;
        if shift.abs() > 0.5 {
            failures
                .push(format!("block {index} at {ppp} ppp: code {shift:+.2} px off the baseline"));
        }
        let tinted = row.visuals.mesh.vertices.iter().any(|vertex| vertex.color == palette.hover);
        if tinted {
            failures
                .push(format!("block {index} at {ppp} ppp: code fill is the section background"));
        }
    }
    failures
}

/// A code span's baseline is the prose baseline of its row to within half a pixel, at a whole
/// and at fractional pixel densities, in a paragraph and in a heading.
#[test]
fn code_sits_on_the_prose_baseline() {
    let found = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&found);
    let mut harness = Harness::builder()
        .with_context_setup(theme::fonts::install)
        .build_ui(move |ui| *sink.borrow_mut() = failures(ui.ctx()));
    let mut all = Vec::new();
    for pixels_per_point in PIXELS_PER_POINT {
        harness.set_pixels_per_point(pixels_per_point);
        harness.run();
        all.append(&mut found.borrow_mut());
    }
    assert!(all.is_empty(), "{} cases fail:\n{}", all.len(), all.join("\n"));
}
