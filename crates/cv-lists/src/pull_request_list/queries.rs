//! The cards of a pull request list: one per connection, each a view of one list of the lists
//! service (`Services::lists`), which loads, caches, schedules and merges. A card is the list's key
//! plus what the page keeps of it ([`view::Shown`], the changed marks, the leaving rows); its recipe
//! is set once, when the card is built. Each frame the page leases the open cards on screen
//! ([`leases`]) and syncs every card with its view ([`view::sync`]); the owner's refresh asks the
//! leased ones and owes it to the others.
//!
//! A card's key names its connection by the stamp the lists hold (`Lists::stamp`): an edited host,
//! organisation or token presence lists under a key of its own. [`cache_stamp`] is the same idea for
//! the page cache keys of the repository picker.

use std::collections::{BTreeSet, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};

use cv_runtime::lists::policy::Schedule;
use cv_runtime::lists::{ConnectionStamp, ListKey};
use cv_runtime::route::PullRequestKey;
use cv_services::Services;
use review_core::http::Api;
use review_core::listing::ListAsk;
use review_core::{Connection, ProviderKind, PullRequestScope, PullRequestSummary, StateFilter};

pub(crate) use self::card_freshness::{CardFreshness, Moment};
use self::leases::Leasing;
use super::ListSource;
use super::changes::RowChanges;

mod card;
pub(crate) mod card_freshness;
pub(crate) mod leases;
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
}

impl ConnectionQueries {
    /// Builds the cards when the filter or the connections changed; each sets its list's recipe.
    pub(crate) fn ensure(
        &mut self,
        services: &mut Services,
        source: &ListSource,
        scope: PullRequestScope,
        state: StateFilter,
    ) {
        let connections = services.connections.all().iter();
        let stamped = connections.map(|it| (signature(it), services.lists.stamp(&it.id)));
        let key = QueryKey { scope, state, connections: stamped.collect() };
        if self.key.as_ref() == Some(&key) {
            return;
        }
        self.key = Some(key);
        self.results.clear();
        self.collapsible = source.is_overview();
        self.holder = if source.is_overview() { "overview" } else { "repository" };
        let (connections, repository): (Vec<Connection>, Option<String>) = match source {
            ListSource::Overview => {
                let all = services.connections.all().iter();
                (all.filter(|it| takes_part(it, scope)).cloned().collect(), None)
            }
            ListSource::Repository { connection_id, repository_key } => (
                services.connection(connection_id).cloned().into_iter().collect(),
                Some(repository_key.clone()),
            ),
        };
        for connection in connections {
            let ask = ask(scope, state, repository.clone());
            let result = ConnectionResult::new(services, &connection, ask, repository.clone());
            self.results.push(result);
        }
        let keys: HashSet<&ListKey> = self.results.iter().filter_map(|it| it.key()).collect();
        self.leasing.keep_owed(&keys);
    }

    /// A group was expanded (a user action): the owner asks for it unless a fresh answer shows.
    pub(crate) fn expand(&mut self, services: &Services, connection_id: &str) {
        let card = self.results.iter().find(|result| result.connection_id == connection_id);
        let due = card.filter(|card| is_due(card, services)).and_then(|card| card.key().cloned());
        self.leasing.refresh(services, due);
    }

    /// Brings every card up to date with its view.
    pub(crate) fn sync(&mut self, services: &Services) {
        for result in &mut self.results {
            let is_leased = result.key().is_some_and(|key| self.leasing.is_leased(key));
            view::sync(result, services, is_leased);
        }
    }

    /// The owner's Refresh or Retry of every card: the leased ones load now, the others once they
    /// come on screen and open.
    pub(crate) fn revalidate(&mut self, services: &Services) {
        let keys = self.results.iter().filter_map(|result| result.key().cloned());
        self.leasing.refresh(services, keys.collect::<Vec<_>>());
    }

    /// The owner's Refresh or Retry of one card.
    pub(crate) fn refresh(&mut self, services: &Services, connection_id: &str) {
        let card = self.results.iter().find(|result| result.connection_id == connection_id);
        self.leasing.refresh(services, card.and_then(|card| card.key().cloned()));
    }

