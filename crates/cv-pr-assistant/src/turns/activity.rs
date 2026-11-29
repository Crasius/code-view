//! The agent's work on a turn as one quiet line between the question and the answer: "Working ·
//! 9 s · 3 steps" while it runs ("Waiting for you · 9 s · {request}" while it waits for the
//! reviewer), "Thought 6 s · read 3 files · 1 search · ran 1 command" once it is done. Clicked
//! (or Enter or Space on focus), it shows the steps below it: the latest thinking while the turn
//! runs, then one row per tool call ([`rows`]), each call a sub-agent made under the sub-agent's
//! row and only the last rows of a long turn at first ([`group`]). A row with more to show opens
//! in place ([`detail`]).
//!
//! A running turn shows its steps, a finished one only its line; when the turn ends the steps
//! fold away (at once under reduced motion: egui's collapse animation takes the theme's animation
//! time). A refused call and a notice never fold away: they stay under the line, and above "Show
//! {n} earlier steps" when the window leaves them out. The open states
//! (the line's, each row's, the earlier rows') are view state per turn in egui's memory, never
//! stored with the chat. The running clock starts when the view first sees the turn working, or
//! at its first step if that came before.

pub(super) mod detail;
mod group;
mod rows;

use std::fmt::Write as _;
use std::time::Duration;

use cv_base::theme::{self, icons, style};
use cv_widgets::numbers::counted;
use cv_widgets::{buttons, elide, focus, row};
use egui::collapsing_header::CollapsingState;
use egui::{Align2, Color32, FontId, Id, Response, RichText, Sense, Ui, WidgetInfo, pos2, vec2};
use review_agent::StepKind;
use review_store::{ChatStep, ChatStepKind};

use self::group::Group;
use self::rows::{Status, kind_of, status, verb};
use crate::transcript::{self, details::StepDetails};

/// Whether the agent still works on the turn.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    Working,
    Finished,
}

/// Characters of thinking that make about two lines of the excerpt, at most.
const EXCERPT_CHARS: usize = 240;

/// What the rows of one turn draw from.
#[derive(Clone, Copy)]
struct View<'a> {
    /// Names the turn across frames.
    id: Id,
    steps: &'a [ChatStep],
    phase: Phase,
    details: &'a StepDetails,
    /// The turn's index in the conversation, which names its calls in `details`.
    turn: usize,
}

/// Draws the activity of the turn `turn` with `steps`; `id` names the turn across frames and
/// `details` holds the conversation's calls. False when it drew nothing: a finished turn without
/// steps.
pub(crate) fn show(
    ui: &mut Ui,
    id: Id,
    steps: &[ChatStep],
    phase: Phase,
    details: &StepDetails,
    turn: usize,
) -> bool {
    let view = View { id, steps, phase, details, turn };
    let now = transcript::now_ms();
    let text = match phase {
        Phase::Working => working_line(elapsed_ms(ui.ctx(), id, steps, now), steps),
        Phase::Finished => match finished_line(steps) {
            Some(text) => text,
            None => return pinned(ui, &view),
        },
    };
    let has_rows = steps.iter().any(|step| step.kind != Some(ChatStepKind::Thinking));
    let can_open = phase == Phase::Working || has_rows;
    let mut state = CollapsingState::load_with_default_open(ui.ctx(), id, phase == Phase::Working);
    let phase_id = id.with("phase");
    let was_working = ui.data(|data| data.get_temp::<bool>(phase_id)).unwrap_or(false);
    if was_working && phase == Phase::Finished {
        state.set_open(false);
    }
    ui.data_mut(|data| data.insert_temp(phase_id, phase == Phase::Working));

    let open = can_open.then_some(state.is_open());
    if line(ui, &text, open).clicked() && can_open {
        state.toggle(ui);
    }
    let is_open = state.is_open();
    state.show_body_unindented(ui, |ui| body(ui, &view, is_open));
    if !is_open {
        pinned(ui, &view);
    }
    true
}

/// The running line of a working turn with its latest step, "Working · 3 s · Reading src/a.rs",
/// or "Waiting for you · 3 s · {request}" while a step waits for the reviewer, for the mini chat;
/// `id` is the turn's, so its clock is the one the conversation shows.
pub(crate) fn working_summary(ctx: &egui::Context, id: Id, steps: &[ChatStep]) -> String {
    summary_text(elapsed_ms(ctx, id, steps, transcript::now_ms()), steps)
}

