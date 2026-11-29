//! A step's row opened in place ([`body`]), top to bottom: the call in the code font with "Copy
//! command", why the agent made it, then what it gave back by kind: a command's output and error
//! output, an edit's lines in the diff colours, the lines a read returned, a sub-agent's prompt
//! and report. A cut text says so and offers "Copy what is kept". A row of a conversation read
//! from disk has only the stored start of its call; it says the rest is kept only while Code View
//! runs.
//!
//! Under a row, also while its turn's steps are folded ([`under`]): why the CLI refused the call,
//! how the reviewer answered the agent's request for it, and a notice's "Copy details".
//!
//! Lines are drawn in a scroll area of at most [`LINES_HEIGHT`], only those in view, from the
//! lines [`crate::transcript::details`] split once when the call's detail came. Everything drawn
//! is in memory; nothing is read from the checkout.

use std::ops::Range;

use cv_base::theme::{self, icons, style};
use cv_widgets::buttons;
use cv_widgets::numbers::counted;
use egui::{Color32, Id, Label, RichText, ScrollArea, Shape, Ui};
use review_agent::{FileLines, Hunk, HunkLine, StepKind, ToolInput};
use review_store::{AskOutcome, ChatStep};

use super::rows;
use crate::transcript::details::{Lines, StepDetail};

/// The tallest a block of lines grows before it scrolls: our own bound.
const LINES_HEIGHT: f32 = 320.0;
/// What an opened row of a conversation read from disk says about the rest of its call.
pub(super) const LOADED_NOTE: &str =
    "The whole call and its output are kept until Code View closes.";

/// Whether `step`'s row has more to show than its line.
pub(super) fn opens(step: &ChatStep, detail: Option<&StepDetail>) -> bool {
    let has_detail =
        detail.is_some_and(|detail| detail.input != ToolInput::None || detail.output.is_some());
    !step.is_notice && (!step.input.is_empty() || has_detail)
}

/// The opened body of `step`'s row; `key` names the row, `detail` is its call's detail while the
/// conversation keeps it.
pub(super) fn body(
    ui: &mut Ui,
    key: Id,
    step: &ChatStep,
    kind: StepKind,
    detail: Option<&StepDetail>,
) {
    ui.add_space(style::SPACE_XS);
    let kept = detail.map(StepDetail::call).filter(|call| !call.is_empty());
    let call = kept.as_deref().unwrap_or(&step.input);
    if !call.is_empty() {
        code_block(ui, call);
    }
    if !step.purpose.is_empty() {
        quiet(ui, &step.purpose);
    }
    let Some(detail) = detail else {
        quiet(ui, LOADED_NOTE);
        copy_call(ui, call, kind);
        return;
    };
    if !call.is_empty() {
        copy_call(ui, call, kind);
    }
    let output = detail.output.as_ref();
    let hunks = match (&detail.input, output) {
        (_, Some(output)) if !output.hunks.is_empty() => output.hunks.as_slice(),
        (ToolInput::Edit { hunks, .. }, _) => hunks.as_slice(),
        _ => &[],
    };
    if !hunks.is_empty() {
        heading(ui, &change_heading(step, hunks));
        hunk_lines(ui, key.with("hunks"), hunks);
        return;
    }
    match &detail.input {
        ToolInput::Write { .. } => {
            heading(ui, &format!("{} · +{}", step.detail, detail.shown.input.lines.len()));
            added_lines(ui, key.with("written"), &detail.shown.input);
        }
        ToolInput::Agent { .. } => {
            heading(ui, "Prompt");
            text_lines(ui, key.with("prompt"), &detail.shown.input);
            if output.is_some() {
                heading(ui, "Report");
                text_lines(ui, key.with("report"), &detail.shown.output);
            }
        }
        _ => {
            let Some(output) = output else {
                return;
            };
            let lines = &detail.shown.output;
            let read = output.file_lines.filter(|_| kind == StepKind::Read);
            heading(
                ui,
                &read.map_or_else(|| output_heading(output.exit_code, lines), read_heading),
            );
            text_lines(ui, key.with("output"), lines);
            if !detail.shown.stderr.lines.is_empty() {
                heading(ui, "Error output");
                text_lines(ui, key.with("stderr"), &detail.shown.stderr);
            }
        }
    }
}

