//! One step's row: its status icon, its verb, the call in the code font and a short note at its
//! end (a failed command's exit code, the lines read, the lines changed, a sub-agent's type), in
//! one line. The texts come from [`row_text`] without egui, so they are tested as text. A step
//! that keeps no input reads as rows did before inputs were kept, byte for byte.
//!
//! A row that has more to show is one focusable control (click, Enter or Space) with a caret at
//! its end; screen readers get its whole text, its status and whether it is expanded.

use std::fmt::Write as _;

use cv_base::theme::{self, icons, style};
use cv_widgets::{elide, focus, row, states};
use egui::{
    Align2, Color32, FontId, Id, Rect, Response, RichText, Sense, Ui, WidgetInfo, pos2, vec2,
};
use review_agent::{StepKind, ToolInput};
use review_store::{ChatStep, ChatStepKind};

use super::Phase;
use crate::transcript::details::StepDetail;

/// Height of a step row: a small icon with even room above and below.
const STEP_ROW: f32 = icons::SIZE + style::SPACE_S;

/// A step's state as its row shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Status {
    Done,
    Running,
    Failed,
}

/// What a row says: "Ran" and "cargo test", then "exit 2" in the error colour.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RowText {
    pub(super) verb: String,
    pub(super) detail: String,
    pub(super) trailing: Option<Trailing>,
}

/// The short note at a row's end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Trailing {
    pub(super) text: String,
    pub(super) is_error: bool,
}

impl RowText {
    /// The whole row as one text, for screen readers and the tooltip: "Ran cargo test · exit 2".
    pub(super) fn label(&self) -> String {
        let mut label = if self.verb.is_empty() {
            self.detail.clone()
        } else {
            format!("{} {}", self.verb, self.detail)
        };
        if let Some(trailing) = &self.trailing {
            // Writing to a String cannot fail.
            let _infallible = write!(label, " · {}", trailing.text);
        }
        label
    }
}

/// The texts of `step`'s row; `detail` is its call's detail while the conversation keeps it.
pub(super) fn row_text(step: &ChatStep, detail: Option<&StepDetail>, is_running: bool) -> RowText {
    let kind = kind_of(step);
    let mut text = RowText {
        verb: verb(kind, &step.tool, is_running).to_owned(),
        detail: step.detail.clone(),
        trailing: None,
    };
    if step.is_notice {
        text.verb.clear();
        return text;
    }
    let input = detail.map_or(&ToolInput::None, |detail| &detail.input);
    let has_input = !step.input.is_empty() || *input != ToolInput::None;
    match kind {
        StepKind::Run => {
            if let Some(first) = command_line(step, input).filter(|_| has_input) {
                text.detail = first;
            }
            let failed = step.exit_code.filter(|code| *code != 0);
            text.trailing =
                failed.map(|code| Trailing { text: format!("exit {code}"), is_error: true });
        }
        StepKind::Read => text.trailing = read_lines(detail).map(note),
        StepKind::Edit if has_input && is_created(step, input) => {
            if is_running { "Creating" } else { "Created" }.clone_into(&mut text.verb);
        }
        StepKind::Edit if step.added.is_some() || step.removed.is_some() => {
            let (added, removed) = (step.added.unwrap_or(0), step.removed.unwrap_or(0));
            text.trailing = Some(note(format!("+{added} −{removed}")));
        }
        StepKind::Agent if has_input => {
            if let Some((description, agent)) = agent_of(step, input) {
                text.detail = description;
                text.trailing = (!agent.is_empty()).then(|| note(agent));
            }
        }
        StepKind::Edit | StepKind::Agent | StepKind::Search | StepKind::Other => {}
    }
    text
}

fn note(text: String) -> Trailing {
    Trailing { text, is_error: false }
}

/// The first line of the command: from the whole input while it is kept, else from its stored
/// start.
fn command_line(step: &ChatStep, input: &ToolInput) -> Option<String> {
    let text = match input {
        ToolInput::Command { line, .. } => line.head.as_str(),
        _ => step.input.as_str(),
    };
    text.lines().map(str::trim).find(|line| !line.is_empty()).map(str::to_owned)
}

