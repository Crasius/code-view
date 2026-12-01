//! A card's refresh bar: while a refresh of the card's listing the user asked for runs (F5,
//! Retry, expanding the card; also a failed card's retry), a 2 px strip on the seam between its
//! header and its rows says which card is still on its way, in the row edge's vocabulary
//! ([`super::light`]). A scheduled refresh draws no bar: nothing on screen changes until its
//! answer lands.
//!
//! - updating: a short light travels along the card, left to right;
//! - held: the host's rate-limit pause holds the listing back ([`crate::pull_request_list::pauses`]); still
//!   dots, as a row's waiting edge, since the light would draw every frame of a pause that lasts
//!   up to an hour.
//!
//! A failed card keeps its "Not updated" chip in the header ([`super::super::header`]) while its
//! retry runs. A collapsed card has no seam: its bar sits inside the header, clear of the round
//! bottom corners. The bar fades in and out and takes no room, so nothing moves. Color and motion
//! say nothing to a screen reader: the header's accessible name ends with the card's freshness,
//! and the bar's hit area carries its state in words as its tooltip and accessible name.

use cv_base::theme::{self, motion, style};
use egui::{Rect, Sense, Ui};
use review_core::ProviderKind;

use super::super::{Group, header};
use super::light::{self, Axis};
use crate::pull_request_list::favorites::FavoriteQueries;
use crate::pull_request_list::pauses::Pauses;
use crate::pull_request_list::queries::ConnectionResult;

/// The bar's thickness, and how far its hit area reaches up into the header.
const THICKNESS: f32 = 2.0;
const HIT_HEIGHT: f32 = 8.0;

/// How a card's listing refreshes, when it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in super::super) enum CardRefresh {
    Updating,
    /// Held by the rate-limit pause of this platform.
    Held(ProviderKind),
}

impl CardRefresh {
    /// A connection's card: the refresh the user asked for is under way, or held by a pause.
    pub(in super::super) fn of_connection(
        result: &ConnectionResult,
        pauses: &Pauses,
    ) -> Option<Self> {
        if !result.is_checking() {
            None
        } else if result.is_held(pauses) {
            Some(Self::Held(result.kind))
        } else {
            Some(Self::Updating)
        }
    }

    /// The Favorites card: updating while the user's refresh of one starred repository is under
    /// way, else held while a pause holds one back.
    pub(in super::super) fn of_favorites(
        queries: &FavoriteQueries,
        pauses: &Pauses,
    ) -> Option<Self> {
        let checking = || queries.cards().iter().filter(|result| result.is_checking());
        if checking().any(|result| !result.is_held(pauses)) {
            Some(Self::Updating)
        } else {
            checking().next().map(|result| Self::Held(result.kind))
        }
    }

    /// The bar's tooltip for the card named `name`.
    fn words(self, name: &str) -> String {
        match self {
            Self::Updating => format!("Updating the pull requests of {name}"),
            Self::Held(kind) => format!(
                "{name} waits for {} to accept requests again; its pull requests update on their own",
                kind.label()
            ),
        }
    }
}

/// Paints `group`'s bar along the bottom of its `header`, fading with its state; while the state
/// holds, its words are there from the first frame of the fade.
pub(in super::super) fn paint(ui: &Ui, header: Rect, group: &Group<'_>) {
    let id = ui.scope_id().with(("card_refresh", group.key()));
    let fade = motion::toggle(ui.ctx(), id, group.refresh.is_some(), motion::MEDIUM);
    let strip = strip(header, group.opening > 0.0);
    // Fading out, the bar keeps the look it had.
    let last = id.with("last");
    let shown = match group.refresh {
        Some(refresh) => {
            ui.data_mut(|data| data.insert_temp(last, refresh));
            say(ui, id, strip, refresh.words(&header::name(group)));
            refresh
        }
        None => match ui.data(|data| data.get_temp::<CardRefresh>(last)) {
            Some(refresh) => refresh,
            None => return,
        },
    };
    if fade <= 0.0 {
        return;
    }
    let palette = theme::palette(ui.ctx());
    let mut painter = ui.painter_at(strip);
    painter.multiply_opacity(fade);
    match shown {
        CardRefresh::Updating => {
            light::paint_updating(ui, &painter, (strip, Axis::Horizontal), &palette);
        }
        CardRefresh::Held(_) => {
            light::paint_waiting(&painter, (strip, Axis::Horizontal), palette.border_strong);
        }
    }
}

/// The bar's state in `words`: the tooltip and accessible name of a hit area over `strip`.
fn say(ui: &Ui, id: egui::Id, strip: Rect, words: String) {
    let hit = Rect::from_x_y_ranges(strip.x_range(), strip.bottom() - HIT_HEIGHT..=strip.bottom());
    let response = ui.interact(hit, id.with("hit"), Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &words));
    response.on_hover_text(words);
}

/// Where the bar goes: on the seam above the rows of an open card, inside the 1 px border; on a
/// collapsed card above the border, between the round bottom corners.
fn strip(header: Rect, is_open: bool) -> Rect {
    if is_open {
        Rect::from_x_y_ranges(
            header.left() + 1.0..=header.right() - 1.0,
            header.bottom() - THICKNESS..=header.bottom(),
        )
    } else {
        let corner = f32::from(style::RADIUS_CARD);
        Rect::from_x_y_ranges(
            header.left() + corner..=header.right() - corner,
            header.bottom() - 1.0 - THICKNESS..=header.bottom() - 1.0,
        )
    }
}
