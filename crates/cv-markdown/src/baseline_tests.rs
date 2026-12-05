//! Where the parts of one rendered line sit against each other: prose, bold, code, a link,
//! italics and a key share the line's baseline, and the fills of code spans and keys are balanced
//! around their letters, in every block that sets text and at every zoom and text size the app can
//! set. Code inside a sub- or superscript keeps the script's place.

use std::cell::Cell;
use std::fmt::Write as _;
use std::rc::Rc;
use std::sync::Arc;

use cv_base::theme;
use egui::{Color32, Galley, Rect};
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
const KBD: usize = 5;
/// The parts of [`LINE`] that get a fill.
const FILLED: [usize; 2] = [CODE, KBD];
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
    /// The top and bottom of the fills of the code span and the key, in the order of [`FILLED`];
    /// `None` where no shape of the part's colour lies behind its first capital.
    fills: Vec<Option<(f32, f32)>>,
}

/// `galley`'s first row, painted at `origin`, with the fills painted as `chips`.
fn measure(
    galley: &Galley,
    origin: egui::Pos2,
    chips: &[(Rect, Color32)],
    colors: [Color32; 2],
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
    let fills = FILLED
        .iter()
        .zip(colors)
        .map(|(&part, color)| {
            let capital = &row.glyphs[3 * part];
            // The middle of the part's first capital.
            let at = origin
                + placed.pos.to_vec2()
                + egui::vec2(capital.pos.x + capital.advance_width / 2.0, capital.pos.y)
                + egui::vec2(0.0, capital.uv_rect.offset.y / 2.0);
            chips
                .iter()
                .filter(|(chip, fill)| *fill == color && chip.contains(at))
                .map(|(chip, _)| chip)
                .min_by(|a, b| a.area().total_cmp(&b.area()))
                .map(|chip| {
                    let top = origin.y + placed.pos.y;
                    (chip.top() - top, chip.bottom() - top)
                })
        })
        .collect();
    Line { height: row.size.y, prose_height: 0.0, parts, fills }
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
    let palette = theme::palette(&harness.ctx);
    let colors = [palette.hover, palette.pressed];
    let mut galleys: Vec<(Arc<Galley>, egui::Pos2)> = Vec::new();
    let mut chips = Vec::new();
    for clipped in &harness.output().shapes {
        match &clipped.shape {
            egui::Shape::Text(text) if text.galley.text() == LAID => {
                // Drawn where the tessellator rounds the position to.
                let pos = (text.pos.to_vec2() * pixels_per_point).round() / pixels_per_point;
                galleys.push((Arc::clone(&text.galley), pos.to_pos2()));
            }
            egui::Shape::Rect(rect) if colors.contains(&rect.fill) => {
                chips.push((rect.rect, rect.fill));
            }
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
            ..measure(galley, *pos, &chips, colors, pixels_per_point)
        })
        .collect()
}

/// What is wrong with the fill of `part` in `line`, in the words of a failure.
fn fill_failures(line: &Line, part: usize, fill: Option<(f32, f32)>, pixel: f32) -> Vec<String> {
    let name = PARTS[part];
    let Some((top, bottom)) = fill else {
        return vec![format!("{name} has no fill of its own")];
    };
    let letters = line.parts[part];
    let (above, below) = ((letters.cap_top - top) / pixel, (bottom - letters.baseline) / pixel);
    let mut failures = Vec::new();
    if (above - below).abs() > 1.0 {
        failures.push(format!("{name} fill {above:.2} px above, {below:.2} px below"));
    }
    if bottom - top >= line.height {
        failures.push(format!("{name} fill {top:.2}..{bottom:.2} meets the next row's"));
    }
    // Where the row leaves a pixel beside a chip that reaches the descenders on both sides of the
    // capitals, the chip covers them. The zoom steps are not binary fractions, so lengths of whole
    // pixels compare with a hundredth of one to spare.
    let slack = pixel / 100.0;
    let (cap, depth) =
        (letters.baseline - letters.cap_top, letters.descender_bottom - letters.baseline);
    let room = line.height + slack >= cap + 2.0 * (depth + pixel);
    if room && bottom + slack < letters.descender_bottom {
        failures.push(format!(
            "{name} fill ends at {bottom:.2}, its descender at {:.2}",
            letters.descender_bottom
        ));
    }
    failures
}

