//! The row a card ends with when a unit of its list stopped at its row limit: how many of the
//! newest pull requests show, and the way to every pull request of a repository (plan section 3,
//! card footers). It keeps the insets of the notes above it and, as part of the card's body, never
//! shows on a collapsed card.

use cv_base::theme::icons;
use cv_runtime::route::{Navigator, Route};
use cv_widgets::buttons;
use cv_widgets::freshness::action;
use egui::{Rect, Ui};
use review_core::listing::Truncated;

use super::super::notes::note_with_button;

/// The footer of a card cut at `truncated.shown` rows; "Open repositories" goes there.
pub(crate) fn paint(ui: &mut Ui, rect: Rect, truncated: Truncated, navigator: &mut Navigator) {
    let text = format!(
        "Showing the newest {} pull requests. Star a repository to list all of its pull requests.",
        truncated.shown
    );
    let opens = note_with_button(ui, rect, &text, &text, |ui| {
        buttons::subtle(ui, icons::BOOKS, action::OPEN_REPOSITORIES).clicked()
    });
    if opens {
        navigator.go(Route::Repositories);
    }
}
