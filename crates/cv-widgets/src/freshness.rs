//! The freshness chip of a pull request list: how current the rows on screen are, and the one
//! action that makes them current. It draws a plain [`Freshness`] that the list hands over each
//! frame, with times as ready values, and returns the [`ChipAction`] the user picked; it never
//! loads anything itself.
//!
//! The chip lives in a slot of fixed width ([`WIDTH`]), reserved whatever it says, so a change of
//! state moves nothing beside it; text that does not fit elides and stays whole in the accessible
//! name. A state with an action word ("Retry", "Fix") draws that word as a button of its own; a
//! state whose click refreshes ("Checked 2 min ago") is itself the button. An age or a countdown
//! asks for the next frame only when its text changes, and only while the window is visible.

use std::cmp::Reverse;
use std::time::Duration;

use cv_base::theme::{self, icons, motion, style};
use egui::{
    Align, Color32, FontId, Layout, Rect, Response, RichText, Sense, Ui, UiBuilder, WidgetInfo,
    pos2, vec2,
};

use crate::{elide, focus, states, time_text};

mod sources;
mod words;

use words::{Mark, Press, Word, compact_text, implicit_words, parts, tooltip};

/// The slot's width, sized for the longer fixed texts of the chip such as "Waiting for Azure
/// DevOps · 9 min 59 s" with its mark (a test measures them in the theme's fonts); a longer label (a long organisation's name, "Repository not found"
/// beside both of its buttons) elides.
pub const WIDTH: f32 = 240.0;
const HEIGHT: f32 = 28.0;
const MARK_GAP: f32 = style::SPACE_XS;
const SEPARATOR: &str = " · ";

/// One list's freshness, in the precedence of [`precedence`]: an action the user must take
/// first, then failures, then waits and loads, then how old the rows are. `age` is the time since
/// the oldest answer (`None` where the list never answered); `exact` is that moment, formatted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Freshness<'a> {
    /// The host refused the token (401, or a 403 that is no limit).
    SignInNeeded { host: &'a str, message: &'a str, age: Option<Duration> },
    /// An organisation hides its pull requests until the token is authorized for single sign-on.
    NeedsSso { host: &'a str, org: &'a str, age: Option<Duration> },
    /// A starred repository is gone or out of the token's sight.
    NotFound { repository: &'a str, host: &'a str, on_repository_page: bool },
    /// The last refresh failed; `has_rows` when older rows stay on screen, `next_try` once a
    /// retry is planned.
    Failed { has_rows: bool, message: &'a str, age: Option<Duration>, next_try: Option<Duration> },
    /// `failed` of `of` sources did not answer, of different kinds.
    PartlyFailed { failed: usize, of: usize, sources: &'a [FailedSource<'a>], can_retry: bool },
    /// The host limits this connection for `until`, which ends at the clock time `at`.
    Waiting { host: &'a str, until: Duration, at: &'a str, age: Option<Duration> },
    /// First rows: `done` of `of` sources answered; `pending` names those still loading.
    Loading { done: usize, of: usize, pending: &'a [&'a str] },
    /// A load the user asked for runs.
    Checking { host: &'a str },
    /// Rows from this computer's copy, not checked in this run yet.
    Saved { age: Duration, exact: &'a str, next: Next<'a> },
    /// Our own budget holds the list until `until`.
    Slowed { age: Duration, host: &'a str, until: &'a str },
    /// Every source answered.
    Checked { age: Duration, exact: &'a str },
}

/// Why a saved copy is not checked yet: the second sentence of its tooltip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next<'a> {
    /// A load for this list runs.
    CheckingNow,
    /// The list loads when it is shown.
    WhenShown,
    /// The host limits the connection until the clock time `until`.
    WaitingFor { host: &'a str, until: &'a str },
    /// Our budget holds the host's lists until the clock time `until`.
    Slowed { host: &'a str, until: &'a str },
}

