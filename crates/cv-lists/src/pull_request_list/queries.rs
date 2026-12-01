//! The listings of a pull request list: one request per connection, whose results arrive
//! independently so fast hosts show first. Each keeps its last answer on screen while a newer one
//! loads (stale-while-revalidate). The user's own writes ([`cv_services::writes`]) apply to its
//! rows as they succeed and to every answer that arrives while the host has not caught up; a row a
//! write moved out of the list leaves it eased ([`Leaving`]). An answer also updates the rows other
//! lists of the connection show ([`super::spread`]). When a listing goes out is [`demand`]'s
//! business, how its answer lands [`landing`]'s.
//!
//! Answers rest in the page cache under a key per connection, repository, role and state
//! ([`query_cache_key`]); its connection part ([`cache_stamp`]) digests the connection's
//! [`signature`], so an edited host, organization or token presence lists under a key of its own.

use std::collections::BTreeSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::Duration;

use cv_runtime::cache::page_cache;
use cv_runtime::load::Live;
use cv_runtime::refresh::ANONYMOUS_PIPELINE_INTERVAL;
use cv_runtime::route::PullRequestKey;
use cv_services::Services;
use review_core::{
    Connection, ProviderKind, PullRequestQuery, PullRequestScope, PullRequestSummary, StateFilter,
};

pub(crate) use self::card_freshness::{CardFreshness, Moment};
use self::demand::Demand;
pub(super) use self::demand::{By, expand, follow, load_owed, want, want_if_due};
use self::landing::Answered;
pub(super) use self::landing::poll_results;
use super::ListSource;
use super::changes::RowChanges;

mod card;
pub(crate) mod card_freshness;
mod demand;
mod landing;

/// The page size of every listing, per repository where a request names several.
pub(super) const PAGE_SIZE: usize = 100;

/// A card on screen asks its listing again this often with a token. Our number: the page shown
/// stays current without the user's F5 (a return to the window refreshes it at once anyway), at one
/// listing per card on screen, plus the checks of its rows on screen where the listing cannot show
/// a vote (`super::statuses`).
pub const LIST_INTERVAL: Duration = Duration::from_secs(120);
/// The same without a token. Our number, the pipelines' anonymous one: GitHub allows 60 anonymous
/// requests an hour, which the pull request page's probe shares.
pub(crate) const ANONYMOUS_LIST_INTERVAL: Duration = ANONYMOUS_PIPELINE_INTERVAL;

/// One connection's listing, its answer and the rows on their way out (see the module doc).
pub(crate) struct ConnectionResult {
    pub connection_id: String,
    pub connection_name: String,
    pub kind: ProviderKind,
    /// The connection has a token ([`Self::has_token`]).
    has_token: bool,
    /// The connection's web root, for the platform mark's host.
    pub base_url: String,
    load: Live<Vec<PullRequestSummary>>,
    /// When the provider last answered ([`Self::listed_at`]).
    answered_at: f64,
    /// The wall-clock time of the rows' answer ([`Self::answered_wall`], [`Self::is_saved`]).
    answered: Option<Answered>,
    pub(super) cache_key: String,
    request: ListRequest,
    /// When the running (or last) request was asked for ([`Services::now`]).
    asked_at: f64,
    /// The last write of the user's the rows show ([`cv_services::writes::Writes::last`]).
    writes_seen: u64,
    /// The page cache's revision of the key the rows show (`PageCache::revision`).
    revision_seen: u64,
    leaving: Vec<Leaving>,
    changes: RowChanges,
    /// A wanted load: it goes out once the card is on screen and open ([`demand`]).
    demand: Demand,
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

/// What a result asks its provider for.
#[derive(Clone)]
pub(super) enum ListRequest {
    Query(PullRequestQuery),
    /// The pull requests of several repositories at once that `role` keeps
    /// ([`review_core::Provider::list_repositories_pull_requests`]).
    Repositories {
        keys: Vec<String>,
        role: PullRequestScope,
        state: StateFilter,
    },
}

/// What the results were built for; a change rebuilds them.
#[derive(Clone, PartialEq, Eq)]
struct QueryKey {
    scope: PullRequestScope,
    state: StateFilter,
    /// Id, platform, host, organizations and whether a token is set, per connection.
    connections: Vec<String>,
}

#[derive(Default)]
pub(crate) struct ConnectionQueries {
    key: Option<QueryKey>,
    results: Vec<ConnectionResult>,
    /// The overview groups can collapse (and then load nothing); a repository list cannot.
    collapsible: bool,
}

impl ConnectionQueries {
    /// Builds the results when the filter or the connections changed. Remembered answers show at
    /// once; only missing and stale ones want a load.
    pub(crate) fn ensure(
        &mut self,
        services: &mut Services,
        source: &ListSource,
        scope: PullRequestScope,
        state: StateFilter,
    ) {
        let key = QueryKey {
            scope,
            state,
            connections: services.connections.all().iter().map(signature).collect(),
        };
        if self.key.as_ref() == Some(&key) {
            return;
        }
        self.key = Some(key);
        self.results.clear();
        self.collapsible = source.is_overview();

        let (connections, repository_key): (Vec<Connection>, Option<String>) = match source {
            ListSource::Overview => {
                let listed = services
                    .connections
                    .all()
                    .iter()
                    .filter(|connection| takes_part(connection, scope))
                    .cloned()
                    .collect();
                (listed, None)
            }
            ListSource::Repository { connection_id, repository_key } => (
                services.connection(connection_id).cloned().into_iter().collect(),
                Some(repository_key.clone()),
            ),
        };
        for connection in connections {
            let query = PullRequestQuery {
                scope,
                state,
                repository_key: repository_key.clone(),
                top: PAGE_SIZE,
            };
            let cache_key = query_cache_key(&connection, repository_key.as_deref(), scope, state);
            // A missing or stale answer is wanted: it goes out once the card is on screen and open.
            let mut result =
                ConnectionResult::new(services, &connection, cache_key, ListRequest::Query(query));
            demand::want_if_due(&mut result, services, By::Schedule);
            self.results.push(result);
        }
    }