/// "lines 10–40" (or "line 7") of a read, when its detail names them.
fn read_lines(detail: Option<&StepDetail>) -> Option<String> {
    let detail = detail?;
    let from_output = detail.output.as_ref().and_then(|output| output.file_lines);
    let (start, count) = match (from_output, &detail.input) {
        (Some(lines), _) => (lines.start, lines.count),
        (None, ToolInput::Read { start: Some(start), count: Some(count), .. }) => (*start, *count),
        _ => return None,
    };
    let end = start.saturating_add(count.checked_sub(1)?);
    Some(if end == start { format!("line {start}") } else { format!("lines {start}–{end}") })
}

/// A whole file written that removed no line: a new file.
fn is_created(step: &ChatStep, input: &ToolInput) -> bool {
    let is_write = match input {
        ToolInput::Write { .. } => true,
        ToolInput::None => step.tool == "Write",
        _ => false,
    };
    is_write && step.removed.unwrap_or(0) == 0
}

/// A sub-agent's task and type: from the whole input while it is kept, else from the stored
/// start, "{description} ({type})" on its first line.
fn agent_of(step: &ChatStep, input: &ToolInput) -> Option<(String, String)> {
    if let ToolInput::Agent { agent, description, .. } = input {
        return Some((description.clone(), agent.clone()));
    }
    let first = step.input.lines().next()?;
    let (description, agent) = first.strip_suffix(')')?.rsplit_once(" (")?;
    Some((description.to_owned(), agent.to_owned()))
}

/// Draws a row with `text`; `open` is `None` for a row with nothing more to show, else whether
/// it is open. `key` names the row across frames.
pub(super) fn draw(
    ui: &mut Ui,
    key: Id,
    text: &RowText,
    kind: StepKind,
    status: Status,
    open: Option<bool>,
) -> Response {
    let palette = theme::palette(ui.ctx());
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), STEP_ROW));
    let sense = if open.is_some() { Sense::click() } else { Sense::hover() };
    let response = ui.interact(rect, key, sense);
    if open.is_some() {
        let back = rect.expand2(vec2(style::SPACE_XS, 0.0));
        row::card_background(ui, &response, back, Color32::TRANSPARENT, style::RADIUS_CONTROL);
        focus::ring(ui, &response, back);
    }
    let icon = Rect::from_center_size(
        pos2(rect.left() + icons::SIZE_SMALL / 2.0, rect.center().y),
        vec2(icons::SIZE_SMALL, icons::SIZE_SMALL),
    );
    status_icon(ui, icon, status);
    let font = FontId::proportional(style::SMALL_SIZE);
    let verb_rect = ui.painter().text(
        pos2(icon.right() + style::SPACE_S, rect.center().y),
        Align2::LEFT_CENTER,
        &text.verb,
        font.clone(),
        palette.text_secondary,
    );
    let caret = if open.is_some() { style::SPACE_S + icons::SIZE_SMALL } else { 0.0 };
    let trailing = text.trailing.as_ref().map(|trailing| {
        let color = if trailing.is_error { palette.error } else { palette.text_secondary };
        ui.painter().layout_no_wrap(trailing.text.clone(), font.clone(), color)
    });
    let trailing_width = trailing.as_ref().map_or(0.0, |galley| style::SPACE_S + galley.size().x);
    let code = theme::fonts::code_font(style::SMALL_SIZE);
    let detail_x = verb_rect.right() + style::SPACE_S;
    let room = (rect.right() - caret - trailing_width - detail_x).max(0.0);
    let detail = match kind {
        StepKind::Read | StepKind::Edit => middle(ui, &text.detail, &code, room),
        StepKind::Search | StepKind::Run | StepKind::Other | StepKind::Agent => {
            elide::reference(ui, &text.detail, &code, room)
        }
    };
    let anchor = pos2(detail_x, rect.center().y);
    let detail_rect = ui.painter().text(anchor, Align2::LEFT_CENTER, detail, code, palette.text);
    if let Some(galley) = trailing {
        let at =
            pos2(detail_rect.right() + style::SPACE_S, rect.center().y - galley.size().y / 2.0);
        ui.painter().galley(at, galley, palette.text_secondary);
    }
    if let Some(is_open) = open {
        let glyph = if is_open { icons::CARET_DOWN } else { icons::CARET_RIGHT };
        let center = pos2(rect.right() - icons::SIZE_SMALL / 2.0, rect.center().y);
        let icon_font = icons::rest_font(&palette, icons::SIZE_SMALL);
        ui.painter().text(center, Align2::CENTER_CENTER, glyph, icon_font, palette.text_secondary);
    }
    let label = text.label();
    let state = match status {
        Status::Done => "done",
        Status::Running => "running",
        Status::Failed => "failed",
    };
    response.widget_info(|| WidgetInfo::labeled(egui::Role::ListItem, true, &label));
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_description(state);
        if let Some(is_open) = open {
            node.set_expanded(is_open);
        }
    });
    response.on_hover_text(label)
}