impl Next<'_> {
    /// "Checking now.", "Checks when shown.", "Waiting for GitHub until 14:05.", ...
    pub fn sentence(&self) -> String {
        match self {
            Next::CheckingNow => "Checking now.".into(),
            Next::WhenShown => "Checks when shown.".into(),
            Next::WaitingFor { host, until } => format!("Waiting for {host} until {until}."),
            Next::Slowed { host, until } => {
                format!("Paused to stay inside {host}'s limit until {until}.")
            }
        }
    }
}

/// One source of a partly failed list, as its line in the list behind "Show".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FailedSource<'a> {
    pub name: &'a str,
    pub message: &'a str,
    pub age: Option<Duration>,
    pub action: SourceAction,
}

/// The way out a failed source offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceAction {
    Retry,
    Authorize,
    RemoveStar,
    None,
}

/// What the user picked on the chip. The `usize` is the index into `PartlyFailed::sources`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChipAction {
    Refresh,
    Retry,
    RetryNow,
    Fix,
    Authorize,
    RemoveStar,
    OpenRepositories,
    RetrySource(usize),
    AuthorizeSource(usize),
    RemoveStarOf(usize),
    RetryAll,
}

/// The order of plan section 1.2, action first: the higher wins the page slot. A running
/// refresh ranks below every failure, so it never hides one.
pub fn precedence(freshness: &Freshness<'_>) -> u8 {
    match freshness {
        Freshness::SignInNeeded { .. } => 10,
        Freshness::NeedsSso { .. } => 9,
        Freshness::NotFound { .. } => 8,
        Freshness::Failed { .. } => 7,
        Freshness::PartlyFailed { .. } => 6,
        Freshness::Waiting { .. } => 5,
        Freshness::Loading { .. } => 4,
        Freshness::Checking { .. } => 3,
        Freshness::Saved { .. } => 2,
        Freshness::Slowed { .. } => 1,
        Freshness::Checked { .. } => 0,
    }
}

/// The index of the state the page slot shows for `states`: the highest [`precedence`], the
/// first of equals. `None` for no states.
pub fn roll_up(states: &[Freshness<'_>]) -> Option<usize> {
    let ranked = states.iter().enumerate();
    ranked.max_by_key(|(index, state)| (precedence(state), Reverse(*index))).map(|(index, _)| index)
}

/// The end of a card header's accessible name: ", checked 2 min ago", ", not updated".
pub fn state_suffix(freshness: &Freshness<'_>) -> String {
    format!(", {}", compact_text(freshness))
}

/// The chip in its fixed slot, for the page and a card header. `name` names the list for screen
/// readers ("{name}: Not updated"; the action "Retry {name}"). Returns the action clicked.
pub fn show(ui: &mut Ui, name: &str, freshness: &Freshness<'_>) -> Option<ChipAction> {
    let (rect, _) = ui.allocate_exact_size(vec2(WIDTH, HEIGHT), Sense::hover());
    // The ids of the action words, the label button and the "Show" list come from the scope and
    // the list's name, not from the slot's place: a widget that appears before the chip must not
    // close the list or move keyboard focus.
    let id = ui.scope_id().with(("freshness", name));
    let parts = parts(freshness);
    let palette = theme::palette(ui.ctx());
    let tone = if parts.is_warning { palette.warning } else { palette.text_secondary };
    let font = FontId::proportional(style::SMALL_SIZE);
    let mut row =
        ui.new_child(UiBuilder::new().max_rect(rect).layout(Layout::right_to_left(Align::Center)));
    row.spacing_mut().item_spacing.x = 0.0;
    let mut picked = None;
    for word in parts.words.iter().rev() {
        let response = word_button(&mut row, name, word, id.with(word.text));
        picked = picked.or(match word.press {
            Press::Act(action) => response.clicked().then_some(action),
            Press::OpenSources => sources::popup(&response, freshness),
        });
        let separator = row.painter().layout_no_wrap(SEPARATOR.to_owned(), font.clone(), tone);
        let (at, _) = row.allocate_exact_size(vec2(separator.size().x, HEIGHT), Sense::hover());
        row.painter().galley(
            pos2(at.left(), at.center().y - separator.size().y / 2.0),
            separator,
            tone,
        );
    }
    let label = Label { text: &parts.label, mark: parts.mark, tone, implicit: parts.implicit };
    picked = picked.or(label_and_mark(&mut row, name, &label, freshness, id));
    if let Some(change) = age_change(freshness).or_else(|| countdown_change(freshness)) {
        tick(ui, change);
    }
    picked
}

/// The chip as words only, for a collapsed card header: "checked 14 min ago", "not updated".
/// The tooltip is the chip's; the text ticks like the chip's.
pub fn show_compact(ui: &mut Ui, freshness: &Freshness<'_>) -> Response {
    let palette = theme::palette(ui.ctx());
    let is_warning = parts(freshness).is_warning;
    let color = if is_warning { palette.warning } else { palette.text_secondary };
    let text = RichText::new(compact_text(freshness)).size(style::SMALL_SIZE).color(color);
    // The chip's tooltip carries the meaning; the label's own tooltip of the elided text would
    // stack a second one on it.
    let label = egui::Label::new(text).truncate().show_tooltip_when_elided(false);
    let response = ui.add(label);
    if let Some(change) = age_change(freshness) {
        tick(ui, change);
    }
    tick_tooltip(ui, &response, freshness);
    with_tooltip(response, freshness)
}

/// The label half of the chip, as [`label_and_mark`] draws it.
struct Label<'t> {
    text: &'t str,
    mark: Mark,
    tone: Color32,
    implicit: Option<ChipAction>,
}

