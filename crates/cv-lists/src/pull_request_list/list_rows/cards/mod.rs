//! What each card lists this frame: a connection's card ([`connection`]) and the overview's
//! Favorites card ([`favorites`]), as the rows the list paints, grouped by repository under their
//! section headers when the overview asks for it ([`sections`]).

pub(crate) mod footer;
pub(crate) mod sections;

use cv_base::theme::motion;
use egui::{Id, Ui};
use review_core::PullRequestSummary;
use review_store::SectionCard;

use super::super::favorites::FavoriteQueries;
use super::super::queries::{ConnectionQueries, ConnectionResult, card_freshness};
use super::{
    CardRefresh, FAVORITES_KEY, FavoritesLane, Group, Header, Hosts, Row, RowFilter, SKELETON_ROWS,
    filter, leaving,
};

/// A connection's card: skeleton rows until its first answer, a note when it failed or waits for
/// the host's rate limit, then its matching rows, and a footer when a unit stopped at its row
/// limit.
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
    if let Some(pull_requests) = result.rows() {
        let mut matching: Vec<&PullRequestSummary> = pull_requests
            .iter()
            .filter(|pull_request| filter.matches(&result.connection_id, pull_request))
            .collect();
        if hosts.lifts_favorites {
            filter::favorites_first(&mut matching, &result.connection_id, hosts.favorites);
        }
        count = Some(matching.len());
        if matching.is_empty() {
            body.push(Row::Empty { is_filtered: !pull_requests.is_empty() });
        }
        body.extend(matching.into_iter().map(|pull_request| Row::Item(result, pull_request)));
        leaving::insert(ui.ctx(), &mut body, 0, result, filter);
        if let Some(grouping) = hosts.sections {
            sections::split(&mut body, SectionCard::Connection, grouping);
        }
        body.extend(result.truncated().map(Row::Footer));
    } else if result.error().is_some() {
        body.push(Row::Message(result));
    } else if hosts.pauses.holds_any(&result.connection_id) {
        // A pause can last minutes; a still note says why instead of a skeleton shimmering on.
        body.push(Row::Waiting(result.kind));
    } else {
        body.extend((0..SKELETON_ROWS).map(Row::Skeleton));
    }
    let refresh = CardRefresh::of_connection(result, hosts.pauses);
    let freshness = card_freshness::of(result, hosts.moment);
    Group { header: Header::Connection(result), count, body, opening, opacity, refresh, freshness }
}

/// The Favorites card: skeleton rows until one starred repository answered (or failed, or waits
/// for its host's rate limit); then the rows of every repository that answered, mixed, most
/// recently updated first, each repository's as it answers, and below them what failed or waits.
/// A repository still loading adds no row; the lane's chip says it loads. What the role hides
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
        count = Some(matching.len());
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
        let has_all_answered = cards.iter().all(is_answered);
        if matching.is_empty() && unanswered.is_empty() && has_all_answered {
            body.push(Row::Empty { is_filtered: loaded > 0 });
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
    }
    let refresh = CardRefresh::of_favorites(queries, hosts.pauses);
    let freshness = card_freshness::roll_up(queries.cards(), hosts.moment);
    Group { header, count, body, opening, opacity, refresh, freshness }
}
