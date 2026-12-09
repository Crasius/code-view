//! The cards of a pull request list: one per connection, each a view of one list of the lists
//! service (`Services::lists`), which loads, caches, schedules and merges. A card is the list's key
//! plus what the page keeps of it ([`view::Shown`], the changed marks, the leaving rows); its recipe
//! is set once, when the card is built. Each frame the page leases the open cards on screen
//! ([`leases`]) while it is shown, keeps its lists current whether shown or not, and syncs every
//! card with its view ([`view::sync`]), also while it is hidden; the owner's refresh asks the
//! leased ones and owes it to the others, and the page's Retry leases the failed ones until their
//! load landed.
//!
//! A card's key names its connection by the stamp the lists hold (`Lists::stamp`): an edited host,
//! organisation or token presence lists under a key of its own. [`cache_stamp`] is the same idea for
//! the page cache keys of the repository picker. A card's key and recipe come from one place
//! ([`listing`]), which also gives the overview's repository filter its own list.

use std::collections::{BTreeSet, HashSet};

use cv_runtime::lists::{ConnectionStamp, ListKey};
use cv_runtime::route::PullRequestKey;
use cv_services::Services;
use review_core::http::Api;
use review_core::listing::ListAsk;
use review_core::{Connection, ProviderKind, PullRequestScope, PullRequestSummary, StateFilter};

pub(super) use self::card::{failed_keys, is_due, seen};
pub(crate) use self::card_freshness::{CardFreshness, Moment};
pub(crate) use self::connections::cache_stamp;
use self::connections::takes_part;
pub(super) use self::connections::{knows_me, signature};
use self::leases::{Leasing, Names};
use self::listing::Filtered;
#[cfg(test)]
pub(super) use self::listing::ask;
pub(super) use self::listing::{Asked, Listing, set_recipes, unplanned};
use super::ListSource;
use super::changes::RowChanges;

mod card;
pub(crate) mod card_freshness;
mod connections;
pub(crate) mod leases;
mod listing;
pub(crate) mod sources;
pub(crate) mod view;

/// One connection's card: the list it shows, the page's copy of it and the rows on their way out
/// (see the module doc).
pub(crate) struct ConnectionResult {
    pub connection_id: String,
    pub connection_name: String,
    pub kind: ProviderKind,
    /// The connection has a token ([`Self::has_token`]).
    has_token: bool,
    /// The connection's web root, for the platform mark's host.
    pub base_url: String,
    /// The list it shows; `None` without its connection's stamp, and for a test card.
    key: Option<ListKey>,
    /// What the card lists.
    ask: ListAsk,
    /// The Favorites lane's card of a starred repository (`Self::star`).
    is_star: bool,
    /// The APIs its units go through ([`Self::is_held`]).
    apis: Vec<Api>,
    shown: view::Shown,
    /// The last write of the user's the rows show ([`cv_services::writes::Writes::last`]).
    writes_seen: u64,
    leaving: Vec<Leaving>,
    changes: RowChanges,
}

/// A row on its way out of the list: a write of the user's moved it out of the state filter (a
/// merge out of the open list). It collapses where it was instead of vanishing at once.
pub(crate) struct Leaving {
    pub row: PullRequestSummary,
    /// Its place among the rows it left.
    pub index: usize,
    /// When it started to leave ([`Services::now`]).
    pub since: f64,
}

/// How long a row takes to leave; it is gone for the lists after this, and the rows paint it shorter
/// on the way ([`super::list_rows`]).
pub(crate) const LEAVE_SECONDS: f32 = cv_base::theme::motion::MEDIUM;

/// What the cards were built for; a change rebuilds them.
#[derive(Clone, PartialEq, Eq)]
struct QueryKey {
    scope: PullRequestScope,
    state: StateFilter,
    /// Id, platform, host, organizations and whether a token is set, per connection, with the
    /// stamp the lists hold for it.
    connections: Vec<(String, Option<ConnectionStamp>)>,
    /// The lists' count of dropped connections (`Lists::epoch`): a connection saved twice while
    /// the page was hidden may have its old stamp again, and its lists need their recipes again.
    epoch: u64,
}

