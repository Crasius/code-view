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
use review_core::http::Api;
use review_core::{
    Connection, ProviderKind, PullRequestQuery, PullRequestScope, PullRequestSummary, StateFilter,
    WallTime,
};

use self::demand::Demand;
pub(super) use self::demand::{By, expand, follow, load_owed, want, want_if_due};
use self::landing::Answered;
pub(super) use self::landing::poll_results;
use super::ListSource;
use super::changes::RowChanges;
use super::pauses::Pauses;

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
    /// The connection has a token: how often the card refreshes on its own, and how its rows'
    /// lines are counted.
    pub(super) has_token: bool,
    /// The connection's web root, for the platform mark's host.
    pub base_url: String,
    pub load: Live<Vec<PullRequestSummary>>,
    /// When the provider last answered ([`Services::now`]); 0 while the rows come from the page
    /// cache. Rows ask for their checks again once it moves (see [`super::statuses`]).
    pub answered_at: f64,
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
    /// Rows a write of the user's just moved out of the list, while they leave it.
    pub leaving: Vec<Leaving>,
    /// The rows the host changed since the user last saw them.
    pub changes: RowChanges,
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
    pub results: Vec<ConnectionResult>,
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

    /// A card's newer listing is under way ([`ConnectionResult::is_refreshing`]).
    pub(crate) fn is_refreshing(&self, pauses: &Pauses) -> bool {
        self.results.iter().any(|result| result.is_refreshing(pauses))
    }

    /// The first failed refresh whose older rows stayed on screen.
    pub(crate) fn refresh_error(&self) -> Option<&str> {
        self.results.iter().find_map(|result| result.load.refresh_error())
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

impl ConnectionResult {
    /// A newer listing is under way: not while a rate-limit pause holds it back ([`Self::is_held`]).
    /// Then it waits, which the rows' edges and the banner say, and a spinner would turn for the
    /// whole pause.
    pub(crate) fn is_refreshing(&self, pauses: &Pauses) -> bool {
        self.load.is_refreshing() && !self.is_held(pauses)
    }

    /// The wall-clock time of the last answer for the card's list: its own, or one seeded from the
    /// page cache or caught up from another page on the same list. `None` before any.
    pub(crate) fn answered_wall(&self) -> Option<WallTime> {
        self.answered.map(|answered| answered.at)
    }

    /// The card's rows are a saved copy of an earlier run that nothing answered in this one.
    pub(crate) fn is_saved(&self) -> bool {
        self.answered.is_some_and(|answered| answered.is_saved)
    }

    /// The pause of the API the listing goes through ([`Self::listing_api`]) holds it back.
    pub(crate) fn is_held(&self, pauses: &Pauses) -> bool {
        pauses.holds(&self.connection_id, self.listing_api())
    }

    /// The API the listing goes through: GitHub lists across repositories, and a repository's
    /// part for a role, through the GraphQL search (with a token; without one it lists only
    /// repositories, through REST); a GitHub repository's own list, GitLab and Azure DevOps through
    /// REST. The provider decides this, so the mapping repeats it here until `prl-contract` gives
    /// every listing unit its API (`ListUnit.api`) and this function goes.
    fn listing_api(&self) -> Api {
        let is_search = match &self.request {
            ListRequest::Query(query) => query.scope != PullRequestScope::Repository,
            ListRequest::Repositories { .. } => true,
        };
        if self.kind == ProviderKind::GitHub && is_search { Api::GraphQl } else { Api::Rest }
    }

    /// One connection's rows as if they had loaded.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn loaded_for_test(
        connection_id: &str,
        kind: ProviderKind,
        rows: Vec<PullRequestSummary>,
    ) -> Self {
        let query = PullRequestQuery {
            scope: PullRequestScope::Visible,
            state: StateFilter::Open,
            repository_key: None,
            top: PAGE_SIZE,
        };
        Self {
            connection_id: connection_id.to_owned(),
            connection_name: connection_id.to_owned(),
            kind,
            has_token: true,
            base_url: String::new(),
            load: Live::seeded(Some(rows)),
            answered_at: 0.0,
            cache_key: String::new(),
            request: ListRequest::Query(query),
            asked_at: 0.0,
            writes_seen: 0,
            revision_seen: 0,
            answered: None,
            leaving: Vec::new(),
            changes: RowChanges::default(),
            demand: Demand::default(),
        }
    }

    /// A result for `connection` showing the page cache's answer for `cache_key` until its own arrives.
    pub(super) fn new(
        services: &mut Services,
        connection: &Connection,
        cache_key: String,
        request: ListRequest,
    ) -> Self {
        let cached: Option<Vec<PullRequestSummary>> = services.cache.get(&cache_key);
        Self {
            connection_id: connection.id.clone(),
            connection_name: connection.name.clone(),
            kind: connection.kind,
            has_token: connection.token().is_some(),
            base_url: connection.base_url().to_owned(),
            changes: RowChanges::new(cached.as_deref()),
            load: Live::seeded(cached),
            answered_at: 0.0,
            request,
            asked_at: 0.0,
            // Seeded rows catch up with the writes on the first poll.
            writes_seen: 0,
            revision_seen: services.cache.revision(&cache_key),
            answered: Answered::of(&services.cache, &cache_key),
            cache_key,
            leaving: Vec::new(),
            demand: Demand::default(),
        }
    }

    /// The repositories the request names, for messages about it; `None` for a connection's listing.
    pub(crate) fn repositories_label(&self) -> Option<String> {
        match &self.request {
            ListRequest::Query(query) => query.repository_key.clone(),
            ListRequest::Repositories { keys, .. } => Some(keys.join(", ")),
        }
    }

    /// The state filter the rows are listed by.
    fn state(&self) -> StateFilter {
        match &self.request {
            ListRequest::Query(query) => query.state,
            ListRequest::Repositories { state, .. } => *state,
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
mod tests;
