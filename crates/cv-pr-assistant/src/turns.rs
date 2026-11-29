//! The conversation's turns: the question (with its attached lines), the agent's work as one
//! quiet activity line whose rows open to the whole call while the conversation keeps it
//! ([`activity`], from `Assistant.details`), the answer as Markdown with its checked citations
//! linked, and a muted footer with the turn's token counts and cache reads. While the turn runs
//! and the CLI retries or stays silent, a quiet line says so ([`stall`]); a silence offers "Stop
//! the answer". The agent's open requests show as cards under the running turn's activity
//! ([`ask`]), and a finished turn whose calls the CLI refused says so with its way on
//! ([`refused`]).
//!
//! The last turn names its next step when it ended badly: a stopped one keeps "Stopped." and
//! offers "Ask again", a failed one shows its message with "Retry", "Continue in terminal" (when
//! a terminal can open) and "Copy details", and one that finished without any answer text says so
//! and offers "Ask again". Older turns keep a one-line note. A finished answer has no buttons
//! under it.

pub(super) mod activity;
mod ask;
mod refused;
mod stall;

use std::fmt::Write as _;

use cv_base::theme::{self, icons, style};
use cv_markdown::{self as markdown, RenderOptions};
use cv_services::agent_names::cli_name;
use cv_widgets::states::{self, Action as StateAction};
use cv_widgets::{buttons, glyph};
use egui::{RichText, Ui};
use review_agent::{AccessMode, AgentKind};
use review_store::{ChatQuote, ChatTurn, ChatUsage, TurnEnd, TurnKind};

use self::activity::Phase;
use super::{Action, Assistant};

/// Draws every turn, `setting` the access mode stored in Settings; returns what the user picked
/// on one.
pub(crate) fn show(ui: &mut Ui, assistant: &Assistant, setting: AccessMode) -> Option<Action> {
    let mut action = None;
    let last = assistant.chat.turns.len().saturating_sub(1);
    for (index, turn) in assistant.chat.turns.iter().enumerate() {
        if index > 0 {
            ui.add_space(style::SPACE_M);
        }
        let linked = assistant.links.get(index, &turn.answer);
        let place = Place { index, is_last: index == last, setting };
        if let Some(picked) = turn_view(ui, assistant, turn, linked, place) {
            action = Some(picked);
        }
    }
    action
}

#[derive(Clone, Copy)]
struct Place {
    index: usize,
    is_last: bool,
    /// The access mode stored in Settings.
    setting: AccessMode,
}

fn turn_view(
    ui: &mut Ui,
    assistant: &Assistant,
    turn: &ChatTurn,
    linked: Option<&str>,
    place: Place,
) -> Option<Action> {
    question(ui, turn, place.index);
    ui.add_space(style::SPACE_S);
    // A question still waiting for the checkout or the agent shows that wait instead.
    let is_working =
        turn.end == TurnEnd::Running && assistant.waiting.is_none() && assistant.block.is_none();
    let phase = if is_working { Phase::Working } else { Phase::Finished };
    let agent = assistant.chat.agent.label();
    let id = activity_id(assistant.chat.agent, place.index, turn);
    if activity::show(ui, id, &turn.steps, phase, &assistant.details, place.index) {
        ui.add_space(style::SPACE_XS);
    }
    let cli = cli_name(assistant.chat.agent);
    // The cards hold the agent's open requests, which only the running last turn makes; drawn
    // there with none, they drop what was typed on cards that left.
    let drafts = egui::Id::unique(("assistant_asks", &assistant.key));
    let answered = place.is_last.then(|| ask::show(ui, drafts, &assistant.asks, cli)).flatten();
    if !turn.answer.is_empty() {
        let text = linked.unwrap_or(&turn.answer);
        let id = ("assistant_answer", agent, place.index);
        markdown::render(ui, id, text, RenderOptions::default());
    }
    let switched = if turn.end == TurnEnd::Running {
        None
    } else {
        // The mode the conversation runs in: its session's, else the one it last told the agent.
        let access = assistant.session_access.or(assistant.chat.access_seen).unwrap_or_default();
        let standing = refused::Standing {
            turn_index: place.index,
            is_last: place.is_last,
            access,
            setting: place.setting,
        };
        refused::line(ui, turn, standing, cli)
    };
    let ended = end_view(ui, assistant, turn, place, is_working);
    answered.or(switched).or(ended)
}

/// What the end of `turn` offers: the stall line while it runs, the next step of a bad end, the
/// usage footer of a finished answer.
fn end_view(
    ui: &mut Ui,
    assistant: &Assistant,
    turn: &ChatTurn,
    place: Place,
    is_working: bool,
) -> Option<Action> {
    match &turn.end {
        TurnEnd::Running => {
            let stall = turn.stall.as_ref().filter(|_| is_working && !assistant.is_stopping)?;
            ui.add_space(style::SPACE_XS);
            stall::show(ui, stall, cli_name(assistant.chat.agent)).then_some(Action::Stop)
        }
        TurnEnd::Done if place.is_last && turn.answer.trim().is_empty() => {
            let picked = ask_again(ui, "The agent finished without an answer.");
            usage_footer(ui, turn.usage);
            picked
        }
        TurnEnd::Done => {
            usage_footer(ui, turn.usage);
            None
        }
        TurnEnd::Stopped if place.is_last => ask_again(ui, "Stopped."),
        TurnEnd::Stopped => {
            note(ui, "Stopped.");
            None
        }
        TurnEnd::Failed(message) if place.is_last => failure(ui, assistant, message),
        TurnEnd::Failed(message) => {
            note(ui, &format!("Failed: {message}"));
            None
        }
    }
}