/// A notice: the warning mark and its text as it is, wrapped.
pub(super) fn notice(ui: &mut Ui, text: &str) {
    marked_line(ui, icons::WARNING, text, false);
}

/// `text` beside `icon` in the warning colour, in the secondary colour when `is_quiet`; the
/// icon sits centred on the first line.
pub(super) fn marked_line(ui: &mut Ui, icon: &str, text: &str, is_quiet: bool) {
    let palette = theme::palette(ui.ctx());
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = style::SPACE_S;
        let (rect, _) = ui.allocate_exact_size(vec2(icons::SIZE_SMALL, STEP_ROW), Sense::hover());
        let font = icons::rest_font(&palette, icons::SIZE_SMALL);
        ui.painter().text(rect.center(), Align2::CENTER_CENTER, icon, font, palette.warning);
        let color = if is_quiet { palette.text_secondary } else { palette.text };
        let label = RichText::new(text).size(style::SMALL_SIZE).color(color);
        ui.vertical(|ui| {
            let line =
                ui.fonts_mut(|fonts| fonts.row_height(&FontId::proportional(style::SMALL_SIZE)));
            ui.add_space(((STEP_ROW - line) / 2.0).max(0.0));
            ui.add(egui::Label::new(label).wrap());
        });
    });
}

/// Check in the success colour, an error mark, or the busy mark in the accent colour.
fn status_icon(ui: &Ui, rect: Rect, status: Status) {
    let palette = theme::palette(ui.ctx());
    let (glyph, color) = match status {
        Status::Done => (icons::CHECK, palette.success),
        Status::Failed => (icons::X, palette.error),
        Status::Running => {
            states::spinner(ui, rect, palette.accent);
            return;
        }
    };
    let font = icons::rest_font(&palette, icons::SIZE_SMALL);
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, glyph, font, color);
}

pub(super) fn status(step: &ChatStep, phase: Phase) -> Status {
    let is_open = step.started_ms.is_some() && step.duration_ms.is_none();
    if step.is_failed {
        Status::Failed
    } else if phase == Phase::Working && is_open {
        Status::Running
    } else {
        Status::Done
    }
}

/// The kind of a tool step; chats saved before kinds take it from the tool's name.
pub(super) fn kind_of(step: &ChatStep) -> StepKind {
    match step.kind {
        Some(ChatStepKind::Read) => StepKind::Read,
        Some(ChatStepKind::Search) => StepKind::Search,
        Some(ChatStepKind::Run) => StepKind::Run,
        Some(ChatStepKind::Edit) => StepKind::Edit,
        Some(ChatStepKind::Other) => StepKind::Other,
        Some(ChatStepKind::Agent) => StepKind::Agent,
        Some(ChatStepKind::Thinking) | None => StepKind::of_tool(&step.tool),
    }
}

