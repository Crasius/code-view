//! A step's row opened in place ([`body`]), top to bottom: the call in the code font with "Copy
//! command", why the agent made it, then what it gave back by kind: a command's output and error
//! output, an edit's lines in the diff colours, the lines a read returned, a sub-agent's prompt
//! and report. A cut text says so, marks the cut with how much was left out and offers "Copy what
//! is kept"; the length of the whole text is not known, so no count names it. A row of a
//! conversation read from disk has only the stored start of its call; it says the rest is kept
//! only while Code View runs. A row whose detail left for the memory bound says only its start is
//! kept. Each copy button reads "Copied" for a moment after a click.
//!
//! Under a row, also while its turn's steps are folded ([`under`]): why the CLI refused the call,
//! how the reviewer answered the agent's request for it, and a notice's "Copy details".
//!
//! Lines are drawn in a scroll area of at most [`LINES_HEIGHT`], only those in view, from the
//! lines [`crate::transcript::details`] split once when the call's detail came. Everything drawn
//! is in memory; nothing is read from the checkout.

use std::ops::Range;

use cv_base::theme::{self, icons, style};
use cv_widgets::numbers::counted;
use cv_widgets::{buttons, copy_chip};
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

/// What an opened row says when its call's detail left for the bound while Code View runs.
pub(super) const DROPPED_NOTE: &str =
    "Only the start of this call is kept: Code View keeps the whole of its latest calls only.";

/// The note of a row without its call's detail: `dropped` when the detail came and left for the
/// bound, else the row is of a conversation read from disk.
pub(super) fn missing_note(dropped: bool) -> &'static str {
    if dropped { DROPPED_NOTE } else { LOADED_NOTE }
}

