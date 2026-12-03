//! What each card lists this frame: a connection's card ([`connection`]) and the overview's
//! Favorites card ([`favorites`]), as the rows the list paints, grouped by repository under their
//! section headers when the overview asks for it ([`sections`]).

pub(crate) mod footer;
pub(crate) mod sections;

use cv_base::theme::motion;
use egui::{Id, Ui};
use review_core::PullRequestSummary;
use review_store::SectionCard;

use self::footer::Footer;
use super::super::favorites::FavoriteQueries;
use super::super::queries::{ConnectionQueries, ConnectionResult, card_freshness};
use super::{
    CardRefresh, FAVORITES_KEY, FavoritesLane, Group, Header, Hosts, ROW_HEIGHT, Row, RowFilter,
    SKELETON_HEIGHT, SKELETON_ROWS, filter, leaving, row_height,
};

/// A connection's card: skeleton rows until its first answer, a note when it failed or waits for
/// the host's rate limit, then its matching rows (on a repository's list also the rows other lists
/// brought before its own answer, which its header does not count), and a footer when a unit
/// stopped at its row limit.
/// While a unit has not answered, the note or the rows keep the skeleton's height
/// ([`keep_skeleton_height`]); while a pause holds the connection, below a still "Waiting" note.
pub(crate) fn connection<'a>(
    ui: &Ui,
    queries: &ConnectionQueries,
    hosts: &Hosts<'_>,
    filter: &RowFilter,
    result: &'a ConnectionResult,
) -> Group<'a> {
    let is_ready = result.rows().is_some() || result.error().is_some();
    let opacity = motion::reveal(
        ui.ctx(),
        Id::unique(("pull_request_list", &result.connection_id)),
        is_ready,
    );
    let is_open = !(queries.is_collapsible() && hosts.collapsed.contains(&result.connection_id));
    let opening = motion::toggle(
        ui.ctx(),
        Id::unique(("pull_request_group_open", &result.connection_id)),
        is_open,
        motion::MEDIUM,
    );
    let mut body = Vec::new();
    let mut count = None;
    // A pause can last minutes; a still note says why instead of a skeleton shimmering on.
    let is_held = hosts.pauses.holds_any(&result.connection_id);
    if let Some(pull_requests) = result.rows() {
        let mut matching: Vec<&PullRequestSummary> = pull_requests
            .iter()
            .filter(|pull_request| filter.matches(&result.connection_id, pull_request))
            .collect();
        if hosts.lifts_favorites {
            filter::favorites_first(&mut matching, &result.connection_id, hosts.favorites);
        }
        let own = matching.iter().filter(|pull_request| result.counts(pull_request));
        count = result.has_own_answer().then(|| own.count());
        // A preview says no empty result: its own list may still bring rows.
        let is_complete = !result.is_unanswered() && !result.is_previewing();
        if matching.is_empty() && is_complete {
            // The overview filter's own list is the repository's: its note names it.
            let repository = result.repository().filter(|_| queries.is_collapsible());
            body.push(Row::Empty { is_filtered: !pull_requests.is_empty(), repository });
        }
        body.extend(matching.into_iter().map(|pull_request| Row::Item(result, pull_request)));
        leaving::insert(ui.ctx(), &mut body, 0, result, filter);
        if let Some(grouping) = hosts.sections {
            sections::split(&mut body, SectionCard::Connection, grouping);
        }
        if !is_complete {
            if is_held {
                body.push(Row::Waiting(result.kind));
            }
            keep_skeleton_height(&mut body, is_held);
        }
        body.extend(Footer::of(result).map(Row::Footer));
    } else if result.error().is_some() {
        body.push(Row::Message(result));
        if result.is_unanswered() {
            keep_skeleton_height(&mut body, is_held);
        }
    } else if is_held {
        body.push(Row::Waiting(result.kind));
        keep_skeleton_height(&mut body, true);
    } else {
        body.extend((0..SKELETON_ROWS).map(Row::Skeleton));
    }
    let refresh = CardRefresh::of_connection(result, hosts.pauses);
    let freshness = card_freshness::of(result, hosts.moment);
    Group { header: Header::Connection(result), count, body, opening, opacity, refresh, freshness }
}