/// "Read" or "Reading", ...; other tools by their own name.
pub(super) fn verb(kind: StepKind, tool: &str, is_running: bool) -> &str {
    match (kind, is_running) {
        (StepKind::Read, false) => "Read",
        (StepKind::Read, true) => "Reading",
        (StepKind::Search, false) => "Searched",
        (StepKind::Search, true) => "Searching",
        (StepKind::Run, false) => "Ran",
        (StepKind::Run, true) => "Running",
        (StepKind::Edit, false) => "Edited",
        (StepKind::Edit, true) => "Editing",
        (StepKind::Agent, _) => "Agent",
        (StepKind::Other, _) => tool,
    }
}

/// `text` cut in the middle to fit `width` in `font`: a path keeps its start and its file name.
fn middle(ui: &Ui, text: &str, font: &FontId, width: f32) -> String {
    fit_middle(text, width, |candidate| elide::text_width(ui, candidate, font))
}

/// The longest form of `text`, cut in the middle, that `measure` says fits `width`.
fn fit_middle(text: &str, width: f32, measure: impl Fn(&str) -> f32) -> String {
    if measure(text) <= width {
        return text.to_owned();
    }
    let chars: Vec<char> = text.chars().collect();
    let cut = |kept: usize| {
        let head: String = chars.iter().take(kept / 2).collect();
        let tail: String = chars.iter().skip(chars.len() - kept.div_ceil(2)).collect();
        format!("{head}…{tail}")
    };
    // Binary search over the kept characters: fewer never get wider.
    let (mut low, mut high) = (0, chars.len().saturating_sub(1));
    while low < high {
        let middle = (low + high).div_ceil(2);
        if measure(&cut(middle)) <= width {
            low = middle;
        } else {
            high = middle - 1;
        }
    }
    cut(low)
}

#[cfg(test)]
mod tests {
    use review_agent::{Bounded, FileLines, StepKind, StepOutput, ToolInput};
    use review_store::{ChatStep, ChatStepKind};

    use super::{RowText, Trailing, fit_middle, kind_of, row_text, verb};
    use crate::transcript::details::StepDetail;

    fn step(tool: &str, kind: ChatStepKind, detail: &str) -> ChatStep {
        ChatStep {
            tool: tool.into(),
            kind: Some(kind),
            detail: detail.into(),
            ..ChatStep::default()
        }
    }

    fn label(step: &ChatStep, detail: Option<&StepDetail>) -> String {
        row_text(step, detail, false).label()
    }

    /// Without an input, every kind reads as the rows did before inputs were kept: the verb, a
    /// space and the detail.
    #[test]
    fn a_step_without_input_reads_as_before() {
        let steps = [
            step("Read", ChatStepKind::Read, "src/a.rs"),
            step("Grep", ChatStepKind::Search, "fn parse"),
            step("Bash", ChatStepKind::Run, "cargo test"),
            step("Edit", ChatStepKind::Edit, "src/a.rs"),
            step("Write", ChatStepKind::Edit, "src/new.rs"),
            step("Task", ChatStepKind::Agent, "Look around"),
            step("mcp/x", ChatStepKind::Other, "query"),
        ];
        for step in &steps {
            let before = format!("{} {}", verb(kind_of(step), &step.tool, false), step.detail);
            assert_eq!(label(step, None), before, "{step:?}");
            let text = row_text(step, Some(&StepDetail::default()), false);
            assert_eq!((text.label(), text.trailing), (before, None));
        }
    }

    #[test]
    fn a_command_shows_its_first_line_and_a_failed_exit() {
        let mut ran = step("Bash", ChatStepKind::Run, "cargo test …");
        ran.input = "cargo test -p review-diff\n  --no-fail-fast".into();
        assert_eq!(label(&ran, None), "Ran cargo test -p review-diff");
        ran.exit_code = Some(0);
        assert_eq!(label(&ran, None), "Ran cargo test -p review-diff", "exit 0 is no failure");
        ran.exit_code = Some(2);
        let text = row_text(&ran, None, false);
        let failed = Trailing { text: "exit 2".into(), is_error: true };
        assert_eq!(text.trailing.as_ref(), Some(&failed));
        assert_eq!(text.label(), "Ran cargo test -p review-diff · exit 2");
        let detail =
            StepDetail { input: ToolInput::command("git log\nmore", ""), ..StepDetail::default() };
        assert_eq!(row_text(&ran, Some(&detail), true).label(), "Running git log · exit 2");
    }