/// The opened body of `step`'s row; `key` names the row, `detail` is its call's detail while the
/// conversation keeps it, `dropped` whether it came and left for the bound.
pub(super) fn body(
    ui: &mut Ui,
    key: Id,
    step: &ChatStep,
    kind: StepKind,
    detail: Option<&StepDetail>,
    dropped: bool,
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
        quiet(ui, missing_note(dropped));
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
            heading(ui, &write_heading(&step.detail, &detail.shown.input));
            added_lines(ui, key.with("written"), &detail.shown.input);
        }
        ToolInput::Agent { .. } => {
            heading(ui, "Prompt");
            text_lines(ui, key.with("prompt"), &detail.shown.input, "prompt");
            if output.is_some() {
                heading(ui, "Report");
                text_lines(ui, key.with("report"), &detail.shown.output, "report");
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
            text_lines(ui, key.with("output"), lines, "output");
            if !detail.shown.stderr.lines.is_empty() {
                heading(ui, "Error output");
                text_lines(ui, key.with("stderr"), &detail.shown.stderr, "error output");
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
        copy_button(ui, "Copy details", || notice_details(step, detail));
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

/// "Output · exit 1 · 214 lines", without the exit when it is not known and without the count for
/// a cut output, whose whole length is not known.
pub(super) fn output_heading(exit_code: Option<i32>, lines: &Lines) -> String {
    let mut parts = vec!["Output".to_owned()];
    parts.extend(exit_code.map(|code| format!("exit {code}")));
    if !lines.is_cut() {
        parts.push(counted(lines.lines.len(), "line", "lines"));
    }
    parts.join(" · ")
}

/// "src/new.rs · +12" for a written file, the path alone when its content was cut.
fn write_heading(path: &str, lines: &Lines) -> String {
    if lines.is_cut() { path.to_owned() } else { format!("{path} · +{}", lines.lines.len()) }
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
    counts_heading(&step.detail, added, removed)
}

/// "src/a.rs · +3 −1"; the request cards ([`crate::turns`]) head a file change with it too.
pub(in crate::turns) fn counts_heading(path: &str, added: u32, removed: u32) -> String {
    format!("{path} · +{added} −{removed}")
}

/// "Showing the first and last part of the output." for the cut text `what`; the whole text's
/// length is not known, so the note names none.
pub(super) fn cut_note(what: &str) -> String {
    format!("Showing the first and last part of the {what}.")
}

/// The call in the code font on a tinted block, selectable.
fn code_block(ui: &mut Ui, text: &str) {
    let fill = theme::palette(ui.ctx()).surface_subtle;
    code_frame(ui, fill, |ui| code_text(ui, text));
}

/// A block on `fill` the width of its column, its content laid in by `add`; the request cards
/// ([`crate::turns`]) hold a command in it on their own tint.
pub(in crate::turns) fn code_frame(ui: &mut Ui, fill: Color32, add: impl FnOnce(&mut Ui)) {
    egui::Frame::new()
        .fill(fill)
        .corner_radius(style::RADIUS_CONTROL)
        .inner_margin(egui::Margin::same(style::SPACE_S as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
    ui.add_space(style::SPACE_XS);
}

/// `text` in the code font, selectable and wrapped.
pub(in crate::turns) fn code_text(ui: &mut Ui, text: &str) {
    let palette = theme::palette(ui.ctx());
    let code = theme::fonts::code_font(style::SMALL_SIZE);
    ui.add(Label::new(RichText::new(text).font(code).color(palette.text)).selectable(true).wrap());
}

/// "Copy command" (or "Copy input" for a call that is no command), which copies `call`.
fn copy_call(ui: &mut Ui, call: &str, kind: StepKind) {
    let label = if kind == StepKind::Run { "Copy command" } else { "Copy input" };
    copy_button(ui, label, || call.to_owned());
    ui.add_space(style::SPACE_XS);
}

/// A subtle copy button that reads "Copied" for a moment after a click; copies `text`.
fn copy_button(ui: &mut Ui, label: &str, text: impl FnOnce() -> String) {
    // Keyed before the button exists: its label depends on the confirmation.
    let id = ui.next_auto_id();
    let copy = if copy_chip::is_showing_copied(ui, id) {
        buttons::subtle(ui, icons::CHECK, "Copied")
    } else {
        buttons::subtle(ui, icons::COPY, label)
    };
    if copy.clicked() {
        copy_chip::mark_copied(ui.ctx(), id, text());
    }
}

/// A small heading over a block.
fn heading(ui: &mut Ui, text: &str) {
    let palette = theme::palette(ui.ctx());
    ui.add_space(style::SPACE_XS);
    ui.label(RichText::new(text).size(style::SMALL_SIZE).strong().color(palette.text_secondary));
    ui.add_space(style::SPACE_XS);
}

/// `text` in the secondary colour, wrapped; the request cards ([`crate::turns`]) use it too.
pub(in crate::turns) fn quiet(ui: &mut Ui, text: &str) {
    let palette = theme::palette(ui.ctx());
    let text = RichText::new(text).size(style::SMALL_SIZE).color(palette.text_secondary);
    ui.add(Label::new(text).wrap());
    ui.add_space(style::SPACE_XS);
}

/// The lines of the text `what`, with the cut note above them when the text was cut; the line
/// that marks the cut is muted.
fn text_lines(ui: &mut Ui, id: Id, lines: &Lines, what: &str) {
    let palette = theme::palette(ui.ctx());
    cut(ui, lines, what);
    scrolled(ui, id, lines.lines.len(), |ui, range| {
        for (index, line) in range.clone().zip(lines.lines.get(range).unwrap_or_default()) {
            let color =
                if lines.gap == Some(index) { palette.text_secondary } else { palette.text };
            code_line(ui, line, None, color);
        }
    });
}

/// A written file's lines, each one added; the line that marks a cut is muted.
fn added_lines(ui: &mut Ui, id: Id, lines: &Lines) {
    let palette = theme::palette(ui.ctx());
    cut(ui, lines, "file");
    scrolled(ui, id, lines.lines.len(), |ui, range| {
        for (index, line) in range.clone().zip(lines.lines.get(range).unwrap_or_default()) {
            if lines.gap == Some(index) {
                code_line(ui, line, None, palette.text_secondary);
            } else {
                code_line(ui, &format!("+ {line}"), Some(palette.diff_added_line), palette.text);
            }
        }
    });
}

/// The hunks' lines: added ones on the added colour, removed ones on the removed colour, context
/// plain; each marked with "+", "−" or a space, so the colour is not the only sign. The request
/// cards ([`crate::turns`]) paint a file change the agent asks for with it.
pub(in crate::turns) fn hunk_lines(ui: &mut Ui, id: Id, hunks: &[Hunk]) {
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
            code_line(ui, &text, fill, palette.text);
        }
    });
}

/// The cut note of the text `what` with "Copy what is kept", when `lines` were cut.
fn cut(ui: &mut Ui, lines: &Lines, what: &str) {
    if !lines.is_cut() {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = style::SPACE_M;
        let palette = theme::palette(ui.ctx());
        let note = cut_note(what);
        ui.label(RichText::new(note).size(style::SMALL_SIZE).color(palette.text_secondary));
        copy_button(ui, "Copy what is kept", || lines.kept());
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

/// One line in the code font and `color`, cut at the column's edge (the whole line on hover), on
/// `fill` across the column when given.
fn code_line(ui: &mut Ui, text: &str, fill: Option<Color32>, color: Color32) {
    let code = theme::fonts::code_font(style::SMALL_SIZE);
    let background = ui.painter().add(Shape::Noop);
    let response = ui.add(Label::new(RichText::new(text).font(code).color(color)).truncate());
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
        DROPPED_NOTE, LOADED_NOTE, change_heading, cut_note, missing_note, notice_details, opens,
        outcome_text, output_heading, read_heading, write_heading,
    };
    use crate::transcript::details::{Lines, StepDetail};

    #[test]
    fn the_headings_name_the_exit_the_lines_and_the_change() {
        let lines = Lines::of(&Bounded::of("one\ntwo\nthree\n", 100, 0));
        assert_eq!(output_heading(Some(1), &lines), "Output · exit 1 · 3 lines");
        assert_eq!(output_heading(None, &Lines::default()), "Output · 0 lines");
        assert_eq!(write_heading("src/new.rs", &lines), "src/new.rs · +3");
        let read = FileLines { start: 10, count: 31, total: 200 };
        assert_eq!(read_heading(read), "Lines 10–40 of 200");
        let step = ChatStep { detail: "src/a.rs".into(), ..ChatStep::default() };
        let hunks = [Hunk::from_edit("a\nb", "c")];
        assert_eq!(change_heading(&step, &hunks), "src/a.rs · +1 −2", "counted from the hunks");
        let counted = ChatStep { added: Some(4), ..step };
        assert_eq!(change_heading(&counted, &hunks), "src/a.rs · +4 −0");
    }

    /// Regression: a cut text's note and headings counted the kept lines as if they were the
    /// whole text's; the whole length is not known, so a cut text names no count.
    #[test]
    fn a_cut_text_says_so_without_a_count_it_cannot_know() {
        let cut = Lines::of(&Bounded::of(&"line\n".repeat(10_000), 12, 8));
        assert_eq!(cut_note("output"), "Showing the first and last part of the output.");
        assert_eq!(output_heading(Some(2), &cut), "Output · exit 2");
        assert_eq!(output_heading(None, &cut), "Output");
        assert_eq!(write_heading("src/new.rs", &cut), "src/new.rs");
    }

    /// Regression: a live call whose detail left for the bound said it was kept until Code View
    /// closes; only a conversation read from disk says that.
    #[test]
    fn a_row_without_its_detail_says_why() {
        assert_eq!(missing_note(false), LOADED_NOTE);
        assert_eq!(missing_note(true), DROPPED_NOTE);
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
