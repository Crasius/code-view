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
//! A row that moved is followed only together with the row after it: rows that come or go above
//! move every kept row alike and are taken up as before; a lone row that leaves the top edge for
//! another place (a pull request whose newer activity sorts it to the top of its card) counts as
//! gone, and the rows below it stay where they are; two or more rows at the top edge that move
//! together (a repository's section that moves up as a block) keep their place. When the row at
//! the top edge did not move, nothing is placed, so whatever changes below it (a card or a section
//! that opens or closes, a row that leaves) changes on screen as it does without the anchor.
//!
//! Nothing is taken up at the top (offset 0, or pulled past it), where a new first row shows at the
//! top; nor in a frame in which the owner changed what the page lists or how it orders it (a role,
//! state, person or repository filter, a collapse or expand of a card, the grouping by repository,
//! a star, another page: [`listed`]), in the first frame the list is drawn after frames it was not
//! (a position egui restores on Back), and in a frame in which J or K jumps to a row. The wheel, a
//! drag and a fling act on the placed offset, so they move the rows by their own delta; a drag of
//! the bar sets the offset itself and wins.
//!
//! Cost, besides the list's own (it builds every card's rows each frame, and its total height sums
//! them): the cards' tops are worked out once per frame into a buffer the anchor keeps
//! ([`Anchor::measure`]: each card's height, which sums its rows); [`listed`] hashes each card's
//! list and the starred repositories; [`Anchor::keep`] walks the cards by their tops and the kept
//! card's rows from its first down to the viewport's bottom, and keeps at most [`KEPT`] rows of
//! the screen, one hash per row on screen. A frame without a change finds one kept row: its card at
//! its old index and the row at its old place (one hash each), and the rows above it in its card
//! summed. A frame of a plain change above finds two, any other change at most [`KEPT`]; a kept
//! row that is not at its old place searches its card's rows by identity. The anchor's buffers
//! keep their capacity, and it goes back into the same slot of egui's memory each frame, so after
//! the first frame it allocates only when the page lists something else (its copy of the rows'
//! filter).

use egui::scroll_area::State;
use egui::{Context, Id, Rect, Ui};

use super::super::{
    FavoritesLane, GROUP_GAP, Group, HEADER_HEIGHT, Hosts, Row, RowFilter, row_height,
};
use crate::pull_request_list::queries::ConnectionQueries;

/// The rows of the last frame's screen that are kept, from its top edge down: our bound, more than
/// a tall window shows.
const KEPT: usize = 32;

/// A move of a kept row this small is none, and two moves this close are one. [`find`] and
/// [`Anchor::keep`] add the heights from [`Anchor::measure`]'s tops in the same order and in `f64`,
/// so a row that did not move comes out at the same top exactly, and two rows that moved alike
/// come out with moves far closer than this.
const SLACK: f64 = 0.001;

/// One row of the last frame's screen.
#[derive(Clone, Copy)]
struct Kept {
    /// Its card ([`card_id`]) and that card's index then, and its own identity ([`identity`]).
    card: Id,
    index: usize,
    id: Id,
    /// Its place in its card's body; `None` for the card's header.
    place: Option<usize>,
    /// Where it started in the list's content.
    top: f64,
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
    /// Where each card of this frame starts and ends in the list's content ([`Self::measure`]).
    cards: Vec<(f64, f64)>,
}

/// Where the list in `ui` keeps its [`Anchor`] in egui's memory.
pub(in super::super) fn id(ui: &Ui) -> Id {
    ui.make_persistent_id("pull_request_rows_anchor")
}

impl Anchor {
    /// Takes what the list kept out of egui's memory; [`Self::store`] puts it back.
    pub(in super::super) fn load(ctx: &Context, id: Id) -> Self {
        ctx.data_mut(|data| std::mem::take(data.get_temp_mut_or_default::<Self>(id)))
    }

    pub(in super::super) fn store(self, ctx: &Context, id: Id) {
        // Into the slot `load` emptied, so egui's memory boxes no new value each frame.
        ctx.data_mut(|data| *data.get_temp_mut_or_default::<Self>(id) = self);
    }

    /// The scroll offset the list ended its last frame with.
    #[cfg(test)]
    pub(in super::super) fn offset_for_test(ctx: &Context, id: Id) -> f32 {
        ctx.data(|data| data.get_temp::<Self>(id)).map_or(0.0, |anchor| anchor.offset)
    }