/// Whether [`under`] draws anything for `step`.
pub(super) fn has_under(step: &ChatStep) -> bool {
    step.refused.is_some() || step.asked.is_some() || step.is_notice
}

/// The lines under `step`'s row that never fold away: the refusal, the answered request, a
/// notice's "Copy details".
pub(super) fn under(ui: &mut Ui, step: &ChatStep, detail: Option<&StepDetail>) {
    if let Some(reason) = &step.refused {
        let reason = if reason.trim().is_empty() { "The CLI refused this call." } else { reason };
        rows::marked_line(ui, icons::WARNING, reason, true);
    }
    if let Some(asked) = &step.asked {
        quiet(ui, &outcome_text(asked));
    }
    if step.is_notice {
        if buttons::subtle(ui, icons::COPY, "Copy details").clicked() {
            ui.ctx().copy_text(notice_details(step, detail));
        }
        ui.add_space(style::SPACE_XS);
    }
}

/// How the reviewer answered the agent's request.
pub(super) fn outcome_text(outcome: &AskOutcome) -> String {
    match outcome {
        AskOutcome::Allowed => "Allowed by you".to_owned(),
        AskOutcome::AllowedForSession => "Allowed for this conversation".to_owned(),
        AskOutcome::Denied(reason) if reason.trim().is_empty() => "Denied by you".to_owned(),
        AskOutcome::Denied(reason) => format!("Denied by you: {reason}"),
        AskOutcome::Answered(answers) => format!("Answered: {answers}"),
        AskOutcome::Unanswered => "Not answered".to_owned(),
    }
}

/// A notice's text and what it is about, as "Copy details" copies them.
fn notice_details(step: &ChatStep, detail: Option<&StepDetail>) -> String {
    let kept = detail.map(StepDetail::call).filter(|call| !call.is_empty());
    match kept.as_deref().or((!step.input.is_empty()).then_some(step.input.as_str())) {
        Some(about) => format!("{}\n\n{about}", step.detail),
        None => step.detail.clone(),
    }
}

/// "Output · exit 1 · 214 lines", without the exit when it is not known.
pub(super) fn output_heading(exit_code: Option<i32>, lines: &Lines) -> String {
    let count = counted(lines.lines.len(), "line", "lines");
    match exit_code {
        Some(code) => format!("Output · exit {code} · {count}"),
        None => format!("Output · {count}"),
    }
}

/// "Lines 10–40 of 200".
fn read_heading(lines: FileLines) -> String {
    let end = lines.start.saturating_add(lines.count.saturating_sub(1));
    format!("Lines {}–{end} of {}", lines.start, lines.total)
}

/// "src/a.rs · +3 −1": the step's counts, else those of its hunks.
fn change_heading(step: &ChatStep, hunks: &[Hunk]) -> String {
    let (added, removed) = match (step.added, step.removed) {
        (None, None) => Hunk::counts(hunks),
        (added, removed) => (added.unwrap_or(0), removed.unwrap_or(0)),
    };
    format!("{} · +{added} −{removed}", step.detail)
}

/// "Showing the first and last part of 214 lines."
pub(super) fn cut_note(lines: usize) -> String {
    format!("Showing the first and last part of {}.", counted(lines, "line", "lines"))
}

/// The call in the code font on a tinted block, selectable.
fn code_block(ui: &mut Ui, text: &str) {
    let palette = theme::palette(ui.ctx());
    let code = theme::fonts::code_font(style::SMALL_SIZE);
    egui::Frame::new()
        .fill(palette.surface_subtle)
        .corner_radius(style::RADIUS_CONTROL)
        .inner_margin(egui::Margin::same(style::SPACE_S as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let text = RichText::new(text).font(code).color(palette.text);
            ui.add(Label::new(text).selectable(true).wrap());
        });
    ui.add_space(style::SPACE_XS);
}

