//! How rendered text is set: the text format of each run, one layout job per stretch of runs
//! with links resolved and changed words filled, and the one-line sizes table columns plan with.

use std::ops::Range;

use cv_base::theme::fonts::LineMetrics;
use cv_base::theme::{self, Palette};
use egui::text::{LayoutJob, TextFormat};
use egui::{Align, Color32, FontFamily, FontId, Stroke, vec2};

use super::links::is_url;
use super::{CODE_SIZE_DELTA, Marks};
use crate::images::{self, ImageBase};
use crate::parse::{HtmlMark, Inline, Run, Style};
use crate::{InApp, LinkResolver, ResolvedLink};

/// Subscript and superscript are set at three quarters of the text around them.
pub const SCRIPT_SCALE: f32 = 0.75;

/// How the text of one block looks.
#[derive(Clone, Copy)]
pub(super) struct Look {
    pub size: f32,
    pub strong: bool,
    pub color: Color32,
}

/// One block's text as laid out: per run where it ends in the galley text and how its link resolves.
pub(super) struct Laid {
    pub job: LayoutJob,
    pub run_ends: Vec<usize>,
    /// The code spans and keys as byte ranges of the galley text, with their fills (painted by
    /// [`super::chips`]).
    pub chips: Vec<Fill>,
    /// The marked words as byte ranges of the galley text, with their fills (painted by
    /// [`super::chips::paint_marks`]).
    pub marks: Vec<Fill>,
}

/// The text of `runs` as screen readers get it: the galley's text also holds the links' icon
/// glyphs, which read as nothing.
pub(super) fn spoken_text(runs: &[Run]) -> String {
    runs.iter().map(|run| run.text.as_str()).collect()
}

/// What setting text needs from the renderer, borrowed for one block.
pub(super) struct Typesetter<'a> {
    pub palette: &'a Palette,
    /// Multiplies every size.
    pub scale: f32,
    /// What the screen knows about link targets; `None` opens URLs in the browser.
    pub links: Option<&'a dyn LinkResolver>,
    /// Where relative image paths point (a repository file); `None` for comments.
    pub images: Option<ImageBase>,
}