    /// Works out once where each of this frame's `groups` starts and ends, for [`Self::placed`]
    /// and [`Self::keep`].
    pub(in super::super) fn measure(&mut self, groups: &[Group<'_>]) {
        self.cards.clear();
        let mut top = f64::from(GROUP_GAP);
        for group in groups {
            let bottom = top + f64::from(group.height());
            self.cards.push((top, bottom));
            top = bottom + f64::from(GROUP_GAP);
        }
    }

    /// The offset that keeps the rows at the top edge in place this frame, when the list changed
    /// above them by itself (module doc); `listed` and `filter` say what the page lists, and
    /// `jumps` that J or K scrolls to a row this frame. [`Self::measure`] ran for `groups`.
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
        let cards = &self.cards;
        let mut found = self
            .rows
            .iter()
            .filter_map(|kept| Some((kept.id, find(groups, cards, kept)? - kept.top)));
        let (mut id, mut moved) = found.next()?;
        if moved.abs() <= SLACK {
            return None;
        }
        // A row whose move the next found row does not share was re-ordered against the rows
        // below it and counts as gone; the last one counts only when it is the only one found.
        let mut is_only = true;
        loop {
            match found.next() {
                Some((_, next)) if (next - moved).abs() <= SLACK => break,
                Some(next) => (id, moved, is_only) = (next.0, next.1, false),
                None if is_only => break,
                None => return None,
            }
        }
        if moved.abs() <= SLACK {
            return None;
        }
        self.holding = Some(id);
        #[expect(clippy::cast_possible_truncation, reason = "egui takes the offset as an f32")]
        let offset = (f64::from(self.offset) + moved).max(0.0) as f32;
        Some(offset)
    }

    /// Keeps the rows of `viewport` (the list's content as the frame showed it) and the offset
    /// `state` ended the frame with; [`Self::measure`] ran for `groups`.
    pub(in super::super) fn keep(&mut self, groups: &[Group<'_>], viewport: Rect, state: &State) {
        self.offset = state.unclamped_offset().y;
        self.is_pulled = state.clamped_offset() != state.unclamped_offset();
        self.rows.clear();
        let view = (f64::from(viewport.top()), f64::from(viewport.bottom()));
        for (index, (group, &span)) in groups.iter().zip(&self.cards).enumerate() {
            if span.0 >= view.1 || self.rows.len() == KEPT {
                break;
            }
            if span.1 > view.0 {
                keep_card(&mut self.rows, (index, group), span, view);
            }
        }
        if let Some(at) =
            self.holding.and_then(|id| self.rows.iter().position(|kept| kept.id == id))
        {
            self.rows.drain(..at);
        }
    }
}

/// Keeps in `rows` the rows of the card at `index`, which spans `top..bottom`, that lie in the
/// viewport `view_top..view_bottom`.
fn keep_card(
    rows: &mut Vec<Kept>,
    (index, group): (usize, &Group<'_>),
    (top, bottom): (f64, f64),
    (view_top, view_bottom): (f64, f64),
) {
    let card = card_id(group);
    if top + f64::from(HEADER_HEIGHT) > view_top {
        rows.push(Kept { card, index, id: card.with("header"), place: None, top });
    }
    let end = bottom.min(view_bottom);
    let mut row_top = top + f64::from(HEADER_HEIGHT);
    for (place, row) in group.body.iter().enumerate() {
        if row_top >= end || rows.len() == KEPT {
            break;
        }
        let height = f64::from(row_height(row));
        if row_top + height > view_top
            && let Some(id) = identity(card, row)
        {
            rows.push(Kept { card, index, id, place: Some(place), top: row_top });
        }
        row_top += height;
    }
}

/// What the page lists and how it orders it, as far as the owner chooses it: its cards' lists
/// (role, state, the repository filter's own list, the repository page's, the starred
/// repositories' in the lane), the collapsed cards, the Favorites lane's state, whether the rows
/// are grouped by repository, and the starred repositories, whose rows lead each card while the
/// lane is hidden. A change of it is the owner's (module doc).
pub(in super::super) fn listed(
    queries: &ConnectionQueries,
    lane: Option<&FavoritesLane<'_>>,
    hosts: &Hosts<'_>,
) -> Id {
    let lane_cards = lane.map(|lane| lane.queries.cards()).unwrap_or_default();
    let cards = queries.cards().iter().chain(lane_cards);
    let start = Id::unique((
        "pull_request_rows_listed",
        lane.map(|lane| lane.is_collapsed),
        hosts.collapsed,
        hosts.sections.is_some(),
        hosts.favorites.repositories(),
    ));
    cards.fold(start, |id, card| id.with((&card.connection_id, card.key())))
}

/// Where the kept row starts in this frame's content, if it is still there; `cards` are the
/// frame's spans ([`Anchor::measure`]).
fn find(groups: &[Group<'_>], cards: &[(f64, f64)], kept: &Kept) -> Option<f64> {
    let is_card = |group: &Group<'_>| card_id(group) == kept.card;
    let index = if groups.get(kept.index).is_some_and(is_card) {
        kept.index
    } else {
        groups.iter().position(is_card)?
    };
    let (top, _) = *cards.get(index)?;
    let Some(place) = kept.place else {
        return Some(top);
    };
    let body = &groups[index].body;
    let is_kept = |row: &Row<'_>| identity(kept.card, row) == Some(kept.id);
    let place =
        if body.get(place).is_some_and(is_kept) { place } else { body.iter().position(is_kept)? };
    let header = top + f64::from(HEADER_HEIGHT);
    Some(body[..place].iter().fold(header, |top, row| top + f64::from(row_height(row))))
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