#[derive(Default)]
pub(crate) struct ConnectionQueries {
    key: Option<QueryKey>,
    results: Vec<ConnectionResult>,
    /// The overview groups can collapse (and then lease nothing); a repository list cannot.
    collapsible: bool,
    /// The lease holder: the overview's or the repository page's.
    holder: &'static str,
    leasing: Leasing,
    /// The overview's repository filter (`listing`).
    filtered: Filtered,
}

impl ConnectionQueries {
    /// Builds the cards when the role, state filter or connections changed; each plans its list
    /// unless the store can load it; `listing::Filtered` swaps one card for the repository filter.
    /// `asked`: the shown page follows the owner, the app reads ahead (`Leasing::rebuilt`).
    pub(crate) fn ensure(
        &mut self,
        services: &mut Services,
        source: &ListSource,
        scope: PullRequestScope,
        state: StateFilter,
        asked: Asked,
    ) {
        let connections = services.connections.all().iter();
        let stamped = connections.map(|it| (signature(it), services.lists.stamp(&it.id)));
        let epoch = services.lists.epoch();
        let key = QueryKey { scope, state, connections: stamped.collect(), epoch };
        let filter = services.settings.list_filters.repository.clone();
        let filter = filter.filter(|_| source.is_overview());
        if self.key.as_ref() == Some(&key) {
            let cards = (&mut self.results[..], &mut self.leasing);
            return self.filtered.follow(services, cards, (scope, state), filter.as_ref(), asked);
        }
        if self.key.as_ref().is_some_and(|old| old.state != key.state) {
            self.leasing.switch_state();
        }
        self.key = Some(key);
        self.results.clear();
        self.collapsible = source.is_overview();
        self.holder = if source.is_overview() { "overview" } else { "repository" };
        let (connections, repository): (Vec<Connection>, Option<&String>) = match source {
            ListSource::Overview => {
                let all = services.connections.all().iter();
                (all.filter(|it| takes_part(it, scope)).cloned().collect(), None)
            }
            ListSource::Repository { connection_id, repository_key } => (
                services.connection(connection_id).cloned().into_iter().collect(),
                Some(repository_key),
            ),
        };
        let reviewed_by = super::person::reviewed_by(&services.settings.list_filters);
        for connection in connections {
            let listing = repository.map_or_else(
                || Listing::connection(scope, state),
                |repository| {
                    Listing::repository(scope, state, repository).reviewed_by(reviewed_by.clone())
                },
            );
            self.results.push(ConnectionResult::new(services, &connection, listing));
        }
        let cards = (&mut self.results[..], &mut self.leasing);
        self.filtered.rebuilt(services, cards, (scope, state), filter.as_ref());
        let cards = self.results.iter().chain(self.filtered.own());
        let keys: HashSet<&ListKey> = cards.filter_map(|it| it.key()).collect();
        let asked = if self.collapsible { Asked::AsItAppears } else { asked };
        self.leasing.rebuilt(services, &keys, asked);
    }

    /// A group was expanded (a user action): the owner asks for it unless a fresh answer shows or a
    /// load of it flies; that load answers the owner, and when it ends without an answer of this
    /// run the owner's ask goes out then (`Leasing::ask_unless_flying`). The card as the frame's
    /// sync copied it says whether it is due; the store, read after the flight, says whether a load
    /// landed since (`leases::is_fresh`).
    pub(crate) fn expand(&mut self, services: &Services, connection_id: &str) {
        let card = self.results.iter().find(|result| result.connection_id == connection_id);
        let due = card.filter(|card| is_due(card, services)).and_then(|card| card.key().cloned());
        let now = services.wall_now();
        self.leasing
            .ask_unless_flying(services, due, |lists, key| leases::is_fresh(lists, key, now));
    }