    #[test]
    fn a_read_shows_the_lines_its_detail_names() {
        let read = step("Read", ChatStepKind::Read, "src/a.rs");
        let asked = ToolInput::Read { path: "src/a.rs".into(), start: Some(10), count: Some(31) };
        let detail = StepDetail { input: asked, ..StepDetail::default() };
        assert_eq!(label(&read, Some(&detail)), "Read src/a.rs · lines 10–40");
        let lines = FileLines { start: 1, count: 1, total: 9 };
        let output = StepOutput { file_lines: Some(lines), ..StepOutput::default() };
        let detail = StepDetail { output: Some(output), ..detail };
        assert_eq!(label(&read, Some(&detail)), "Read src/a.rs · line 1", "the output wins");
    }

    #[test]
    fn an_edit_shows_its_counts_and_a_new_file_reads_as_created() {
        let mut edit = step("Edit", ChatStepKind::Edit, "src/a.rs");
        edit.input = "src/a.rs\n-a\n+b".into();
        (edit.added, edit.removed) = (Some(1), Some(1));
        assert_eq!(label(&edit, None), "Edited src/a.rs · +1 −1");
        let mut write = step("Write", ChatStepKind::Edit, "src/new.rs");
        write.input = "src/new.rs\nfn main() {}".into();
        write.added = Some(1);
        assert_eq!(label(&write, None), "Created src/new.rs");
        let content = Bounded::of("x", 10, 0);
        let input = ToolInput::Write { path: "src/new.rs".into(), content };
        let detail = StepDetail { input, ..StepDetail::default() };
        assert_eq!(row_text(&write, Some(&detail), true).label(), "Creating src/new.rs");
        write.removed = Some(3);
        assert_eq!(
            label(&write, Some(&detail)),
            "Edited src/new.rs · +1 −3",
            "an overwritten file"
        );
    }

    #[test]
    fn a_sub_agent_shows_its_task_and_type() {
        let mut agent = step("Task", ChatStepKind::Agent, "Look around");
        agent.input = "Find the parser (Explore)\nRead every file.".into();
        assert_eq!(label(&agent, None), "Agent Find the parser · Explore");
        let prompt = Bounded::of("p", 10, 0);
        let input =
            ToolInput::Agent { agent: "Plan".into(), description: "Plan it".into(), prompt };
        let detail = StepDetail { input, ..StepDetail::default() };
        assert_eq!(label(&agent, Some(&detail)), "Agent Plan it · Plan");
    }

    #[test]
    fn a_notice_reads_as_its_text() {
        let notice = ChatStep {
            detail: "Code View cannot answer this request.".into(),
            kind: Some(ChatStepKind::Other),
            is_notice: true,
            ..ChatStep::default()
        };
        let text = RowText {
            verb: String::new(),
            detail: "Code View cannot answer this request.".into(),
            trailing: None,
        };
        assert_eq!(row_text(&notice, None, false), text);
        assert_eq!(text.label(), "Code View cannot answer this request.");
        assert_eq!(kind_of(&notice), StepKind::Other);
    }

    #[test]
    fn paths_are_cut_in_the_middle() {
        let fit = |text: &str, width: usize| {
            fit_middle(text, width as f32, |text| text.chars().count() as f32)
        };
        assert_eq!(fit("src/a.rs", 8), "src/a.rs");
        assert_eq!(fit("crates/review-diff/src/parse.rs", 17), "crates/r…parse.rs");
        assert_eq!(fit("crates/review-diff/src/parse.rs", 1), "…");
    }
}