impl Typesetter<'_> {
    /// A design-token length at this scale.
    fn px(&self, length: f32) -> f32 {
        length * self.scale
    }

    /// How each run's link shows; `None` for text and for references nothing resolves.
    pub(super) fn resolve_links(&self, runs: &[Run]) -> Vec<Option<ResolvedLink>> {
        runs.iter()
            .map(|run| {
                let target = run.style.link.as_deref()?;
                let resolved = self.links.and_then(|links| links.resolve(target));
                resolved.or_else(|| {
                    is_url(target).then(|| ResolvedLink {
                        web_url: target.to_owned(),
                        in_app: InApp::No,
                        icon: None,
                        title: None,
                    })
                })
            })
            .collect()
    }

    /// The galley text of `runs`; a link with an icon gets the glyph and a thin space before it.
    /// `marks` (byte ranges of the runs' text) get their fills.
    pub(super) fn layout_job(
        &self,
        ctx: &egui::Context,
        runs: &[Run],
        look: Look,
        hovered: Option<usize>,
        links: &[Option<ResolvedLink>],
        marks: &[Fill],
    ) -> Laid {
        let font = FontId::proportional(look.size);
        let prose = theme::fonts::line_metrics(ctx, &FontId::new(look.size, family(look.strong)));
        let mut job = LayoutJob {
            // A line of only code is as tall as a line of prose, so it sits on the same baseline.
            first_row_min_height: ctx.fonts_mut(|fonts| fonts.row_height(&font)),
            ..LayoutJob::default()
        };
        let mut run_ends = Vec::with_capacity(runs.len());
        let mut chips = Vec::new();
        let mut filled = Vec::new();
        let mut offset = 0;
        for (index, run) in runs.iter().enumerate() {
            let link = links.get(index).and_then(Option::as_ref);
            let mut format = self.format(&run.style, look, hovered == Some(index), link.is_some());
            let chip = self.chip(&run.style);
            // A script keeps its place at the row's top or bottom (`format`), code in it too.
            if chip.is_some() && !is_script(&run.style) {
                code_on_baseline(ctx, &mut format, prose);
            }
            if let Some(icon) = link.and_then(|link| link.icon) {
                let mut icon_format = format.clone();
                icon_format.underline = Stroke::NONE;
                job.append(&format!("{icon}\u{2009}"), 0.0, icon_format);
            }
            let start = job.text.len();
            append_marked(&mut job, &run.text, offset, marks, &format, &mut filled);
            if let Some(color) = chip {
                chips.push((start..job.text.len(), color));
            }
            offset += run.text.len();
            run_ends.push(job.text.len());
        }
        Laid { job, run_ends, chips, marks: filled }
    }

    pub(super) fn format(
        &self,
        style: &Style,
        look: Look,
        hovered: bool,
        is_link: bool,
    ) -> TextFormat {
        let family = family(look.strong || style.strong);
        let color = if is_link { self.palette.accent } else { look.color };
        let size = if is_script(style) { look.size * SCRIPT_SCALE } else { look.size };
        let mut format = TextFormat {
            font_id: FontId::new(size, family),
            color,
            italics: style.emphasis,
            // egui has no baseline shift: superscript sits at the row's top, subscript at its bottom.
            valign: if style.html.has(HtmlMark::Superscript) { Align::TOP } else { Align::BOTTOM },
            ..TextFormat::default()
        };
        if style.strike {
            format.strikethrough = Stroke::new(1.0, color);
        }
        if hovered || style.html.has(HtmlMark::Underline) {
            format.underline = Stroke::new(1.0, color);
        }
        if self.chip(style).is_some() {
            format.font_id = theme::fonts::code_font(size - self.px(CODE_SIZE_DELTA));
        }
        format
    }

    /// The fill of a code span or a key; `None` for other text.
    fn chip(&self, style: &Style) -> Option<Color32> {
        if style.html.has(HtmlMark::Kbd) {
            Some(self.palette.pressed)
        } else {
            style.code.then_some(self.palette.hover)
        }
    }

    /// The size of a table cell on one line: its text stretches and its images side by side.
    /// The changed-word fill does not change it.
    pub(super) fn measure_cell(
        &self,
        ctx: &egui::Context,
        cell: &Inline,
        look: Look,
        image_width: f32,
    ) -> egui::Vec2 {
        let mut size = egui::Vec2::ZERO;
        let mut add = |part: egui::Vec2| size = vec2(size.x + part.x, size.y.max(part.y));
        for stretch in
            cell.runs.split(|run| run.style.image.is_some()).filter(|stretch| !stretch.is_empty())
        {
            let links = self.resolve_links(stretch);
            let job = self.layout_job(ctx, stretch, look, None, &links, &[]).job;
            add(ctx.fonts_mut(|fonts| fonts.layout_job(job)).size());
        }
        for spec in cell.runs.iter().filter_map(|run| run.style.image.as_deref()) {
            add(images::measure(ctx, spec, self.images, image_width, self.scale));
        }
        size
    }

    /// How wide a table cell's longest word is (by characters, in its run's font), so a column
    /// keeps identifiers whole where it can; images count whole.
    pub(super) fn longest_word(
        &self,
        ctx: &egui::Context,
        cell: &Inline,
        look: Look,
        image_width: f32,
    ) -> f32 {
        let word = cell
            .runs
            .iter()
            .filter(|run| run.style.image.is_none())
            .flat_map(|run| run.text.split_whitespace().map(move |word| (word, run)))
            .max_by_key(|(word, _)| word.chars().count());
        let text = word.map_or(0.0, |(word, run)| {
            let mut job = LayoutJob::default();
            job.append(word, 0.0, self.format(&run.style, look, false, run.style.link.is_some()));
            ctx.fonts_mut(|fonts| fonts.layout_job(job)).size().x
        });
        cell.runs
            .iter()
            .filter_map(|run| run.style.image.as_deref())
            .map(|spec| images::measure(ctx, spec, self.images, image_width, self.scale).x)
            .fold(text, f32::max)
    }
}

fn family(strong: bool) -> FontFamily {
    if strong { theme::fonts::semibold() } else { FontFamily::Proportional }
}

/// Whether `style` sets a sub- or superscript.
fn is_script(style: &Style) -> bool {
    style.html.has(HtmlMark::Subscript) || style.html.has(HtmlMark::Superscript)
}

/// Sets `format`, a code span's or a key's, on the baseline of the prose beside it in one row,
/// whose font has the metrics `prose`: the line height `on_baseline` solves for. The rendered
/// comment and the rich editor both set their code with it.
pub fn code_on_baseline(ctx: &egui::Context, format: &mut TextFormat, prose: LineMetrics) {
    let code = theme::fonts::line_metrics(ctx, &format.font_id);
    format.line_height = Some(on_baseline(code, prose));
}