/// [`working_summary`] after `elapsed_ms`.
fn summary_text(elapsed_ms: u64, steps: &[ChatStep]) -> String {
    if let Some(waiting) = waiting_line(elapsed_ms, steps) {
        return waiting;
    }
    let mut text = format!("Working · {}", seconds(elapsed_ms));
    if let Some(step) = steps.iter().rev().find(|step| step.kind != Some(ChatStepKind::Thinking)) {
        let verb = verb(kind_of(step), &step.tool, status(step, Phase::Working) == Status::Running);
        // Writing to a String cannot fail.
        let _infallible = write!(text, " · {verb} {}", step.detail);
    }
    text
}

/// "Waiting for you · 9 s · Claude Code asks to run a command" while a step waits for the
/// reviewer's answer.
fn waiting_line(elapsed_ms: u64, steps: &[ChatStep]) -> Option<String> {
    let step = steps.iter().find(|step| step.is_waiting)?;
    let mut text = format!("Waiting for you · {}", seconds(elapsed_ms));
    if let Some(title) = step.waiting_title.as_deref().filter(|title| !title.is_empty()) {
        // Writing to a String cannot fail.
        let _infallible = write!(text, " · {title}");
    }
    Some(text)
}

/// Milliseconds since the turn started working, for the running clock; asks for the next repaint
/// when the shown second turns.
fn elapsed_ms(ctx: &egui::Context, id: Id, steps: &[ChatStep], now: u64) -> u64 {
    let since_id = id.with("since");
    let seen = ctx.data_mut(|data| *data.get_temp_mut_or_insert_with(since_id, || now));
    let first_step = steps.iter().filter_map(|step| step.started_ms).min();
    let since = first_step.map_or(seen, |first| first.min(seen));
    let elapsed = now.saturating_sub(since);
    ctx.request_repaint_after(Duration::from_millis(1_000 - elapsed % 1_000));
    elapsed
}

/// The clickable summary line: chevron (when it opens, `open` says how it is) and text, as tall
/// as a subtle button. Screen readers get the whole text and whether it is expanded.
fn line(ui: &mut Ui, text: &str, open: Option<bool>) -> Response {
    let palette = theme::palette(ui.ctx());
    let font = FontId::proportional(style::SMALL_SIZE);
    let chevron = if open.is_some() { icons::SIZE_SMALL + style::SPACE_S } else { 0.0 };
    let inset = style::SPACE_S;
    let room = (ui.available_width() - 2.0 * inset - chevron).max(0.0);
    let shown = elide::reference(ui, text, &font, room);
    let text_width = elide::text_width(ui, &shown, &font);
    let size = vec2(2.0 * inset + chevron + text_width, buttons::SUBTLE_HEIGHT);
    let sense = if open.is_some() { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    if open.is_some() {
        row::card_background(ui, &response, rect, Color32::TRANSPARENT, style::RADIUS_CONTROL);
        focus::ring(ui, &response, rect);
    }
    let mut x = rect.left() + inset;
    if let Some(is_open) = open {
        let icon = if is_open { icons::CARET_DOWN } else { icons::CARET_RIGHT };
        let center = pos2(x + icons::SIZE_SMALL / 2.0, rect.center().y);
        let icon_font = icons::rest_font(&palette, icons::SIZE_SMALL);
        ui.painter().text(center, Align2::CENTER_CENTER, icon, icon_font, palette.text_secondary);
        x += chevron;
    }
    let anchor = pos2(x, rect.center().y);
    ui.painter().text(anchor, Align2::LEFT_CENTER, shown, font, palette.text_secondary);
    let role = if open.is_some() { egui::Role::Button } else { egui::Role::Label };
    response.widget_info(|| WidgetInfo::labeled(role, true, text));
    if let Some(is_open) = open {
        ui.ctx().accesskit_node_builder(response.id, |node| node.set_expanded(is_open));
    }
    response.on_hover_text(text)
}

/// The indent of the steps under the line: to the line's text.
const LINE_INDENT: f32 = style::SPACE_S + icons::SIZE_SMALL + style::SPACE_S;

/// `add` indented by `width`, its items without spacing.
fn indent(ui: &mut Ui, width: f32, add: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.add_space(width);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            add(ui);
        });
    });
}