/// The Favorites card: skeleton rows until one starred repository answered (or failed, or waits
/// for its host's rate limit); then the rows of every repository that answered, mixed, most
/// recently updated first, each repository's as it answers, and below them what failed or waits,
/// then a footer per repository whose list was cut.
/// A repository still loading adds no row; the lane's chip says it loads, and the lane keeps its
/// skeleton's height until every repository answered ([`keep_skeleton_height`]). What the role hides
/// leads the card from the start, so it stays put while the rest loads.
pub(crate) fn favorites<'a>(
    ui: &Ui,
    lane: &'a FavoritesLane<'a>,
    hosts: &Hosts<'_>,
    filter: &RowFilter,
) -> Group<'a> {
    let queries: &'a FavoriteQueries = lane.queries;
    let is_waiting = |result: &ConnectionResult| hosts.pauses.holds_any(&result.connection_id);
    let is_answered =
        |result: &ConnectionResult| result.rows().is_some() || result.error().is_some();
    let cards = queries.cards();
    let is_settled =
        cards.is_empty() || cards.iter().any(|result| is_answered(result) || is_waiting(result));
    let opacity =
        motion::reveal(ui.ctx(), Id::unique(("pull_request_list", FAVORITES_KEY)), is_settled);
    let opening = motion::toggle(
        ui.ctx(),
        Id::unique(("pull_request_group_open", FAVORITES_KEY)),
        !lane.is_collapsed,
        motion::MEDIUM,
    );
    let header =
        Header::Favorites { repositories: lane.repositories, hidden: lane.hidden_repositories() };
    let mut body: Vec<Row<'a>> = lane.hidden.iter().map(Row::HiddenFavorites).collect();
    let mut count = None;
    if lane.repositories == 0 && lane.hidden.is_empty() {
        body.push(Row::NoFavorites);
    } else if !is_settled {
        body.extend((0..SKELETON_ROWS).map(Row::Skeleton));
    } else {
        let rows = queries.rows();
        let loaded = rows.len();
        let matching: Vec<_> = rows
            .into_iter()
            .filter(|(result, pull_request)| filter.matches(&result.connection_id, pull_request))
            .collect();
        // Counted as before rows other lists brought could show: the rows of its cards' own
        // answers, once one answered, failed or waits.
        let has_own = |result: &ConnectionResult| {
            result.has_own_answer() || result.error().is_some() || is_waiting(result)
        };
        let own = matching.iter().filter(|(result, row)| result.counts(row)).count();
        count = (cards.is_empty() || cards.iter().any(has_own)).then_some(own);
        let unanswered: Vec<Row<'a>> = cards
            .iter()
            .filter(|result| result.rows().is_none())
            .filter_map(|result| {
                if result.error().is_some() {
                    Some(Row::Message(result))
                } else {
                    is_waiting(result).then_some(Row::Waiting(result.kind))
                }
            })
            .collect();
        // A preview is no list's answer yet: the lane says no empty result over it.
        let is_pending = |card: &&ConnectionResult| card.is_unanswered() || card.is_previewing();
        let is_complete = !cards.iter().any(|card| is_pending(&card));
        let has_all_answered = is_complete && cards.iter().all(is_answered);
        if matching.is_empty() && unanswered.is_empty() && has_all_answered {
            body.push(Row::Empty { is_filtered: loaded > 0, repository: None });
        }
        let first = body.len();
        body.extend(
            matching.into_iter().map(|(result, pull_request)| Row::Item(result, pull_request)),
        );
        leaving::insert_by_update(ui.ctx(), &mut body, first, queries.cards(), filter);
        if let Some(grouping) = hosts.sections {
            sections::split(&mut body, SectionCard::Favorites, grouping);
        }
        body.extend(unanswered);
        body.extend(cards.iter().filter_map(Footer::in_lane).map(Row::Footer));
        if !is_complete {
            // Only paused repositories left: their notes say why, and nothing shimmers on.
            let is_held = cards.iter().filter(is_pending).all(is_waiting);
            keep_skeleton_height(&mut body, is_held);
        }
    }
    let refresh = CardRefresh::of_favorites(queries, hosts.pauses);
    let freshness = card_freshness::roll_up(queries.cards(), hosts.moment);
    Group { header, count, body, opening, opacity, refresh, freshness }
}

/// A card whose list has a unit that has not answered yet keeps the height of its skeleton: the
/// rows that are there, then placeholder rows below them. So nothing below the card moves up, and
/// no card below comes on screen and loads, before the list is complete; the card changes its
/// height once, when the last unit answered or failed. `is_held`: only a pause holds what is
/// missing, so the placeholder rows hold still ([`Row::Held`]).
fn keep_skeleton_height(body: &mut Vec<Row<'_>>, is_held: bool) {
    let mut height: f32 = body.iter().map(row_height).sum();
    let mut seed = 0;
    while height < SKELETON_HEIGHT {
        body.push(if is_held { Row::Held(seed) } else { Row::Skeleton(seed) });
        seed += 1;
        height += ROW_HEIGHT;
    }
}