/// "Copy command" (or "Copy input" for a call that is no command), which copies `call`.
fn copy_call(ui: &mut Ui, call: &str, kind: StepKind) {
    let label = if kind == StepKind::Run { "Copy command" } else { "Copy input" };
    if buttons::subtle(ui, icons::COPY, label).clicked() {
        ui.ctx().copy_text(call.to_owned());
    }
    ui.add_space(style::SPACE_XS);
}

/// A small heading over a block.
fn heading(ui: &mut Ui, text: &str) {
    let palette = theme::palette(ui.ctx());
    ui.add_space(style::SPACE_XS);
    ui.label(RichText::new(text).size(style::SMALL_SIZE).strong().color(palette.text_secondary));
    ui.add_space(style::SPACE_XS);
}

/// `text` in the secondary colour, wrapped.
fn quiet(ui: &mut Ui, text: &str) {
    let palette = theme::palette(ui.ctx());
    let text = RichText::new(text).size(style::SMALL_SIZE).color(palette.text_secondary);
    ui.add(Label::new(text).wrap());
    ui.add_space(style::SPACE_XS);
}

/// The lines of a text, with the cut note above them when the text was cut.
fn text_lines(ui: &mut Ui, id: Id, lines: &Lines) {
    cut(ui, lines);
    scrolled(ui, id, lines.lines.len(), |ui, range| {
        for line in lines.lines.get(range).unwrap_or_default() {
            code_line(ui, line, None);
        }
    });
}

/// A written file's lines, each one added.
fn added_lines(ui: &mut Ui, id: Id, lines: &Lines) {
    let fill = theme::palette(ui.ctx()).diff_added_line;
    cut(ui, lines);
    scrolled(ui, id, lines.lines.len(), |ui, range| {
        for line in lines.lines.get(range).unwrap_or_default() {
            code_line(ui, &format!("+ {line}"), Some(fill));
        }
    });
}

/// The hunks' lines: added ones on the added colour, removed ones on the removed colour, context
/// plain; each marked with "+", "−" or a space, so the colour is not the only sign.
fn hunk_lines(ui: &mut Ui, id: Id, hunks: &[Hunk]) {
    let palette = theme::palette(ui.ctx());
    let count = hunks.iter().map(|hunk| hunk.lines.len()).sum();
    scrolled(ui, id, count, |ui, range| {
        let lines = hunks.iter().flat_map(|hunk| &hunk.lines);
        for line in lines.skip(range.start).take(range.len()) {
            let (text, fill) = match line {
                HunkLine::Added(text) => (format!("+ {text}"), Some(palette.diff_added_line)),
                HunkLine::Removed(text) => (format!("− {text}"), Some(palette.diff_deleted_line)),
                HunkLine::Context(text) => (format!("  {text}"), None),
            };
            code_line(ui, &text, fill);
        }
    });
}

/// The cut note with "Copy what is kept", when `lines` were cut.
fn cut(ui: &mut Ui, lines: &Lines) {
    if !lines.is_cut {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = style::SPACE_M;
        let palette = theme::palette(ui.ctx());
        let note = cut_note(lines.lines.len());
        ui.label(RichText::new(note).size(style::SMALL_SIZE).color(palette.text_secondary));
        if buttons::subtle(ui, icons::COPY, "Copy what is kept").clicked() {
            ui.ctx().copy_text(lines.kept());
        }
    });
    ui.add_space(style::SPACE_XS);
}

/// `count` lines of the code font in a scroll area of at most [`LINES_HEIGHT`]; `add` draws the
/// lines of the range in view.
fn scrolled(ui: &mut Ui, id: Id, count: usize, add: impl FnOnce(&mut Ui, Range<usize>)) {
    if count == 0 {
        return;
    }
    let code = theme::fonts::code_font(style::SMALL_SIZE);
    let height = ui.fonts_mut(|fonts| fonts.row_height(&code));
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        ScrollArea::vertical()
            .id_salt(id)
            .max_height(LINES_HEIGHT)
            .auto_shrink([false, true])
            .show_rows(ui, height, count, add);
    });
    ui.add_space(style::SPACE_XS);
}

