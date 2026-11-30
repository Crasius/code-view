//! A card's refresh bar: while the card's listing refreshes as a whole (F5, the periodic refresh,
//! the first fetch of new pull requests), a 2 px strip on the seam between its header and its rows
//! says which card is still on its way, in the row edge's vocabulary ([`super::light`]):
//! - updating: a short light travels along the card, left to right;
//! - held: the host's rate-limit pause holds the listing back ([`crate::pull_request_list::pauses`]); still
//!   dots, as a row's waiting edge, since the light would draw every frame of a pause that lasts
//!   up to an hour.
//!
//! A failed refresh keeps its "Not updated" in the header ([`super::super::header`]) and shows no bar. A
//! collapsed card has no seam: its bar sits inside the header, clear of the round bottom corners.
//! The bar fades in and out and takes no room, so nothing moves. Color and motion say nothing to a
//! screen reader: the header's accessible name ends with the state ([`CardRefresh::suffix`]), and
//! the bar's hit area carries it in words as its tooltip and accessible name.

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
    /// A connection's card: its newer listing is under way or held; none once it failed.
    pub(in super::super) fn of_connection(
        result: &ConnectionResult,
        pauses: &Pauses,
    ) -> Option<Self> {
        if result.load.refresh_error().is_some() || !result.load.is_refreshing() {
            None
        } else if result.is_refreshing(pauses) {
            Some(Self::Updating)
        } else {
            Some(Self::Held(result.kind))
        }
    }

    /// The Favorites card: updating while one starred repository's listing is under way, else
    /// held while a pause holds one back; none once one failed.
    pub(in super::super) fn of_favorites(
        queries: &FavoriteQueries,
        pauses: &Pauses,
    ) -> Option<Self> {
        if queries.refresh_error().is_some() {
            None
        } else if queries.is_refreshing(pauses) {
            Some(Self::Updating)
        } else {
            let held = queries.results.iter().find(|result| result.load.is_refreshing());
            held.map(|result| Self::Held(result.kind))
        }
    }

    /// What the header's accessible name ends with.
    pub(in super::super) fn suffix(self) -> String {
        match self {
            Self::Updating => ", updating".to_owned(),
            Self::Held(kind) => format!(", waiting for {}", kind.label()),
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
