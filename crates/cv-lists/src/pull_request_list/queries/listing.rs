//! What a card lists ([`Listing`]): the one place a list's key and its recipe are made, and the
//! overview's repository filter, which gives the filtered connection a list of its own
//! ([`Filtered`]).
//!
//! **One key, one recipe.** A repository's list under a role or the repository page's scope is
//! made by [`Listing::repository`] alone, and its ask follows from its key:
//!
//! - scope `Repository` (the repository page; the filter under "All"): the repository's own unit,
//!   asked as `ListAsk::repository`; every provider ranks it `Named`.
//! - a role (the Favorites lane in every role; the filter under a role): the repository among
//!   `ListAsk::repositories`, the starred repository's unit; every provider ranks it `Favorite`.
//!
//! So two holders of one key never set two recipes: the filter under a role shares the Favorites
//! lane's key of a starred repository, the filter under "All" the repository page's key in the
//! same state. The filter never goes into the `repositories` of the overview's own ask: every
//! provider reads a non-empty `repositories` as the Favorites recipe and leaves the overview's
//! units out.
//!
//! **The filter's list.** While the overview's repository filter names a repository of a
//! connection with a card, that card shows the filter's list instead of the connection's whole
//! list: a repository outside the rows the overview loaded shows its pull requests, cut, empty or
//! failed as any card says it. The connection's own card waits aside, synced, leased and kept as
//! before, and comes back with its marks when the filter goes; the filter's list then loses its
//! lease, and its rows stay in the store's table. A filter set by hand (the picker, between two
//! frames after the cards were built) asks its list by the owner: the next load, before what the
//! schedule has due. A filter the page starts with loads as any card that appears. The card's
//! lease names the repository, so its units count as `Named` while it holds (`Leasing::set`).

use cv_runtime::lists::{ConnectionStamp, ListKey};
use cv_services::Services;
use review_core::listing::ListAsk;
use review_core::{PullRequestScope, StateFilter};

use super::ConnectionResult;
use super::leases::Leasing;

/// What a card lists: its key's scope, state and repository, and the ask whose recipe that key
/// holds (module doc).
pub(crate) struct Listing {
    scope: PullRequestScope,
    state: StateFilter,
    repository: Option<String>,
    pub(super) ask: ListAsk,
}

impl Listing {
    /// A connection's whole list of `scope` and `state`: an overview card's.
    pub(crate) fn connection(scope: PullRequestScope, state: StateFilter) -> Self {
        Self { scope, state, repository: None, ask: ask(scope, state, None) }
    }

    /// The list of `repository` under `scope` (a role, or the repository page's `Repository`) in
    /// `state`: the one constructor of a repository's key and recipe (module doc).
    pub(crate) fn repository(
        scope: PullRequestScope,
        state: StateFilter,
        repository: &str,
    ) -> Self {
        let ask = match scope {
            PullRequestScope::Repository => ask(scope, state, Some(repository.to_owned())),
            role => ListAsk { repositories: vec![repository.to_owned()], ..ask(role, state, None) },
        };
        Self { scope, state, repository: Some(repository.to_owned()), ask }
    }

    /// The list of the overview's repository filter on `repository` under the overview's `role`
    /// and `state`: the repository page's list under "All", the Favorites lane's under a role.
    pub(crate) fn filtered(role: PullRequestScope, state: StateFilter, repository: &str) -> Self {
        let scope = match role {
            PullRequestScope::Visible => PullRequestScope::Repository,
            role => role,
        };
        Self::repository(scope, state, repository)
    }

    /// The listing `key` names.
    pub(crate) fn of_key(key: &ListKey) -> Self {
        match &key.repository {
            Some(repository) => Self::repository(key.scope, key.state, repository),
            None => Self::connection(key.scope, key.state),
        }
    }

    /// Its key on the connection of `stamp`.
    pub(in crate::pull_request_list) fn key(&self, connection: ConnectionStamp) -> ListKey {
        let (scope, state, repository) = (self.scope, self.state, self.repository.clone());
        ListKey { connection, scope, state, repository }
    }
}

/// The ask of a list of `scope` and `state`, in `repository` where it names one.
pub(in crate::pull_request_list) fn ask(
    scope: PullRequestScope,
    state: StateFilter,
    repository: Option<String>,
) -> ListAsk {
    ListAsk { scope, state, repository, repositories: Vec::new(), window: None }
}

/// Sets the recipe of each list of `keys` that has none: a kept slot in a state no card of it
/// showed yet has none, and loads nothing without it. The store answers, so a list whose
/// connection changed or that was evicted gets it again, and one a card set is left alone
/// (setting a recipe moves the store).
pub(crate) fn set_recipes<'a>(services: &mut Services, keys: impl Iterator<Item = &'a ListKey>) {
    for key in keys {
        if services.lists.has_recipe(key) {
            continue;
        }
        let ask = Listing::of_key(key).ask;
        if let Some(provider) = services.provider(&key.connection.id) {
            services.lists.set_recipe(key, provider.list_units(&ask), None);
        }
    }
}

/// The overview's repository filter as the cards follow it (module doc): the filter in force and
/// the connection's own card while the filter's card takes its place.
#[derive(Default)]
pub(super) struct Filtered {
    /// (connection id, repository key).
    filter: Option<(String, String)>,
    /// The filtered connection's own card.
    own: Option<ConnectionResult>,
}

/// The overview's role and state filters the cards were built for.
pub(super) type Filters = (PullRequestScope, StateFilter);

impl Filtered {
    /// Follows the filter `wanted` (the settings' repository filter of an overview; `None` on a
    /// repository page): the card of its connection shows its list, or its own again when it went.
    /// `is_by_hand`: the owner changed it after the cards were built, so its list is asked by the
    /// owner (`Leasing::refresh`: at once once leased).
    pub(super) fn follow(
        &mut self,
        services: &mut Services,
        (results, leasing): (&mut [ConnectionResult], &mut Leasing),
        (role, state): Filters,
        wanted: Option<&(String, String)>,
        is_by_hand: bool,
    ) {
        if self.filter.as_ref() == wanted {
            return;
        }
        self.filter = wanted.cloned();
        if let Some(own) = self.own.take()
            && let Some(card) =
                results.iter_mut().find(|card| card.connection_id == own.connection_id)
        {
            *card = own;
        }
        let Some((connection_id, repository)) = wanted else {
            return;
        };
        let (Some(card), Some(connection)) = (
            results.iter_mut().find(|card| &card.connection_id == connection_id),
            services.connection(connection_id).cloned(),
        ) else {
            return;
        };
        let filtered = ConnectionResult::new(
            services,
            &connection,
            Listing::filtered(role, state, repository),
        );
        if is_by_hand {
            leasing.refresh(services, filtered.key().cloned());
        }
        self.own = Some(std::mem::replace(card, filtered));
    }

    /// The filtered connection's own card, while the filter's card takes its place.
    pub(super) fn own(&self) -> Option<&ConnectionResult> {
        self.own.as_ref()
    }

    pub(super) fn own_mut(&mut self) -> Option<&mut ConnectionResult> {
        self.own.as_mut()
    }
}