/// The line height that puts a section in a font with `code`'s metrics on the baseline of
/// `prose` when both are bottom-aligned in one row. egui centres a section's font box in the
/// section's line height and aligns the line height to the row's bottom (`galley_from_rows` in
/// epaint), so the section's baseline sits `(line height + box height) / 2 - ascent` above the
/// row's bottom; the prose's sits `below()` above it. Solved for the line height, this holds for
/// every row height and every pair of ascents, descents and line gaps, which bottom-aligning the
/// fonts' own boxes did only for fonts with equal descents.
fn on_baseline(code: LineMetrics, prose: LineMetrics) -> f32 {
    (code.height + 2.0 * (prose.below() - code.below())).max(1.0)
}

/// A part of a block's text and its fill.
pub type Fill = (Range<usize>, Color32);

/// The fills of the layers `marks` over `span` of a block's text, relative to its start, in order
/// and not overlapping: where layers overlap, a later one is blended over an earlier one.
pub(super) fn layer(marks: &[Marks], span: Range<usize>) -> Vec<Fill> {
    let ranges = || marks.iter().flat_map(|layer| layer.ranges.iter());
    let mut cuts: Vec<usize> = ranges()
        .map(|range| range.start.max(span.start)..range.end.min(span.end))
        .filter(|range| !range.is_empty())
        .flat_map(|range| [range.start, range.end])
        .collect();
    cuts.sort_unstable();
    cuts.dedup();
    let mut fills: Vec<Fill> = Vec::new();
    for window in cuts.windows(2) {
        let (from, to) = (window[0], window[1]);
        let covering = marks.iter().filter(|layer| {
            layer.ranges.iter().any(|range| range.start <= from && range.end >= to)
        });
        let Some(color) = covering.fold(None, |below: Option<Color32>, layer| {
            Some(below.map_or(layer.color, |below| below.blend(layer.color)))
        }) else {
            continue;
        };
        let range = from - span.start..to - span.start;
        match fills.last_mut() {
            Some((last, fill)) if last.end == range.start && *fill == color => last.end = range.end,
            _ => fills.push((range, color)),
        }
    }
    fills
}

/// Appends `text` in `format`, whose first byte is byte `offset` of its block's text, and adds the parts of
/// it inside `marks` to `filled` as byte ranges of the galley text. They are painted from the
/// laid-out rows, not as egui's section background: that fills a section's line box, which for
/// code is the line height that puts it on the prose baseline, so a marked code span's fill would
/// hang below the marked prose beside it.
fn append_marked(
    job: &mut LayoutJob,
    text: &str,
    offset: usize,
    marks: &[Fill],
    format: &TextFormat,
    filled: &mut Vec<Fill>,
) {
    let (end, base) = (offset + text.len(), job.text.len());
    let mut position = offset;
    for (range, color) in marks.iter().filter(|(range, _)| range.start < end && range.end > offset)
    {
        let (start, stop) = (range.start.max(offset), range.end.min(end));
        if start < position
            || !text.is_char_boundary(start - offset)
            || !text.is_char_boundary(stop - offset)
        {
            continue;
        }
        filled.push((base + start - offset..base + stop - offset, *color));
        position = stop;
    }
    job.append(text, 0.0, format.clone());
}

#[cfg(test)]
mod tests {
    use egui::Color32;

    use super::layer;
    use crate::Marks;

    /// One layer: `range` filled with `color`.
    fn layer_of(range: std::ops::Range<usize>, color: Color32) -> Marks {
        Marks { ranges: vec![range], color }
    }

    /// A later layer of marks is blended over an earlier one where they overlap, and the fills
    /// come relative to the part of the text asked for.
    #[test]
    fn later_layers_blend_over_earlier_ones() {
        let (red, amber) =
            (Color32::from_rgb(200, 0, 0), Color32::from_rgba_unmultiplied(250, 180, 0, 90));
        let marks = [layer_of(0..6, red), layer_of(4..8, amber)];
        let both = red.blend(amber);
        assert_eq!(layer(&marks, 0..10), [(0..4, red), (4..6, both), (6..8, amber)]);
        assert_eq!(layer(&marks, 5..7), [(0..1, both), (1..2, amber)]);
        assert_eq!(layer(&marks[..1], 6..9), [], "nothing marked there");
    }
}