/// The steps under the line: the latest thinking while the turn works, the rows above the window
/// that never fold away, then the rows of the window. While the line closes (`is_open` false),
/// the rows that never fold are left to [`pinned`].
fn body(ui: &mut Ui, view: &View<'_>, is_open: bool) {
    let groups = group::groups(view.steps);
    indent(ui, LINE_INDENT, |ui| {
        ui.add_space(style::SPACE_XS);
        if view.phase == Phase::Working {
            excerpt(ui, view.steps);
        }
        let (earlier, shown) = group::window(ui, view.id, &groups);
        for group in earlier {
            rows_of(ui, view, group, |index| is_open && is_pinned(view.steps, index));
        }
        group::earlier_link(ui, view.id, earlier.len());
        for group in shown {
            rows_of(ui, view, group, |index| is_open || !is_pinned(view.steps, index));
        }
        ui.add_space(style::SPACE_XS);
    });
}

/// The rows of `group` that `keep` names: its step, then its sub-agent's calls one level in.
fn rows_of(ui: &mut Ui, view: &View<'_>, group: &Group, keep: impl Fn(usize) -> bool) {
    if keep(group.index) {
        step(ui, view, group.index);
    }
    let children: Vec<usize> =
        group.children.iter().copied().filter(|child| keep(*child)).collect();
    if children.is_empty() {
        return;
    }
    indent(ui, style::SPACE_M, |ui| {
        for child in children {
            step(ui, view, child);
        }
    });
}

/// The rows that stay while the steps are folded: refused calls and notices. False when there
/// are none.
fn pinned(ui: &mut Ui, view: &View<'_>) -> bool {
    let indices: Vec<usize> =
        (0..view.steps.len()).filter(|index| is_pinned(view.steps, *index)).collect();
    if indices.is_empty() {
        return false;
    }
    indent(ui, LINE_INDENT, |ui| {
        for index in indices {
            step(ui, view, index);
        }
        ui.add_space(style::SPACE_XS);
    });
    true
}

fn is_pinned(steps: &[ChatStep], index: usize) -> bool {
    steps.get(index).is_some_and(|step| step.refused.is_some() || step.is_notice)
}

/// The row of the step at `index`, its opened body and what stays under it.
fn step(ui: &mut Ui, view: &View<'_>, index: usize) {
    let Some(step) = view.steps.get(index) else {
        return;
    };
    let detail = (!step.id.is_empty()).then(|| view.details.get(view.turn, &step.id)).flatten();
    if step.is_notice {
        rows::notice(ui, &step.detail);
    } else {
        let key = view.id.with(("step", index));
        let status = status(step, view.phase);
        let kind = kind_of(step);
        let text = rows::row_text(step, detail, status == Status::Running);
        let opens = detail::opens(step, detail);
        let is_open = opens && ui.data(|data| data.get_temp::<bool>(key)).unwrap_or(false);
        let response = rows::draw(ui, key, &text, kind, status, opens.then_some(is_open));
        if opens && response.clicked() {
            ui.data_mut(|data| data.insert_temp(key, !is_open));
            ui.ctx().request_repaint();
        }
        if is_open {
            let dropped = detail.is_none() && view.details.was_dropped(view.turn, &step.id);
            indent(ui, ROW_INDENT, |ui| detail::body(ui, key, step, kind, detail, dropped));
        }
    }
    if detail::has_under(step) {
        indent(ui, ROW_INDENT, |ui| detail::under(ui, step, detail));
    }
}

/// The indent of what sits under a row: to its verb.
const ROW_INDENT: f32 = icons::SIZE_SMALL;

/// The end of the latest thinking, italic and muted, cut at its start.
fn excerpt(ui: &mut Ui, steps: &[ChatStep]) {
    let latest = steps.iter().rev().find(|step| step.kind == Some(ChatStepKind::Thinking));
    let Some(text) = latest.map(|step| tail(&step.thinking, EXCERPT_CHARS)) else {
        return;
    };
    if text.is_empty() {
        return;
    }
    let palette = theme::palette(ui.ctx());
    let label = RichText::new(text).italics().size(style::SMALL_SIZE).color(palette.text_secondary);
    ui.add(egui::Label::new(label).wrap());
    ui.add_space(style::SPACE_XS);
}

