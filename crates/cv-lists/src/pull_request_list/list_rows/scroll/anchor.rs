//! What the owner looks at stays where it is when the list changes above it by itself: an answer
//! that adds or removes rows above the viewport, a card above that goes from its skeleton to its
//! rows, a note above that comes or goes, a row above that leaves eased. The row at the viewport's
//! top edge keeps its place on screen by its identity (a card's header, a pull request in its card,
//! a repository's section), not by its index; when it is gone, or no longer one of these (a row
//! that leaves, a section that closes up), the next row of the last frame's screen that is still
//! there keeps its place. While the change goes on (a row that leaves eases over several frames),
//! the row whose place was kept stays the one, also when the offset brought rows on screen above
//! it. The scroll offset takes the change up in the frame in which the changed rows are first
//! drawn, placed through [`cv_widgets::scroll::placed`]; egui puts the content on the pixel grid,
//! so a row of a fractional height above (one that leaves) leaves the rows within half a pixel.
//!
//! Nothing is taken up at the top (offset 0, or pulled past it), where a new first row shows at the
//! top; nor in a frame in which the owner changed what the page lists (a role, state, person or
//! repository filter, a collapse or expand, a star, another page: [`listed`]), in the first frame
//! the list is drawn after frames it was not (a position egui restores on Back), and in a frame in
//! which J or K jumps to a row. The wheel, a drag and a fling act on the placed offset, so they
//! move the rows by their own delta; a drag of the bar sets the offset itself and wins.
//!
//! Cost: what is kept is at most [`KEPT`] rows of the screen, in a buffer egui's memory holds from
//! frame to frame, so a frame allocates nothing. A frame finds the first kept row in its card at
//! its old place (one hash per card and one for the row) and sums the heights of the rows above
//! it, as the list's own total does; it searches the card's rows by identity only when that place
//! holds another row, which happens only in a frame in which rows above it came or went. A frame
//! in which no height above the top edge changed places nothing.

use std::collections::BTreeSet;

use egui::scroll_area::State;
use egui::{Context, Id, Rect};

use super::super::{FavoritesLane, GROUP_GAP, Group, HEADER_HEIGHT, Row, RowFilter, row_height};
use crate::pull_request_list::queries::ConnectionQueries;

/// The rows of the last frame's screen that are kept, from its top edge down: our bound, more than
/// a tall window shows.
const KEPT: usize = 32;

/// A move of the kept row this small is none: [`find`] adds the heights in the order [`Anchor::keep`]
/// does, so a row that did not move comes out at the same top exactly.
const SLACK: f32 = 0.001;

/// One row of the last frame's screen.
#[derive(Clone, Copy)]
struct Kept {
    /// Its card ([`card_id`]) and its own identity ([`identity`]).
    card: Id,
    id: Id,
    /// Its place in its card's body; `None` for the card's header.
    place: Option<usize>,
    /// Where it started in the list's content.
    top: f32,
}

/// What the list kept of its last frame, in egui's memory between frames (module doc).
#[derive(Clone, Default)]
pub(in super::super) struct Anchor {
    /// The pass it was kept in.
    pass: u64,
    /// What the page listed then ([`listed`]) and the rows' filter.
    listed: Option<Id>,
    filter: Option<RowFilter>,
    /// The scroll offset after that frame, input included, and whether the owner pulled the list
    /// past one of its ends.
    offset: f32,
    is_pulled: bool,
    rows: Vec<Kept>,
    /// The kept row whose place this frame's offset keeps: the next frame keeps its place too
    /// while the change goes on, rather than a row the offset brought on screen above it.
    holding: Option<Id>,
}

impl Anchor {
    /// Takes what the list kept out of egui's memory; [`Self::store`] puts it back.
    pub(in super::super) fn load(ctx: &Context, id: Id) -> Self {
        ctx.data_mut(|data| std::mem::take(data.get_temp_mut_or_default::<Self>(id)))
    }

    pub(in super::super) fn store(self, ctx: &Context, id: Id) {
        ctx.data_mut(|data| data.insert_temp(id, self));
    }