    /// A group was expanded (a user action): load it unless a fresh answer is on screen or on its
    /// way.
    pub(crate) fn expand(&mut self, services: &mut Services, connection_id: &str) {
        let result = self.results.iter_mut().find(|result| result.connection_id == connection_id);
        if let Some(result) = result {
            demand::expand(result, services);
        }
    }

    /// Moves arrived answers on screen and into the page cache.
    pub(crate) fn poll(&mut self, services: &mut Services) {
        poll_results(&mut self.results, services);
    }

    /// Refreshes in the background, keeping the rows on screen: the user wants a load of every
    /// card (`force`: Refresh, Retry, also of a card whose load runs: it goes out after it), a
    /// revisit one of those whose answer is missing or older than the cache's freshness window.
    /// Only the open cards on screen send it ([`Self::load_owed`]).
    pub(crate) fn revalidate(&mut self, services: &Services, force: bool) {
        for result in &mut self.results {
            if force {
                demand::want(result, services, By::User);
            } else {
                demand::want_if_due(result, services, By::Schedule);
            }
        }
    }

    /// Sends the wanted loads of the open cards in `on_screen` (connection ids); the others keep
    /// theirs until they scroll in or are expanded. `by_user`: also while the window is inactive.
    pub(crate) fn load_owed(
        &mut self,
        services: &mut Services,
        on_screen: &BTreeSet<String>,
        by_user: bool,
    ) {
        let shown = self.shown(services, on_screen);
        for (result, is_shown) in self.results.iter_mut().zip(shown) {
            if is_shown {
                demand::load_owed(result, services, by_user);
            }
        }
    }

    /// Each frame: an open card in `on_screen` that was not in `before` wants a load when its
    /// answer is stale, and every open card on screen follows the scheduler's beat. True on a beat.
    pub(crate) fn follow(
        &mut self,
        services: &Services,
        on_screen: &BTreeSet<String>,
        before: Option<&BTreeSet<String>>,
    ) -> bool {
        let shown = self.shown(services, on_screen);
        let mut has_beat = false;
        for (result, is_shown) in self.results.iter_mut().zip(shown) {
            if is_shown {
                let came = before.is_none_or(|before| !before.contains(&result.connection_id));
                has_beat |= demand::follow(result, services, came);
            }
        }
        has_beat
    }

    /// Per result: its card is open and in `on_screen`.
    fn shown(&self, services: &Services, on_screen: &BTreeSet<String>) -> Vec<bool> {
        let results = self.results.iter();
        results
            .map(|result| {
                !self.is_collapsed(services, &result.connection_id)
                    && on_screen.contains(&result.connection_id)
            })
            .collect()
    }

    /// True for a collapsed overview group.
    fn is_collapsed(&self, services: &Services, connection_id: &str) -> bool {
        self.collapsible && services.settings.collapsed_connections.contains(connection_id)
    }

    pub(crate) fn is_collapsible(&self) -> bool {
        self.collapsible
    }

    /// The user's Refresh or Retry of one card: it loads at once when open and on screen, also
    /// while another load of it runs (then after that one).
    pub(crate) fn refresh(&mut self, services: &Services, connection_id: &str) {
        let result = self.results.iter_mut().find(|result| result.connection_id == connection_id);
        if let Some(result) = result {
            demand::want(result, services, By::User);
        }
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
        Self { key: None, results, collapsible: false }
    }

    /// One connection's rows as if they had loaded, for tests of what reads them.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn loaded_for_test(
        connection_id: &str,
        kind: ProviderKind,
        rows: Vec<PullRequestSummary>,
    ) -> Self {
        Self {
            key: None,
            results: vec![ConnectionResult::loaded_for_test(connection_id, kind, rows)],
            collapsible: false,
        }
    }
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

/// The page cache key of a listing; a repository's list and the Favorites lane share theirs.
pub(super) fn query_cache_key(
    connection: &Connection,
    repository_key: Option<&str>,
    scope: PullRequestScope,
    state: StateFilter,
) -> String {
    page_cache::list_part(&cache_stamp(connection), repository_key.unwrap_or("*"), scope, state)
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
