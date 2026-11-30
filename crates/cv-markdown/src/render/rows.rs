//! Rows of a paragraph's galley as tall as a row of its prose. egui gives only a galley's first
//! row a least height (`LayoutJob::first_row_min_height`); every other row is as tall as its
//! tallest section. Code is set with the line height that puts it on the prose baseline
//! ([`super::typeset::code_on_baseline`]), which is shorter than a row of prose, so a wrapped row
//! that holds only code came out shorter than its neighbours and the paragraph's lines were
//! spaced unevenly. [`even_rows`] grows such a row after the layout. Sections are bottom-aligned
//! and code keeps its baseline at the prose's distance above the row's bottom, so the row grows
//! at its top: its glyphs and their mesh move down by what it gains, the rows below by the sum.
//!
//! The renderer lays the text out itself ([`place`]) rather than through `egui::Label`, which
//! lays out and allocates in one step and leaves no room to change the galley in between.

use std::sync::Arc;

use egui::text::LayoutJob;
use egui::{Align, Direction, Galley, Pos2, Rect, Response, Sense, Ui, pos2, vec2};

/// `galley` with every row shorter than `min_height` (rounded to the pixel, as rows are) grown to
/// it at its top; the galley itself when no row is shorter.
pub fn even_rows(galley: Arc<Galley>, min_height: f32) -> Arc<Galley> {
    let ppp = galley.pixels_per_point;
    let least = (min_height * ppp).round() / ppp;
    let gain = |height: f32| if (least - height) * ppp >= 0.5 { least - height } else { 0.0 };
    if galley.rows.iter().all(|placed| gain(placed.row.size.y) == 0.0) {
        return galley;
    }
    let mut galley = Arc::unwrap_or_clone(galley);
    let mut shift = 0.0;
    let mut mesh_bounds = Rect::NOTHING;
    for placed in &mut galley.rows {
        placed.pos.y += shift;
        let grow = gain(placed.row.size.y);
        if grow > 0.0 {
            let row = Arc::make_mut(&mut placed.row);
            row.size.y += grow;
            for glyph in &mut row.glyphs {
                glyph.pos.y += grow;
            }
            row.visuals.mesh.translate(vec2(0.0, grow));
            row.visuals.mesh_bounds = row.visuals.mesh_bounds.translate(vec2(0.0, grow));
            shift += grow;
        }
        mesh_bounds |= placed.row.visuals.mesh_bounds.translate(placed.pos.to_vec2());
    }
    galley.rect.max.y += shift;
    galley.mesh_bounds = mesh_bounds;
    Arc::new(galley)
}

/// Lays out `job` wrapped to the room `ui` has, its rows at least `min_height` tall, and
/// allocates it as `egui::Label` would with `sense` (and the selection's sense when labels are
/// selectable): on a wrapping row the text starts after the widget before it and continues on the
/// line below, elsewhere it is one rect aligned as the layout places it. Returns where the galley
/// is painted, the galley and the response.
pub(super) fn place(
    ui: &mut Ui,
    mut job: LayoutJob,
    sense: Sense,
    min_height: f32,
) -> (Pos2, Arc<Galley>, Response) {
    let sense = label_sense(ui, sense);
    let available_width = ui.available_width();
    job.wrap.max_width = available_width;
    let layout = *ui.layout();
    let is_flowing = layout.main_dir() == Direction::LeftToRight
        && layout.main_wrap()
        && available_width.is_finite();
    if is_flowing {
        let first_row_indentation = available_width - ui.available_size_before_wrap().x;
        job.first_row_min_height = ui.cursor().height();
        job.halign = Align::Min;
        job.justify = false;
        if let Some(first_section) = job.sections.first_mut() {
            first_section.leading_space = first_row_indentation;
        }
        let galley = even_rows(ui.fonts_mut(|fonts| fonts.layout_job(job)), min_height);
        let pos = pos2(ui.max_rect().left(), ui.cursor().top());
        let first = galley.rows[0].rect_without_leading_space().translate(pos.to_vec2());
        let mut response = ui.allocate_rect(first, sense);
        response.set_intrinsic_size(galley.intrinsic_size());
        for placed in galley.rows.iter().skip(1) {
            response |= ui.allocate_rect(placed.rect().translate(pos.to_vec2()), sense);
        }
        return (pos, galley, response);
    }
    // Rendered Markdown is never laid out inside an `egui::Grid`, for which the label aligns left.
    job.halign = layout.horizontal_placement();
    job.justify = layout.horizontal_justify();
    let galley = even_rows(ui.fonts_mut(|fonts| fonts.layout_job(job)), min_height);
    let (rect, mut response) = ui.allocate_exact_size(galley.size(), sense);
    response.set_intrinsic_size(galley.intrinsic_size());
    let pos = match galley.job.halign {
        Align::LEFT => rect.left_top(),
        Align::Center => rect.center_top(),
        Align::RIGHT => rect.right_top(),
    };
    (pos, galley, response)
}

/// `sense` with what text selection needs when labels are selectable, as `egui::Label` adds it:
/// a drag selects, unless the screen is touched, where a drag scrolls; never keyboard focus.
fn label_sense(ui: &Ui, sense: Sense) -> Sense {
    if !ui.style().interaction.selectable_labels {
        return sense;
    }
    let is_touch = ui.input(egui::InputState::has_touch_screen);
    let mut select = if is_touch { Sense::click() } else { Sense::click_and_drag() };
    select -= Sense::FOCUSABLE;
    sense | select
}