/// "Working · 9 s · 3 steps"; the steps are tool calls. "Waiting for you · …" while a step
/// waits for the reviewer.
fn working_line(elapsed_ms: u64, steps: &[ChatStep]) -> String {
    if let Some(waiting) = waiting_line(elapsed_ms, steps) {
        return waiting;
    }
    let mut text = format!("Working · {}", seconds(elapsed_ms));
    let count = steps.iter().filter(|step| step.kind != Some(ChatStepKind::Thinking)).count();
    if count > 0 {
        // Writing to a String cannot fail.
        let _infallible = write!(text, " · {}", counted(count, "step", "steps"));
    }
    text
}

/// "Thought 6 s · read 3 files · 1 search · ran 1 command · 1 agent with 4 steps": the thinking
/// time, then each kind of top-level tool call that happened, the calls of sub-agents counted
/// with their agents; notices are no calls. `None` without any of them.
fn finished_line(steps: &[ChatStep]) -> Option<String> {
    let mut parts = Vec::new();
    let thinking: Vec<&ChatStep> =
        steps.iter().filter(|step| step.kind == Some(ChatStepKind::Thinking)).collect();
    if !thinking.is_empty() {
        let durations = thinking.iter().filter_map(|step| step.duration_ms);
        let total = durations.reduce(|sum, duration| sum + duration);
        parts.push(
            total.map_or_else(|| "Thought".to_owned(), |ms| format!("Thought {}", seconds(ms))),
        );
    }
    let groups = group::groups(steps);
    let top: Vec<(StepKind, usize)> = groups
        .iter()
        .filter_map(|group| Some((steps.get(group.index)?, group.children.len())))
        .filter(|(step, _)| !step.is_notice)
        .map(|(step, children)| (kind_of(step), children))
        .collect();
    let count = |kind: StepKind| top.iter().filter(|(seen, _)| *seen == kind).count();
    let kinds_shown = [
        (StepKind::Read, "read", "file", "files"),
        (StepKind::Search, "", "search", "searches"),
        (StepKind::Run, "ran", "command", "commands"),
        (StepKind::Edit, "edited", "file", "files"),
        (StepKind::Other, "used", "tool", "tools"),
    ];
    for (kind, verb, one, many) in kinds_shown {
        let count = count(kind);
        if count == 0 {
            continue;
        }
        let calls = counted(count, one, many);
        parts.push(if verb.is_empty() { calls } else { format!("{verb} {calls}") });
    }
    let agents = count(StepKind::Agent);
    if agents > 0 {
        let agent_calls: usize =
            top.iter().filter(|(kind, _)| *kind == StepKind::Agent).map(|(_, calls)| calls).sum();
        let agents = counted(agents, "agent", "agents");
        parts.push(match agent_calls {
            0 => agents,
            calls => format!("{agents} with {}", counted(calls, "step", "steps")),
        });
    }
    let text = parts.join(" · ");
    let mut chars = text.chars();
    let first = chars.next()?;
    Some(first.to_uppercase().chain(chars).collect())
}

/// "6 s", "1 min 5 s"; at least a second, so a short stretch never reads as none.
fn seconds(ms: u64) -> String {
    let total = (ms.saturating_add(500) / 1_000).max(1);
    match (total / 60, total % 60) {
        (0, seconds) => format!("{seconds} s"),
        (minutes, 0) => format!("{minutes} min"),
        (minutes, seconds) => format!("{minutes} min {seconds} s"),
    }
}

/// The last `max` characters of `text` in one line, "…" in front when cut.
fn tail(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let count = flat.chars().count();
    if count <= max {
        return flat;
    }
    let kept: String = flat.chars().skip(count - max).collect();
    format!("…{}", kept.trim_start())
}

#[cfg(test)]
mod tests {
    use review_store::ChatStep;
    use review_store::ChatStepKind::{self, Agent, Edit, Other, Read, Run, Search, Thinking};

    use super::{finished_line, seconds, summary_text, tail, working_line};

    fn tool(tool: &str, kind: Option<ChatStepKind>) -> ChatStep {
        ChatStep { tool: tool.into(), kind, ..ChatStep::default() }
    }

    fn thought(duration_ms: Option<u64>) -> ChatStep {
        ChatStep { kind: Some(Thinking), duration_ms, ..ChatStep::default() }
    }