    /// The return to the window: the leased cards load now.
    pub(crate) fn refresh_on_return(&self, services: &Services) {
        self.leasing.refresh_on_return(services);
    }

    /// After the frame's cards were painted: leases the open cards in `on_screen` (connection ids)
    /// for this frame.
    pub(crate) fn lease(&mut self, services: &mut Services, on_screen: &BTreeSet<String>) {
        let shown = self.results.iter().filter(|result| {
            !self.is_collapsed(services, &result.connection_id)
                && on_screen.contains(&result.connection_id)
        });
        let keys = shown.filter_map(|result| result.key().cloned()).collect();
        self.leasing.set(services, self.holder, keys);
    }

    /// The leasing, for a test's frame.
    #[cfg(any(test, feature = "test-support"))]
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

    /// Every card, for what the page changes on them (the rows a user saw).
    pub(in crate::pull_request_list) fn cards_mut(&mut self) -> &mut [ConnectionResult] {
        &mut self.results
    }

    /// The overview's cards, as if built for its filters.
    #[cfg(test)]
    pub(crate) fn of_cards_for_test(results: Vec<ConnectionResult>) -> Self {
        Self { results, ..Self::default() }
    }

    /// One connection's rows as if they had loaded, for tests of what reads them.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn loaded_for_test(
        connection_id: &str,
        kind: ProviderKind,
        rows: Vec<PullRequestSummary>,
    ) -> Self {
        let results = vec![ConnectionResult::loaded_for_test(connection_id, kind, rows)];
        Self { results, ..Self::default() }
    }
}

/// A card shows no answer, a saved copy, or one older than a lease that appears loads: the owner
/// expanding it asks for a load.
pub(super) fn is_due(card: &ConnectionResult, services: &Services) -> bool {
    let on_lease = Schedule::today().on_lease;
    card.is_saved()
        || card.answered_wall().is_none_or(|at| services.wall_now().since(at) > on_lease)
}

/// The user saw the row of `pull_request` (the pointer rested on it, or it was opened): wherever
/// `results` list it, it is no longer marked as changed.
pub(super) fn seen(results: &mut [ConnectionResult], pull_request: &PullRequestKey) {
    let lists =
        results.iter_mut().filter(|result| result.connection_id == pull_request.connection_id);
    for result in lists {
        result.changes.seen(&pull_request.repository_key, pull_request.number);
    }
}

/// The ask of a list of `scope` and `state`, in `repository` where it names one.
pub(super) fn ask(
    scope: PullRequestScope,
    state: StateFilter,
    repository: Option<String>,
) -> ListAsk {
    ListAsk { scope, state, repository, repositories: Vec::new(), window: None }
}

/// The part of a page cache key that names the connection as it lists: its id and a digest of its
/// [`signature`]. An edited host, organization or token presence lists other rows, so the answers
/// remembered before the edit are not shown as fresh ones after it.
pub(crate) fn cache_stamp(connection: &Connection) -> String {
    let mut hasher = DefaultHasher::new();
    signature(connection).hash(&mut hasher);
    format!("{}|{:016x}", connection.id, hasher.finish())
}

/// Connections with a token list every scope. Anonymous ones only list "everything" in the
/// organizations they name (public groups and projects); "mine" needs to know who "me" is.
fn takes_part(connection: &Connection, scope: PullRequestScope) -> bool {
    knows_me(connection, scope)
        && (connection.token().is_some() || !connection.organizations.is_empty())
}

/// The connection can tell the user's part of `scope`: every connection for everything, only one
/// with a token for "mine". The Favorites card keeps an anonymous connection's starred
/// repositories out of a "mine" view by this, as the connection's own card is kept out.
pub(super) fn knows_me(connection: &Connection, scope: PullRequestScope) -> bool {
    scope == PullRequestScope::Visible || connection.token().is_some()
}

pub(super) fn signature(connection: &Connection) -> String {
    format!(
        "{}|{:?}|{}|{}|{}",
        connection.id,
        connection.kind,
        connection.base_url,
        connection.organizations.join(","),
        connection.token().is_some()
    )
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
