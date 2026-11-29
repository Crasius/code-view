//! Where the parts of one rendered line sit against each other: prose, bold, code, a link,
//! italics and a key share the line's baseline, and a code span's fill is balanced around its
//! letters, in every block that sets text and at every zoom and text size the app can set.

use std::cell::Cell;
use std::fmt::Write as _;
use std::rc::Rc;
use std::sync::Arc;

use cv_base::theme;
use egui::Galley;
use egui_kittest::Harness;

use super::RenderOptions;
use super::test_document;

/// One line with every inline style, each on "Hg": a capital for the cap height and a letter with
/// a descender.
const LINE: &str = "Hg **Hg** `Hg` [Hg](https://x.test) *Hg* <kbd>Hg</kbd> Hg";
/// The galley text of [`LINE`]: each style's "Hg" starts three characters after the last.
const LAID: &str = "Hg Hg Hg Hg Hg Hg Hg";
/// The styles of [`LINE`] in order.
const PARTS: [&str; 6] = ["prose", "bold", "code", "link", "italic", "kbd"];
const CODE: usize = 2;
/// The blocks of [`document`] that set text, in painting order.
const BLOCKS: [&str; 8] =
    ["paragraph", "list item", "quote", "h1 title", "h2", "h3 section", "table head", "table cell"];
/// The app's zoom steps (`cv_shell::zoom`); at a display scale of 100 % they are the pixels per
/// point, and the steps from 1 to 2 are also the display scales Windows offers.
const PIXELS_PER_POINT: [f32; 11] = [0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0];
/// The code font sizes the app can set (8 to 32 px in steps of one); the text scale is the size
/// over the default 13 px.
const CODE_SIZES: std::ops::RangeInclusive<u8> = 8..=32;
const DEFAULT_CODE_SIZE: f32 = 13.0;

fn document() -> String {
    format!(
        "{LINE}\n\n- {LINE}\n\n> {LINE}\n\n# {LINE}\n\n## {LINE}\n\n### {LINE}\n\n\
         | {LINE} |\n| --- |\n| {LINE} |\n"
    )
}

/// Where one style's "Hg" sits in its row, in points from the row's top.
#[derive(Debug, Clone, Copy)]
struct Part {
    baseline: f32,
    cap_top: f32,
    descender_bottom: f32,
}

/// One block's first row.
#[derive(Debug)]
struct Line {
    height: f32,
    /// The height of a row of the block's prose alone.
    prose_height: f32,
    parts: Vec<Part>,
    /// The top and bottom of the code span's fill.
    fill: (f32, f32),
}

/// `galley`'s first row, painted at `origin`, with the fills painted as `chips`.
fn measure(
    galley: &Galley,
    origin: egui::Pos2,
    chips: &[egui::Rect],
    pixels_per_point: f32,
) -> Line {
    let round = |point: f32| (point * pixels_per_point).round() / pixels_per_point;
    let placed = &galley.rows[0];
    let row = &placed.row;
    let parts = (0..PARTS.len())
        .map(|index| {
            let (capital, descender) = (&row.glyphs[3 * index], &row.glyphs[3 * index + 1]);
            // As epaint tessellates a glyph: its ink's top is rounded to the pixel.
            let ink_top =
                |glyph: &egui::epaint::text::Glyph| round(glyph.pos.y + glyph.uv_rect.offset.y);
            Part {
                baseline: capital.pos.y,
                cap_top: ink_top(capital),
                descender_bottom: ink_top(descender) + descender.uv_rect.size.y,
            }
        })
        .collect();
    let code = &row.glyphs[3 * CODE];
    // The middle of the span's first capital.
    let at = origin
        + placed.pos.to_vec2()
        + egui::vec2(0.0, code.uv_rect.offset.y / 2.0)
        + egui::vec2(code.pos.x + code.advance_width / 2.0, code.pos.y);
    let fill = chips
        .iter()
        .filter(|chip| chip.contains(at))
        .min_by(|a, b| a.area().total_cmp(&b.area()))
        .map(|chip| (chip.top() - origin.y - placed.pos.y, chip.bottom() - origin.y - placed.pos.y))
        .expect("the code span has a fill");
    Line { height: row.size.y, prose_height: 0.0, parts, fill }
}

/// The first rows of the blocks of [`document`] as painted at `pixels_per_point` and `scale`.
fn lines(
    harness: &mut Harness<'_>,
    scale: &Cell<f32>,
    pixels_per_point: f32,
    text_scale: f32,
) -> Vec<Line> {
    scale.set(text_scale);
    harness.set_pixels_per_point(pixels_per_point);
    harness.run();
    let chip_color = theme::palette(&harness.ctx).hover;
    let mut galleys: Vec<(Arc<Galley>, egui::Pos2)> = Vec::new();
    let mut chips = Vec::new();
    for clipped in &harness.output().shapes {
        match &clipped.shape {
            egui::Shape::Text(text) if text.galley.text() == LAID => {
                // Drawn where the tessellator rounds the position to.
                let pos = (text.pos.to_vec2() * pixels_per_point).round() / pixels_per_point;
                galleys.push((Arc::clone(&text.galley), pos.to_pos2()));
            }
            egui::Shape::Rect(rect) if rect.fill == chip_color => chips.push(rect.rect),
            _ => {}
        }
    }
    assert_eq!(galleys.len(), BLOCKS.len(), "every block is painted once");
    let prose_height = |galley: &Galley| {
        let font = &galley.job.sections[0].format.font_id;
        let height = harness.ctx.fonts_mut(|fonts| fonts.row_height(font));
        (height * pixels_per_point).round() / pixels_per_point
    };
    galleys
        .iter()
        .map(|(galley, pos)| Line {
            prose_height: prose_height(galley),
            ..measure(galley, *pos, &chips, pixels_per_point)
        })
        .collect()
}