/// An action word as a button of its own, named "{word} {name}": drawn as [`buttons::text_link`]
/// draws a link (accent text, an eased hover, an underline), at the chip's size and height.
///
/// [`buttons::text_link`]: crate::buttons::text_link
fn word_button(row: &mut Ui, name: &str, word: &Word, id: egui::Id) -> Response {
    let palette = theme::palette(row.ctx());
    let font = FontId::proportional(style::SMALL_SIZE);
    let galley = row.painter().layout_no_wrap(word.text.to_owned(), font, palette.accent_text);
    let (rect, _) = row.allocate_exact_size(vec2(galley.size().x, HEIGHT), Sense::hover());
    let response = row.interact(rect, id, Sense::click());
    response.widget_info(|| {
        WidgetInfo::labeled(egui::Role::Button, true, format!("{} {name}", word.text))
    });
    let hover = crate::row::hover_amount(row, &response);
    let color = motion::mix(palette.accent_text, palette.accent_hover, hover);
    let text_rect = Rect::from_center_size(rect.center(), galley.size());
    if response.hovered() {
        row.painter().hline(text_rect.x_range(), text_rect.bottom(), egui::Stroke::new(1.0, color));
    }
    row.painter().galley_with_override_text_color(text_rect.min, galley, color);
    focus::ring(row, &response, text_rect.expand(2.0));
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The label, elided to the room the action words left, and its mark left of it. The label is
/// the chip's status for screen readers; a state that refreshes on click makes it a button too.
fn label_and_mark(
    row: &mut Ui,
    name: &str,
    label: &Label<'_>,
    freshness: &Freshness<'_>,
    id: egui::Id,
) -> Option<ChipAction> {
    let palette = theme::palette(row.ctx());
    let mark_width = if matches!(label.mark, Mark::None) { 0.0 } else { icons::SIZE + MARK_GAP };
    let room = row.available_width() - mark_width;
    let font = FontId::proportional(style::SMALL_SIZE);
    let galley = elide::line(row.painter(), label.text, font, label.tone, room);
    let (text_rect, status) =
        row.allocate_exact_size(vec2(galley.size().x, HEIGHT), Sense::hover());
    status.widget_info(|| {
        WidgetInfo::labeled(egui::Role::Status, true, format!("{name}: {}", label.text))
    });
    let (mark_rect, _) = row.allocate_exact_size(vec2(mark_width, HEIGHT), Sense::hover());
    let chip = text_rect.union(mark_rect);
    // The hover target carries the tooltip: the button where the label refreshes on click.
    let (target, clicked) = match label.implicit {
        Some(action) => {
            let response = row.interact(chip, id.with("implicit"), Sense::click());
            let words = implicit_words(action);
            response.widget_info(|| {
                WidgetInfo::labeled(egui::Role::Button, true, format!("{words} {name}"))
            });
            focus::ring(row, &response, chip);
            let clicked = response.clicked().then_some(action);
            (response.on_hover_cursor(egui::CursorIcon::PointingHand), clicked)
        }
        None => (status, None),
    };
    tick_tooltip(row, &target, freshness);
    let target = with_tooltip(target, freshness);
    let is_lit = target.hovered() && label.implicit.is_some();
    let color = if is_lit { palette.text } else { label.tone };
    let top = text_rect.center().y - galley.size().y / 2.0;
    row.painter().galley_with_override_text_color(pos2(text_rect.left(), top), galley, color);
    paint_mark(row, label.mark, mark_rect, color);
    clicked
}

fn paint_mark(ui: &Ui, mark: Mark, slot: Rect, color: Color32) {
    let at = Rect::from_center_size(
        pos2(slot.left() + icons::SIZE / 2.0, slot.center().y),
        vec2(icons::SIZE, icons::SIZE),
    );
    match mark {
        Mark::None => {}
        Mark::Icon(icon) => {
            let font = icons::rest_font(&theme::palette(ui.ctx()), icons::SIZE);
            ui.painter().text(at.center(), egui::Align2::CENTER_CENTER, icon, font, color);
        }
        Mark::Spinner => states::spinner(ui, at.shrink(2.0), color),
    }
}

fn with_tooltip(response: Response, freshness: &Freshness<'_>) -> Response {
    match tooltip(freshness) {
        Some(tooltip) => response.on_hover_text(tooltip),
        None => response,
    }
}

/// When an age the chip shows next changes its text.
fn age_change(freshness: &Freshness<'_>) -> Option<Duration> {
    match *freshness {
        Freshness::Saved { age, .. }
        | Freshness::Slowed { age, .. }
        | Freshness::Checked { age, .. } => Some(time_text::until_next_change(age)),
        _ => None,
    }
}

/// When the countdown the chip shows next changes its text.
fn countdown_change(freshness: &Freshness<'_>) -> Option<Duration> {
    match *freshness {
        Freshness::Waiting { until, .. } => Some(time_text::countdown_changes_in(until)),
        _ => None,
    }
}

/// When an age or a countdown in the chip's tooltip next changes its text.
fn tooltip_change(freshness: &Freshness<'_>) -> Option<Duration> {
    let age = |age: Option<Duration>| age.map(time_text::until_next_change);
    match *freshness {
        Freshness::Failed { has_rows: true, age: shown, next_try, .. } => {
            let next = next_try.map(time_text::countdown_changes_in);
            [age(shown), next].into_iter().flatten().min()
        }
        Freshness::SignInNeeded { age: shown, .. }
        | Freshness::NeedsSso { age: shown, .. }
        | Freshness::Waiting { age: shown, .. } => age(shown),
        _ => None,
    }
}

/// Keeps the tooltip's ages and countdowns live while the pointer rests on `target`.
fn tick_tooltip(ui: &Ui, target: &Response, freshness: &Freshness<'_>) {
    if let Some(change) = tooltip_change(freshness).filter(|_| target.hovered()) {
        tick(ui, change);
    }
}

/// Asks for the frame that redraws a changed text, while the window is visible: a minimized or
/// covered window draws nothing, and the next frame after it shows the true age anyway.
fn tick(ui: &Ui, change: Duration) {
    let is_visible = ui.ctx().input(|input| input.viewport().visible().unwrap_or(true));
    if is_visible {
        ui.ctx().request_repaint_after(change);
    }
}

#[cfg(test)]
#[path = "freshness_tests.rs"]
mod tests;