/// One line in the code font, cut at the column's edge (the whole line on hover), on `fill`
/// across the column when given.
fn code_line(ui: &mut Ui, text: &str, fill: Option<Color32>) {
    let palette = theme::palette(ui.ctx());
    let code = theme::fonts::code_font(style::SMALL_SIZE);
    let background = ui.painter().add(Shape::Noop);
    let response =
        ui.add(Label::new(RichText::new(text).font(code).color(palette.text)).truncate());
    if let Some(fill) = fill {
        let rect = egui::Rect::from_x_y_ranges(ui.max_rect().x_range(), response.rect.y_range());
        ui.painter().set(background, Shape::rect_filled(rect, 0.0, fill));
    }
}

#[cfg(test)]
mod tests {
    use review_agent::{Bounded, FileLines, Hunk};
    use review_store::{AskOutcome, ChatStep};

    use super::{
        LOADED_NOTE, change_heading, cut_note, notice_details, opens, outcome_text, output_heading,
        read_heading,
    };
    use crate::transcript::details::{Lines, StepDetail};

    #[test]
    fn the_headings_name_the_exit_the_lines_and_the_change() {
        let lines = Lines::of(&Bounded::of("one\ntwo\nthree\n", 100, 0));
        assert_eq!(output_heading(Some(1), &lines), "Output · exit 1 · 3 lines");
        assert_eq!(output_heading(None, &Lines::default()), "Output · 0 lines");
        let read = FileLines { start: 10, count: 31, total: 200 };
        assert_eq!(read_heading(read), "Lines 10–40 of 200");
        let step = ChatStep { detail: "src/a.rs".into(), ..ChatStep::default() };
        let hunks = [Hunk::from_edit("a\nb", "c")];
        assert_eq!(change_heading(&step, &hunks), "src/a.rs · +1 −2", "counted from the hunks");
        let counted = ChatStep { added: Some(4), ..step };
        assert_eq!(change_heading(&counted, &hunks), "src/a.rs · +4 −0");
    }

    #[test]
    fn a_cut_text_says_so() {
        assert_eq!(cut_note(214), "Showing the first and last part of 214 lines.");
        assert_eq!(LOADED_NOTE, "The whole call and its output are kept until Code View closes.");
    }

    #[test]
    fn an_answered_request_reads_as_what_happened() {
        let texts = [
            AskOutcome::Allowed,
            AskOutcome::AllowedForSession,
            AskOutcome::Denied("Not on main".into()),
            AskOutcome::Denied(String::new()),
            AskOutcome::Answered("Rust, Go".into()),
            AskOutcome::Unanswered,
        ]
        .map(|outcome| outcome_text(&outcome));
        assert_eq!(
            texts,
            [
                "Allowed by you",
                "Allowed for this conversation",
                "Denied by you: Not on main",
                "Denied by you",
                "Answered: Rust, Go",
                "Not answered",
            ]
        );
    }

    /// A row opens when it keeps its input or the conversation keeps its call; a notice never
    /// opens, it copies its details.
    #[test]
    fn a_row_opens_when_there_is_more_to_show() {
        let bare = ChatStep::default();
        assert!(!opens(&bare, None));
        assert!(!opens(&bare, Some(&StepDetail::default())), "a detail with nothing in it");
        let stored = ChatStep { input: "git log".into(), ..ChatStep::default() };
        assert!(opens(&stored, None), "a loaded row opens to its stored input");
        let notice = ChatStep {
            detail: "Code View cannot answer it.".into(),
            input: "{}".into(),
            is_notice: true,
            ..ChatStep::default()
        };
        assert!(!opens(&notice, None));
        assert_eq!(notice_details(&notice, None), "Code View cannot answer it.\n\n{}");
        let plain = ChatStep { input: String::new(), ..notice };
        assert_eq!(notice_details(&plain, None), "Code View cannot answer it.");
    }
}
