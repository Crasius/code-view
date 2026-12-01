//! The chip as one square mark, for a header row that has no room for its words: the state's
//! icon (a spinner while busy), its words and tooltip on hover and as its accessible name, and the
//! chip's first action on click.

use cv_base::theme::{self, icons, style};
use egui::{Rect, Sense, Ui, WidgetInfo, vec2};

use super::words::{Mark, Press, parts, tooltip};
use super::{ChipAction, Freshness, HEIGHT, tick, tick_tooltip};
use crate::{focus, row, states};

/// The square slot's width.
pub const ICON_WIDTH: f32 = HEIGHT;

/// [`super::show`] as a square mark named "{name}: {words}". Returns the action clicked.
pub fn show_icon(ui: &mut Ui, name: &str, freshness: &Freshness<'_>) -> Option<ChipAction> {
    let (rect, _) = ui.allocate_exact_size(vec2(ICON_WIDTH, HEIGHT), Sense::hover());
    let parts = parts(freshness);
    let action = parts
        .words
        .iter()
        .find_map(|word| match word.press {
            Press::Act(action) => Some(action),
            Press::OpenSources => None,
        })
        .or(parts.implicit);
    let sense = if action.is_some() { Sense::click() } else { Sense::hover() };
    let response = ui.interact(rect, ui.scope_id().with(("freshness_icon", name)), sense);
    let role = if action.is_some() { egui::Role::Button } else { egui::Role::Status };
    let label = parts.label.clone();
    response.widget_info(|| WidgetInfo::labeled(role, true, format!("{name}: {label}")));
    let palette = theme::palette(ui.ctx());
    if action.is_some() {
        let fill = row::state_fill(ui, &response, egui::Color32::TRANSPARENT);
        ui.painter().rect_filled(rect, style::RADIUS_CONTROL, fill);
        focus::ring(ui, &response, rect);
    }
    let tone = if parts.is_warning { palette.warning } else { palette.text_secondary };
    let color = if response.hovered() && action.is_some() { palette.text } else { tone };
    let glyph = match (parts.mark, freshness) {
        (Mark::Icon(icon), _) => Some(icon),
        (Mark::Spinner, _) | (_, Freshness::Loading { .. }) => None,
        (Mark::None, Freshness::Checked { .. }) => Some(icons::CHECK),
        (Mark::None, _) => Some(icons::CLOCK_COUNTER_CLOCKWISE),
    };
    if let Some(glyph) = glyph {
        let font = icons::rest_font(&palette, icons::SIZE);
        ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, glyph, font, color);
    } else {
        let spinner = Rect::from_center_size(rect.center(), vec2(12.0, 12.0));
        states::spinner(ui, spinner, color);
    }
    if let Some(change) =
        super::age_change(freshness).or_else(|| super::countdown_change(freshness))
    {
        tick(ui, change);
    }
    tick_tooltip(ui, &response, freshness);
    let hover = match tooltip(freshness) {
        Some(tooltip) => format!("{}\n{tooltip}", parts.label),
        None => parts.label,
    };
    let response = response.on_hover_text(hover);
    if action.is_some() {
        response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
            .then_some(action)
            .flatten()
    } else {
        None
    }
}

#[cfg(test)]
#[path = "icon_tests.rs"]
mod tests;