    /// The offset that keeps the row at the top edge in place this frame, when the list changed
    /// above it by itself (module doc); `listed` and `filter` say what the page lists, and `jumps`
    /// that J or K scrolls to a row this frame.
    pub(in super::super) fn placed(
        &mut self,
        ctx: &Context,
        groups: &[Group<'_>],
        (listed, filter): (Id, &RowFilter),
        jumps: bool,
    ) -> Option<f32> {
        self.holding = None;
        let pass = ctx.cumulative_pass_nr();
        let is_same_list = self.listed == Some(listed) && self.filter.as_ref() == Some(filter);
        let follows = self.pass + 1 == pass && is_same_list;
        self.pass = pass;
        if !is_same_list {
            self.listed = Some(listed);
            self.filter = Some(filter.clone());
        }
        if !follows || jumps || self.is_pulled || self.offset <= 0.0 {
            return None;
        }
        let (kept, top) = self.rows.iter().find_map(|kept| Some((kept, find(groups, kept)?)))?;
        let moved = top - kept.top;
        if moved.abs() <= SLACK {
            return None;
        }
        self.holding = Some(kept.id);
        Some((self.offset + moved).max(0.0))
    }

    /// Keeps the rows of `viewport` (the list's content as the frame showed it) and the offset
    /// `state` ended the frame with.
    pub(in super::super) fn keep(&mut self, groups: &[Group<'_>], viewport: Rect, state: &State) {
        self.offset = state.unclamped_offset().y;
        self.is_pulled = state.clamped_offset() != state.unclamped_offset();
        self.rows.clear();
        let mut top = GROUP_GAP;
        for group in groups {
            if top >= viewport.bottom() || self.rows.len() == KEPT {
                break;
            }
            let bottom = top + group.height();
            if bottom > viewport.top() {
                self.keep_card(group, (top, bottom), viewport);
            }
            top = bottom + GROUP_GAP;
        }
        if let Some(at) =
            self.holding.and_then(|id| self.rows.iter().position(|kept| kept.id == id))
        {
            self.rows.drain(..at);
        }
    }

    /// Keeps the rows of the card that spans `top..bottom` that lie in `viewport`.
    fn keep_card(&mut self, group: &Group<'_>, (top, bottom): (f32, f32), viewport: Rect) {
        let card = card_id(group);
        if top + HEADER_HEIGHT > viewport.top() {
            self.rows.push(Kept { card, id: card.with("header"), place: None, top });
        }
        let end = bottom.min(viewport.bottom());
        let mut row_top = top + HEADER_HEIGHT;
        for (place, row) in group.body.iter().enumerate() {
            if row_top >= end || self.rows.len() == KEPT {
                break;
            }
            let height = row_height(row);
            if row_top + height > viewport.top()
                && let Some(id) = identity(card, row)
            {
                self.rows.push(Kept { card, id, place: Some(place), top: row_top });
            }
            row_top += height;
        }
    }
}

/// What the page lists, as far as the owner chooses it: its cards' lists (role, state, the
/// repository filter's own list, the repository page's, the starred repositories), the collapsed
/// cards and the Favorites lane's state. A change of it is the owner's (module doc).
pub(in super::super) fn listed(
    queries: &ConnectionQueries,
    lane: Option<&FavoritesLane<'_>>,
    collapsed: &BTreeSet<String>,
) -> Id {
    let lane_cards = lane.map(|lane| lane.queries.cards()).unwrap_or_default();
    let cards = queries.cards().iter().chain(lane_cards);
    let start =
        Id::unique(("pull_request_rows_listed", lane.map(|lane| lane.is_collapsed), collapsed));
    cards.fold(start, |id, card| id.with((&card.connection_id, card.key())))
}

/// Where the kept row starts in this frame's content, if it is still there.
fn find(groups: &[Group<'_>], kept: &Kept) -> Option<f32> {
    let index = groups.iter().position(|group| card_id(group) == kept.card)?;
    let top = groups[..index].iter().fold(GROUP_GAP, |top, group| top + group.height() + GROUP_GAP);
    let Some(place) = kept.place else {
        return Some(top);
    };
    let body = &groups[index].body;
    let is_kept = |row: &Row<'_>| identity(kept.card, row) == Some(kept.id);
    let place =
        if body.get(place).is_some_and(is_kept) { place } else { body.iter().position(is_kept)? };
    Some(body[..place].iter().fold(top + HEADER_HEIGHT, |top, row| top + row_height(row)))
}

/// A card's identity: its connection, or the Favorites card.
fn card_id(group: &Group<'_>) -> Id {
    Id::unique(("pull_request_card", group.key()))
}

/// A row's identity in its `card`: a pull request by its key, a repository's section by its
/// repository. Rows of no lasting identity (notes, skeleton rows, footers, a row that leaves, a
/// section that closes up) are none.
fn identity(card: Id, row: &Row<'_>) -> Option<Id> {
    match row {
        Row::Item(result, pull_request) => {
            let key = (&result.connection_id, &pull_request.repository_key, pull_request.number);
            Some(card.with(key))
        }
        Row::Section(section) => section.identity().map(|who| card.with(("section", who))),
        _ => None,
    }
}