/// `text` as a note with "Ask again" beside it, which asks the turn's question once more; in a
/// narrow column the button wraps below the note.
fn ask_again(ui: &mut Ui, text: &str) -> Option<Action> {
    ui.add_space(style::SPACE_XS);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = style::SPACE_M;
        note(ui, text);
        buttons::secondary_icon(ui, icons::ARROW_CLOCKWISE, "Ask again").clicked()
    })
    .inner
    .then_some(Action::Retry)
}

/// The failed last turn: its message and the ways on, "Retry" first.
fn failure(ui: &mut Ui, assistant: &Assistant, message: &str) -> Option<Action> {
    let mut picks =
        vec![(StateAction::primary(icons::ARROW_CLOCKWISE, "Retry"), Some(Action::Retry))];
    if assistant.terminal_block().is_none() {
        let terminal = StateAction::secondary(icons::TERMINAL_WINDOW, "Continue in terminal");
        picks.push((terminal, Some(Action::ContinueInTerminal)));
    }
    // Copying needs no action of the assistant.
    picks.push((StateAction::secondary(icons::COPY, "Copy details"), None));
    let actions: Vec<StateAction<'_>> = picks.iter().map(|(action, _)| *action).collect();
    ui.add_space(style::SPACE_XS);
    let index = states::error_with_actions(ui, message, &actions)?;
    let picked = picks.into_iter().nth(index).and_then(|(_, picked)| picked);
    if picked.is_none() {
        ui.ctx().copy_text(message.to_owned());
    }
    picked
}

/// The id of turn `index`'s activity line, which keeps its running clock.
pub(super) fn activity_id(agent: AgentKind, index: usize, turn: &ChatTurn) -> egui::Id {
    egui::Id::unique(("assistant_activity", agent.label(), index, turn.question.as_str()))
}

/// The question in a bubble, the attached lines above it.
fn question(ui: &mut Ui, turn: &ChatTurn, index: usize) {
    let palette = theme::palette(ui.ctx());
    bubble(ui, &format!("Question {}", index + 1), |ui| {
        if let Some(quote) = &turn.quote {
            let look = |text: &str| {
                RichText::new(text).size(style::SMALL_SIZE).color(palette.text_secondary)
            };
            glyph::truncated(
                ui,
                look(icons::QUOTES),
                look(&format!("{}, {}", quote.path, lines(quote))),
            );
        }
        let icon = match turn.kind {
            TurnKind::Question => "",
            TurnKind::Update => icons::GIT_BRANCH,
        };
        let text = if icon.is_empty() {
            turn.question.clone()
        } else {
            format!("{icon}  {}", turn.question)
        };
        let label = ui.add(egui::Label::new(RichText::new(text).color(palette.text)).wrap());
        glyph::speak_as(&label, &turn.question);
    });
}

/// "line 12" or "lines 12–18" of `quote`.
pub(super) fn lines(quote: &ChatQuote) -> String {
    if quote.start == quote.end {
        format!("line {}", quote.start)
    } else {
        format!("lines {}–{}", quote.start, quote.end)
    }
}

/// A tinted bubble the width of its column with the same inset on every side; screen readers
/// (and the walkthroughs) find it as a group called `name`.
pub(super) fn bubble<R>(ui: &mut Ui, name: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    let palette = theme::palette(ui.ctx());
    let shown = egui::Frame::new()
        .fill(palette.surface_subtle)
        .corner_radius(style::RADIUS_CARD)
        .inner_margin(egui::Margin::same(style::SPACE_M as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        });
    let rect = shown.response.rect;
    ui.interact(rect, shown.response.id.with("bubble"), egui::Sense::hover())
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Group, true, name));
    shown.inner
}

fn note(ui: &mut Ui, text: &str) {
    let palette = theme::palette(ui.ctx());
    ui.label(RichText::new(text).size(style::SMALL_SIZE).color(palette.text_secondary));
}

/// "1.2k in · 340 out · 12k cached": proves the CLI's prompt caching works.
fn usage_footer(ui: &mut Ui, usage: Option<ChatUsage>) {
    let Some(usage) = usage else {
        return;
    };
    let count = |value: u64| cv_widgets::numbers::compact_count(value);
    let mut text = format!("{} in · {} out", count(usage.input), count(usage.output));
    // Writing to a String cannot fail.
    if usage.cache_read > 0 {
        let _infallible = write!(text, " · {} cached", count(usage.cache_read));
    }
    if usage.cache_write > 0 {
        let _infallible = write!(text, " · {} written to the cache", count(usage.cache_write));
    }
    ui.add_space(style::SPACE_XS);
    note(ui, &text);
}