/// Every style's baseline is the prose baseline of its row to within half a pixel, the row is no
/// taller than one of prose, and a code span's fill shows as much room above its capitals as
/// below its baseline, to within a pixel, without reaching the fill of the row above or below.
#[test]
fn mixed_fonts_share_the_baseline() {
    let scale = Rc::new(Cell::new(1.0));
    let shown = Rc::clone(&scale);
    let text = document();
    let mut harness = Harness::builder()
        .with_size([2400.0, 2600.0])
        .with_context_setup(test_document::light)
        .build_ui(move |ui| {
            let options = RenderOptions { scale: shown.get(), ..RenderOptions::default() };
            super::render(ui, "baseline", &text, options);
        });
    let mut table = String::from(
        "block | ppp | text scale | row | prose baseline | code baseline | code - prose px | \
         worst other part px | prose H top, g bottom | code H top, g bottom | fill top..bottom \
         | room above cap / below baseline px\n",
    );
    let mut failures = Vec::new();
    for pixels_per_point in PIXELS_PER_POINT {
        for code_size in CODE_SIZES {
            let text_scale = f32::from(code_size) / DEFAULT_CODE_SIZE;
            for (block, line) in
                BLOCKS.iter().zip(lines(&mut harness, &scale, pixels_per_point, text_scale))
            {
                let px = |points: f32| points * pixels_per_point;
                let prose = line.parts[0];
                let code = line.parts[CODE];
                let shifts: Vec<f32> =
                    line.parts.iter().map(|part| px(part.baseline - prose.baseline)).collect();
                let worst = shifts
                    .iter()
                    .enumerate()
                    .filter(|(index, _)| *index != CODE)
                    .map(|(_, shift)| *shift)
                    .fold(
                        0.0_f32,
                        |worst, shift| if shift.abs() > worst.abs() { shift } else { worst },
                    );
                let (above, below) =
                    (px(code.cap_top - line.fill.0), px(line.fill.1 - code.baseline));
                writeln!(
                    table,
                    "{block} | {pixels_per_point} | {text_scale:.3} | {:.2} | {:.2} | {:.2} | {:+.2} \
                     | {worst:+.2} | {:.2}, {:.2} | {:.2}, {:.2} | {:.2}..{:.2} \
                     | {above:.2} / {below:.2}",
                    line.height,
                    prose.baseline,
                    code.baseline,
                    shifts[CODE],
                    prose.cap_top,
                    prose.descender_bottom,
                    code.cap_top,
                    code.descender_bottom,
                    line.fill.0,
                    line.fill.1,
                )
                .expect("a String takes any text");
                let case = format!("{block} at {pixels_per_point} ppp, text scale {text_scale:.3}");
                for (part, shift) in PARTS.iter().zip(&shifts) {
                    if shift.abs() > 0.5 {
                        failures.push(format!("{case}: {part} {shift:+.2} px off the baseline"));
                    }
                }
                if (above - below).abs() > 1.0 {
                    failures.push(format!("{case}: fill {above:.2} px above, {below:.2} px below"));
                }
                if px(line.height - line.prose_height) > 0.5 {
                    failures.push(format!(
                        "{case}: row {} tall, prose {}",
                        line.height, line.prose_height
                    ));
                }
                if line.fill.1 - line.fill.0 >= line.height {
                    failures.push(format!("{case}: fill {:?} meets the next row's", line.fill));
                }
            }
        }
    }
    println!("{table}");
    assert!(failures.is_empty(), "{} of the cases fail:\n{}", failures.len(), failures.join("\n"));
}

/// A paragraph of only code is as tall as one of prose and sets its code on the prose baseline,
/// at a whole and a fractional pixel density.
#[test]
fn a_line_of_only_code_keeps_the_prose_line() {
    let mut harness = Harness::builder()
        .with_size([800.0, 400.0])
        .with_context_setup(test_document::light)
        .build_ui(|ui| super::render(ui, "code", "`Hg Hg`\n\nHg Hg", RenderOptions::default()));
    for pixels_per_point in [1.0, 1.25] {
        harness.set_pixels_per_point(pixels_per_point);
        harness.run();
        let rows: Vec<(f32, f32)> = harness
            .output()
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) if text.galley.text() == "Hg Hg" => {
                    let row = &text.galley.rows[0].row;
                    Some((row.size.y, row.glyphs[0].pos.y))
                }
                _ => None,
            })
            .collect();
        assert_eq!(rows.len(), 2, "both paragraphs are painted");
        assert_eq!(rows[0], rows[1], "code, then prose: height and baseline at {pixels_per_point}");
    }
}