/// Adds `line`, measured in the block and at the zoom and text scale `case` names, to `table`;
/// `shifts` are its parts' baselines against the prose's, in pixels.
fn write_row(table: &mut String, case: &str, line: &Line, shifts: &[f32]) {
    let (prose, code) = (line.parts[0], line.parts[CODE]);
    let worst = shifts
        .iter()
        .enumerate()
        .filter(|(index, _)| *index != CODE)
        .map(|(_, shift)| *shift)
        .fold(0.0_f32, |worst, shift| if shift.abs() > worst.abs() { shift } else { worst });
    let fill = |index: usize| {
        line.fills[index]
            .map_or_else(|| "none".to_owned(), |(top, bottom)| format!("{top:.2}..{bottom:.2}"))
    };
    writeln!(
        table,
        "{case} | {:.2} | {:.2} | {:.2} | {:+.2} | {worst:+.2} | {:.2}, {:.2} | {:.2}, {:.2} \
         | {} | {}",
        line.height,
        prose.baseline,
        code.baseline,
        shifts[CODE],
        prose.cap_top,
        prose.descender_bottom,
        code.cap_top,
        code.descender_bottom,
        fill(0),
        fill(1),
    )
    .expect("a String takes any text");
}

/// Every style's baseline is the prose baseline of its row to within half a pixel, the row is no
/// taller than one of prose, and the fills of a code span and a key show as much room above their
/// capitals as below their baseline, to within a pixel, cover the descenders where the row has room
/// and do not reach the fill of the row above or below.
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
         worst other part px | prose H top, g bottom | code H top, g bottom | code fill \
         | kbd fill\n",
    );
    let mut failures = Vec::new();
    for pixels_per_point in PIXELS_PER_POINT {
        let pixel = 1.0 / pixels_per_point;
        for code_size in CODE_SIZES {
            let text_scale = f32::from(code_size) / DEFAULT_CODE_SIZE;
            for (block, line) in
                BLOCKS.iter().zip(lines(&mut harness, &scale, pixels_per_point, text_scale))
            {
                let prose = line.parts[0].baseline;
                let shifts: Vec<f32> =
                    line.parts.iter().map(|part| (part.baseline - prose) / pixel).collect();
                let case = format!("{block} | {pixels_per_point} | {text_scale:.3}");
                write_row(&mut table, &case, &line, &shifts);
                let case = format!("{block} at {pixels_per_point} ppp, text scale {text_scale:.3}");
                for (part, shift) in PARTS.iter().zip(&shifts) {
                    if shift.abs() > 0.5 {
                        failures.push(format!("{case}: {part} {shift:+.2} px off the baseline"));
                    }
                }
                if (line.height - line.prose_height) / pixel > 0.5 {
                    failures.push(format!(
                        "{case}: row {} tall, prose {}",
                        line.height, line.prose_height
                    ));
                }
                for (&part, &fill) in FILLED.iter().zip(&line.fills) {
                    for failure in fill_failures(&line, part, fill, pixel) {
                        failures.push(format!("{case}: {failure}"));
                    }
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

/// Every row of a wrapped paragraph is as tall as a row of prose, also a later row that holds
/// only code, and the code in it sits on the prose baseline, at whole and fractional pixel
/// densities.
#[test]
fn wrapped_rows_of_only_code_keep_the_prose_line() {
    const WORDS: usize = 24;
    let text = format!("Hg `{}` Hg", vec!["Hg"; WORDS].join(" "));
    let laid = vec!["Hg"; WORDS + 2].join(" ");
    let mut harness = Harness::builder()
        .with_size([90.0, 800.0])
        .with_context_setup(test_document::light)
        .build_ui(move |ui| super::render(ui, "wrapped", &text, RenderOptions::default()));
    let mut failures = Vec::new();
    for pixels_per_point in [1.0, 1.25, 1.5, 2.0] {
        harness.set_pixels_per_point(pixels_per_point);
        harness.run();
        let galley = harness
            .output()
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(shape) if shape.galley.text() == laid => {
                    Some(Arc::clone(&shape.galley))
                }
                _ => None,
            })
            .expect("the paragraph is painted");
        assert!(galley.rows.len() > 2, "the code wraps over rows of its own");
        let first = &galley.rows[0].row;
        let (height, baseline) = (first.size.y, first.glyphs[0].pos.y);
        for (index, placed) in galley.rows.iter().enumerate().skip(1) {
            let row = &placed.row;
            let (tall, low) = (
                (row.size.y - height) * pixels_per_point,
                (row.glyphs[0].pos.y - baseline) * pixels_per_point,
            );
            if tall.abs() > 0.5 || low.abs() > 0.5 {
                failures.push(format!(
                    "row {index} at {pixels_per_point} ppp: {tall:+.2} px taller, baseline {low:+.2} px"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{} rows fail:\n{}", failures.len(), failures.join("\n"));
}

/// A marked word of prose and a marked code span on one row fill the same band, the row's full
/// height, at whole and fractional pixel densities: egui's section background followed the line
/// height that sets code on the prose baseline and hung the code's fill below the prose's.
#[test]
fn marked_prose_and_code_fill_the_same_band() {
    let color = Color32::from_rgb(200, 40, 40);
    let units = super::Units::parse("Hg `Hg` Hg", None);
    let mut harness = Harness::builder()
        .with_size([800.0, 200.0])
        .with_context_setup(test_document::light)
        .build_ui(move |ui| {
            let marks = super::Marks { ranges: vec![0..2, 3..5], color };
            let id = ui.scope_id().with("marked");
            units.show(ui, id, 0, RenderOptions::default(), [marks]);
        });
    for pixels_per_point in [1.0, 1.25, 1.5] {
        harness.set_pixels_per_point(pixels_per_point);
        harness.run();
        let mut row = None;
        let mut fills = Vec::new();
        for clipped in &harness.output().shapes {
            match &clipped.shape {
                egui::Shape::Text(text) if text.galley.text() == "Hg Hg Hg" => {
                    let top = (text.pos.y * pixels_per_point).round() / pixels_per_point;
                    row = Some((top, top + text.galley.rows[0].row.size.y));
                }
                egui::Shape::Rect(rect) if rect.fill == color => fills.push(rect.rect),
                _ => {}
            }
        }
        let (top, bottom) = row.expect("the line is painted");
        assert_eq!(fills.len(), 2, "one fill for the prose, one for the code ({pixels_per_point})");
        for fill in &fills {
            let off = |a: f32, b: f32| ((a - b) * pixels_per_point).abs();
            assert!(
                off(fill.top(), top) <= 0.5 && off(fill.bottom(), bottom) <= 0.5,
                "fill {fill:?} against the row {top}..{bottom} ({pixels_per_point} ppp)"
            );
        }
        assert!(fills[0].left() < fills[1].left(), "the prose's fill, then the code's");
    }
}

/// Code inside a subscript stands on the row's bottom in its own font, below the prose baseline,
/// and code inside a superscript hangs from the row's top, as the scripts' text does: the line
/// height that puts code on the prose baseline is not theirs.
#[test]
fn code_in_scripts_keeps_their_places() {
    let mut harness = Harness::builder()
        .with_size([800.0, 200.0])
        .with_context_setup(test_document::light)
        .build_ui(|ui| {
            let text = "Hg <sub>`Hg`</sub> <sup>`Hg`</sup>";
            super::render(ui, "scripts", text, RenderOptions::default());
        });
    for pixels_per_point in [1.0, 2.0] {
        harness.set_pixels_per_point(pixels_per_point);
        harness.run();
        let galley = harness
            .output()
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) if text.galley.text() == "Hg Hg Hg" => {
                    Some(Arc::clone(&text.galley))
                }
                _ => None,
            })
            .expect("the line is painted");
        let row = &galley.rows[0].row;
        let (prose, low, high) = (&row.glyphs[0], &row.glyphs[3], &row.glyphs[6]);
        // Glyph positions are rounded to the pixel, so the boxes land within half of one.
        let off = |points: f32| (points * pixels_per_point).abs();
        let low_box_bottom = low.pos.y + low.font_height - low.font_ascent;
        assert!(
            off(row.size.y - low_box_bottom) <= 0.5,
            "subscript code's box ends at {low_box_bottom}, the row at {} ({pixels_per_point} ppp)",
            row.size.y
        );
        assert!(
            (low.pos.y - prose.pos.y) * pixels_per_point > 0.5,
            "subscript code's baseline {} drops below the prose's {} ({pixels_per_point} ppp)",
            low.pos.y,
            prose.pos.y
        );
        assert!(
            off(high.pos.y - high.font_ascent) <= 0.5,
            "superscript code's box starts at {}, the row at 0 ({pixels_per_point} ppp)",
            high.pos.y - high.font_ascent
        );
    }
}