    /// Brings every card up to date with its view, as `reader` reads it, the filtered
    /// connection's own card too.
    pub(crate) fn sync(&mut self, services: &Services, reader: view::Reader) {
        for result in self.results.iter_mut().chain(self.filtered.own_mut()) {
            let is_leased = result.key().is_some_and(|key| self.leasing.is_leased(key));
            view::sync(result, services, is_leased, reader);
        }
    }

    /// The owner's Refresh or Retry of every card: the leased ones load now, the failed ones off
    /// screen or collapsed once leased for it (`leases`), the others once they come on screen and
    /// open.
    pub(crate) fn revalidate(&mut self, services: &Services) {
        self.leasing.retry(failed_keys(&self.results));
        let keys = self.cards_and_own().filter_map(|result| result.key().cloned());
        self.leasing.refresh(services, keys.collect::<Vec<_>>());
    }

    /// The owner's Refresh or Retry of one card.
    pub(crate) fn refresh(&mut self, services: &Services, connection_id: &str) {
        let card = self.results.iter().find(|result| result.connection_id == connection_id);
        self.leasing.refresh(services, card.and_then(|card| card.key().cloned()));
    }

    /// After the frame's cards were painted: leases the open cards in `on_screen` (connection ids)
    /// for this frame, beside the filter's card its connection's own; a lease of a repository's
    /// list (the filter's, the repository page's) names the repository.
    pub(crate) fn lease(&mut self, services: &mut Services, on_screen: &BTreeSet<String>) {
        let is_open = |id: &String| on_screen.contains(id) && !self.is_collapsed(services, id);
        let shown = self.cards_and_own().filter(|result| is_open(&result.connection_id));
        let keys = shown.filter_map(|result| result.key().cloned()).collect();
        self.leasing.set(services, self.holder, keys, Names::Repository);
    }

    /// Every card, and the filtered connection's own one aside: all the page loaded.
    pub(crate) fn cards_and_own(&self) -> impl Iterator<Item = &ConnectionResult> {
        self.results.iter().chain(self.filtered.own())
    }

    /// The user saw the row of `pull_request`: no card marks it any more, the own one aside too.
    pub(in crate::pull_request_list) fn seen(&mut self, pull_request: &PullRequestKey) {
        seen(&mut self.results, pull_request);
        seen(self.filtered.own_mut().map(std::slice::from_mut).unwrap_or_default(), pull_request);
    }

    /// The cards' leases and what they keep (`leases`).
    pub(crate) fn leasing(&self) -> &Leasing {
        &self.leasing
    }

    /// True for a collapsed overview group.
    fn is_collapsed(&self, services: &Services, connection_id: &str) -> bool {
        self.collapsible && services.settings.collapsed_connections.contains(connection_id)
    }

    pub(crate) fn is_collapsible(&self) -> bool {
        self.collapsible
    }

    /// Every card, in the order they are drawn.
    pub(crate) fn cards(&self) -> &[ConnectionResult] {
        &self.results
    }

    /// Every card, for tests that change one.
    #[cfg(test)]
    pub(in crate::pull_request_list) fn cards_mut(&mut self) -> &mut [ConnectionResult] {
        &mut self.results
    }

    /// The overview's cards, as if built for its filters.
    #[cfg(test)]
    pub(crate) fn of_cards_for_test(results: Vec<ConnectionResult>) -> Self {
        Self { results, ..Self::default() }
    }

    /// One connection's rows as if they had loaded, for tests of what reads them.
    #[cfg(test)]
    pub(crate) fn loaded_for_test(
        connection_id: &str,
        kind: ProviderKind,
        rows: Vec<PullRequestSummary>,
    ) -> Self {
        let results = vec![ConnectionResult::loaded_for_test(connection_id, kind, rows)];
        Self { results, ..Self::default() }
    }
}

/// The key of `summary`, listed by the connection `connection_id`.
pub(super) fn key_of(connection_id: &str, summary: &PullRequestSummary) -> PullRequestKey {
    PullRequestKey {
        connection_id: connection_id.to_owned(),
        repository_key: summary.repository_key.clone(),
        number: summary.number,
    }
}

#[cfg(test)]
pub(super) mod tests;
