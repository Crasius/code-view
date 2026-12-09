//! What a card lists ([`Listing`]): the one place a list's key and its recipe are made, and the
//! overview's repository filter, which gives the filtered connection a list of its own
//! ([`Filtered`]).
//!
//! **One key, one recipe.** A repository's list under a role or the repository page's scope is
//! made by [`Listing::repository`] alone, and its ask follows from its key:
//!
//! - scope `Repository` (the repository page): the repository's own unit, asked as
//!   `ListAsk::repository`, with the person of the "Reviewed by" filter (`ListAsk::reviewed_by`,
//!   [`Listing::reviewed_by`]). That filter is one setting for every repository page, not part of
//!   the key: when it changes, the lists plan every repository page's list again
//!   (`Lists::follow_reviewed_by`, at the start of each page's keep), so a key's recipe follows it
//!   without a second key per person.
//! - a role, "All" among them (the Favorites lane and the overview's repository filter, both in
//!   every role): the repository among `ListAsk::repositories`, the starred repository's unit.
//!
//! So two holders of one key never set two recipes: the filter on a starred repository shares the
//! Favorites lane's key, entry and recipe in every role, and a pick rewrites no unit. The filter
//! never goes into the `repositories` of the overview's own ask: every provider reads a non-empty
//! `repositories` as the Favorites recipe and leaves the overview's units out. A plan the provider
//! does not call final yet (GitHub before it knows the login, `Listed::awaits`) sets a recipe
//! only where none is, and over one only the units it awaits, beside it; the final plan replaces
//! it once, in the frame after the awaited answer that makes it final ([`set_recipes`] for every
//! list a page keeps), and one key's final plan is one plan, so none comes after it until the
//! connection is saved again.
//!
//! **Two keys that name one unit give it one description**: the repository page's key and the
//! Favorites lane's key under "All" name one unit id, and every provider plans it alike, field by
//! field, as `Favorite` (`review_core::listing::Rank`), so neither recipe rewrites the other's
//! record. A unit counts as `Named` only through the lease that names its repository
//! (`Leasing::set`, `ListStore::facts`), and only while that lease holds: the repository page and
//! the filter's card while shown, never a kept lease.
//!
//! **The filter's list.** While the overview's repository filter names a repository of a
//! connection with a card, that card shows the filter's list instead of the connection's whole
//! list: a repository outside the rows the overview loaded shows its pull requests, cut, empty or
//! failed as any card says it. The connection's own card waits aside, synced, leased as shown and
//! kept as before, and comes back with its marks when the filter goes; the filter's list then
//! loses its lease in every state (also the other state's background one a state switch gave it),
//! and its rows stay in the store's table. The own list stays leased and F5 refreshes it too (the
//! lead's decision): clearing the filter shows current rows at once without a request, and its
//! requests stay inside the connection's hourly ceiling. A filter the owner sets (the picker, in
//! the frame of the pick; the page follows it before it draws the list) asks its list by the
//! owner: the next load, before what the schedule has due; a pick on a collapsed connection opens
//! its card (`actions`). A filter the page starts with, or keeps over a switch, loads as any card
//! that appears. The card's lease names the repository, so its units count as `Named` while it
//! holds.

use cv_runtime::lists::{ConnectionStamp, ListKey, Unplanned};
use cv_services::Services;
use cv_services::lists::Lists;
use review_core::listing::{ListAsk, ReviewedBy};
use review_core::{PullRequestScope, StateFilter};

use super::super::person;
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
    /// `state`: the one constructor of a repository's key and recipe (module doc). Under a role it
    /// is the Favorites lane's list and the overview's repository filter's alike.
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

    /// The listing names `reviewed_by` (the repository pages' "Reviewed by" person) when it is a
    /// repository page's; any other listing stays as it is (module doc).
    pub(crate) fn reviewed_by(mut self, reviewed_by: Option<ReviewedBy>) -> Self {
        if self.scope == PullRequestScope::Repository {
            self.ask.reviewed_by = reviewed_by;
        }
        self
    }

    /// The listing `key` names, a repository page's with `reviewed_by`.
    pub(crate) fn of_key(key: &ListKey, reviewed_by: Option<ReviewedBy>) -> Self {
        let listing = match &key.repository {
            Some(repository) => Self::repository(key.scope, key.state, repository),
            None => Self::connection(key.scope, key.state),
        };
        listing.reviewed_by(reviewed_by)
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
    ListAsk { scope, state, repository, repositories: Vec::new(), reviewed_by: None }
}