    #[test]
    fn the_finished_line_counts_each_kind_and_leaves_out_the_rest() {
        let steps = [
            thought(Some(2_400)),
            tool("Read", Some(Read)),
            tool("Grep", Some(Search)),
            thought(Some(3_700)),
            tool("Read", Some(Read)),
            tool("commandExecution", Some(Read)),
            tool("Bash", Some(Run)),
        ];
        let line = finished_line(&steps);
        assert_eq!(line.as_deref(), Some("Thought 6 s · read 3 files · 1 search · ran 1 command"));
        let steps = [tool("Bash", Some(Run)), tool("Bash", Some(Run)), tool("Edit", Some(Edit))];
        assert_eq!(finished_line(&steps).as_deref(), Some("Ran 2 commands · edited 1 file"));
        let steps =
            [tool("Grep", Some(Search)), tool("Glob", Some(Search)), tool("mcp/x", Some(Other))];
        assert_eq!(finished_line(&steps).as_deref(), Some("2 searches · used 1 tool"));
        assert_eq!(finished_line(&[]), None, "no activity, no line");
    }

    /// A sub-agent's calls count with their agent, not among the turn's own calls; a notice is
    /// no call.
    #[test]
    fn the_finished_line_counts_a_sub_agents_calls_with_it() {
        let under = |kind, parent| ChatStep { parent: Some(parent), ..tool("Read", Some(kind)) };
        let notice =
            ChatStep { is_notice: true, detail: "Cannot answer.".into(), ..tool("", Some(Other)) };
        let steps = [
            tool("Bash", Some(Run)),
            tool("Task", Some(Agent)),
            under(Read, 1),
            under(Search, 1),
            under(Read, 1),
            under(Run, 1),
            notice.clone(),
        ];
        assert_eq!(finished_line(&steps).as_deref(), Some("Ran 1 command · 1 agent with 4 steps"));
        assert_eq!(finished_line(&[tool("Task", Some(Agent))]).as_deref(), Some("1 agent"));
        assert_eq!(finished_line(&[notice]), None, "a notice alone makes no line");
    }

    #[test]
    fn older_steps_count_by_their_tool_name_and_thinking_without_time_is_just_thought() {
        let steps = [thought(None), tool("Read", None), tool("Grep", None)];
        assert_eq!(finished_line(&steps).as_deref(), Some("Thought · read 1 file · 1 search"));
    }

    #[test]
    fn the_working_line_shows_seconds_and_tool_steps() {
        assert_eq!(working_line(9_200, &[thought(None)]), "Working · 9 s");
        let steps =
            [thought(None), tool("Read", Some(Read)), tool("Bash", Some(Run)), tool("Grep", None)];
        assert_eq!(working_line(9_200, &steps), "Working · 9 s · 3 steps");
        assert_eq!(working_line(0, &steps[..2]), "Working · 1 s · 1 step");
    }

    /// While a step waits for the reviewer, the lines say so with the request's title; otherwise
    /// the summary names the latest step.
    #[test]
    fn a_waiting_step_makes_the_lines_wait_for_the_reviewer() {
        let mut steps =
            vec![thought(None), ChatStep { detail: "src/a.rs".into(), ..tool("Read", Some(Read)) }];
        assert_eq!(summary_text(3_000, &steps), "Working · 3 s · Read src/a.rs");
        steps.push(ChatStep {
            detail: "git push".into(),
            is_waiting: true,
            waiting_title: Some("Claude Code asks to run a command".into()),
            ..tool("Bash", Some(Run))
        });
        let waiting = "Waiting for you · 3 s · Claude Code asks to run a command";
        assert_eq!(summary_text(3_000, &steps), waiting);
        assert_eq!(working_line(3_000, &steps), waiting);
        if let Some(step) = steps.last_mut() {
            step.waiting_title = None;
        }
        assert_eq!(summary_text(3_000, &steps), "Waiting for you · 3 s");
    }

    #[test]
    fn durations_round_to_seconds_and_minutes() {
        let shown: Vec<String> = [0, 1_499, 1_500, 59_400, 60_000, 65_000].map(seconds).into();
        assert_eq!(shown, ["1 s", "1 s", "2 s", "59 s", "1 min", "1 min 5 s"]);
    }

    #[test]
    fn the_thinking_excerpt_keeps_its_end() {
        assert_eq!(tail("  I should\nread it. ", 40), "I should read it.");
        assert_eq!(tail("The parser branches on the first byte.", 15), "…the first byte.");
    }
}