/// The lists of `keys` the page plans now (`ListStore::needs_plan`), asked of the store once, under
/// one lock: once per frame for every list a page keeps. A kept slot in a state no card of it
/// showed yet has no recipe and loads nothing without it; a list that was evicted gets it again; a
/// restored one takes the provider's plan in the frame after the restore. A list whose last plan
/// waited (GitHub before the login) is planned again once a unit that plan awaits answered or
/// failed, or once its connection was saved, so it takes the final plan in the frame after the
/// answer that makes it final, also while its card stays. A list planned finally, one that waits
/// with nothing new, and one of a connection stamp the store no longer holds (a hidden page after
/// the connection changed) are left alone: a frame that has none to plan copies no key and asks no
/// provider. The change count read under the same lock goes with the keys: their plans are stored
/// under it, so a unit a waiting plan awaits that lands while the providers plan (on the engine's
/// tasks) plans the list again in the next frame.
pub(crate) fn unplanned<'a>(
    lists: &Lists,
    keys: impl IntoIterator<Item = &'a ListKey>,
) -> Unplanned {
    lists.unplanned(keys)
}

/// Plans each list [`unplanned`] names: the providers are asked here, outside the store's lock,
/// and their plans land in one store call with one prune, under the change count read before
/// (`ListStore::set_recipes`). A plan that is not final sets nothing over a recipe but the units
/// it awaits.
pub(crate) fn set_recipes(services: &mut Services, unplanned: Unplanned) {
    let Unplanned { keys, asked } = unplanned;
    if keys.is_empty() {
        return;
    }
    let mut plans = Vec::with_capacity(keys.len());
    let reviewed_by = person::reviewed_by(&services.settings.list_filters);
    for key in keys {
        let ask = Listing::of_key(&key, reviewed_by.clone()).ask;
        if let Some(provider) = services.provider(&key.connection.id) {
            plans.push((key, provider.list_units(&ask)));
        }
    }
    services.lists.set_recipes(plans, asked);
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

/// Who the cards follow: the shown page the owner's hand, or the app (a read-ahead, a test's poll).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Asked {
    /// The shown page: a filter the owner changed after the cards were built is asked by the owner
    /// (`Leasing::refresh`: at once once leased), and a repository page the owner opened or
    /// switched asks its lists by the owner (`Leasing::rebuilt`).
    ByOwner,
    /// The app, or cards built with the filter: their lists load as any card that appears.
    AsItAppears,
}

impl Filtered {
    /// Follows the filter `wanted` (the settings' repository filter of an overview; `None` on a
    /// repository page): the card of its connection shows its list, or its own again when it went.
    /// A filter that went leaves the holder's leasing (`Leasing::forget_repository`).
    pub(super) fn follow(
        &mut self,
        services: &mut Services,
        (results, leasing): (&mut [ConnectionResult], &mut Leasing),
        (role, state): Filters,
        wanted: Option<&(String, String)>,
        asked: Asked,
    ) {
        if self.filter.as_ref() == wanted {
            return;
        }
        if let Some(left) = std::mem::replace(&mut self.filter, wanted.cloned()) {
            leasing.forget_repository(&left);
        }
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
            Listing::repository(role, state, repository),
        );
        if asked == Asked::ByOwner {
            leasing.refresh(services, filtered.key().cloned());
        }
        self.own = Some(std::mem::replace(card, filtered));
    }

    /// The cards `results` were built anew (another role, state or connection), the filtered
    /// connection's own card among them: follows `wanted` on them as a card that appears. A filter
    /// that is gone since leaves the holder's leasing; one that stays keeps its lists.
    pub(super) fn rebuilt(
        &mut self,
        services: &mut Services,
        (results, leasing): (&mut [ConnectionResult], &mut Leasing),
        filters: Filters,
        wanted: Option<&(String, String)>,
    ) {
        self.own = None;
        if let Some(left) = self.filter.take().filter(|left| Some(left) != wanted) {
            leasing.forget_repository(&left);
        }
        self.follow(services, (results, leasing), filters, wanted, Asked::AsItAppears);
    }

    /// The filtered connection's own card, while the filter's card takes its place.
    pub(super) fn own(&self) -> Option<&ConnectionResult> {
        self.own.as_ref()
    }

    pub(super) fn own_mut(&mut self) -> Option<&mut ConnectionResult> {
        self.own.as_mut()
    }
}
