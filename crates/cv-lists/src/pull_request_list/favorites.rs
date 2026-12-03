//! The overview's Favorites lane: the pull requests of every starred repository, across all
//! connections and platforms, in one card.
//!
//! The overview's filters apply as to every other card: the state and the role are part of the
//! lists (a role asks each starred repository for the user's part of it), the repository filter
//! picks among the rows.
//!
//! Lists: one per starred repository on every host, each a card of its own to the rest of the page,
//! so one failing repository fails alone and keeps its rows, each shows as it answers, and a new
//! star builds one card: the others keep theirs. Its key names the repository; its ask names it
//! among `repositories` (`queries::Listing::repository`, the one place a repository's key and
//! recipe are made: the overview's repository filter shows the same list in every role), so every
//! provider plans one starred-repository unit for it, and the lists
//! service answers units that share a request together (GitHub's search with a token, whose rows
//! bring their line counts along). The lane leases nothing as shown while it is collapsed or
//! scrolled off screen; while another page shows, the overview keeps the cards it leased last
//! current (see the page's leases in [`super`]).

use std::collections::HashSet;

use cv_runtime::lists::{ConnectionStamp, ListKey};
use cv_services::Services;
use review_core::{PullRequestScope, PullRequestSummary, StateFilter};

use super::queries::leases::{self, Leasing, Names};
use super::queries::{self, ConnectionResult, Listing, view};

/// What the cards were built for; a change rebuilds the cards whose key changed.
#[derive(Clone, PartialEq, Eq)]
struct FavoritesKey {
    /// The overview's role: everything, or the user's part.
    role: PullRequestScope,
    state: StateFilter,
    /// (connection id, repository key) of every favorite.
    favorites: Vec<(String, String)>,
    /// Signature and stamp of every connection that has favorites (a new token changes how it
    /// lists).
    connections: Vec<(String, Option<ConnectionStamp>)>,
    /// The lists' count of dropped connections (`Lists::epoch`, as the page's other cards keep it).
    epoch: u64,
}

/// The lane's lease holder.
const HOLDER: &str = "favorites";

#[derive(Default)]
pub(crate) struct FavoriteQueries {
    key: Option<FavoritesKey>,
    results: Vec<ConnectionResult>,
    leasing: Leasing,
}

/// Starred repositories of one connection that a role hides: the connection has no token, so it
/// cannot tell the user's part. The card says so, with the way to a token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HiddenFavorites {
    pub connection_id: String,
    pub connection_name: String,
    pub repositories: usize,
}

/// The starred repositories of existing connections under `role`: (connection id, repository key)
/// of those the card lists, and per connection those it hides (see [`HiddenFavorites`]).
pub(crate) fn split(
    services: &Services,
    role: PullRequestScope,
) -> (Vec<(String, String)>, Vec<HiddenFavorites>) {
    let mut listed = Vec::new();
    let mut hidden: Vec<HiddenFavorites> = Vec::new();
    for favorite in services.settings.favorites.repositories() {
        let Some(connection) = services.connection(&favorite.connection_id) else {
            continue;
        };
        if queries::knows_me(connection, role) {
            listed.push((favorite.connection_id.clone(), favorite.repository_key.clone()));
        } else if let Some(known) =
            hidden.iter_mut().find(|known| known.connection_id == connection.id)
        {
            known.repositories += 1;
        } else {
            hidden.push(HiddenFavorites {
                connection_id: connection.id.clone(),
                connection_name: connection.name.clone(),
                repositories: 1,
            });
        }
    }
    (listed, hidden)
}

impl FavoriteQueries {
    /// Builds a card per starred repository when the favorites, the role or state filter or their
    /// connections changed; a card whose list stays is kept. A connection that cannot tell the
    /// user's part (no token) lists nothing for a role, as its own card is left out then; the lane
    /// names what it hides ([`split`]).
    pub(crate) fn ensure(
        &mut self,
        services: &mut Services,
        role: PullRequestScope,
        state: StateFilter,
    ) {
        let (favorites, _) = split(services, role);
        // Favorites are sorted by connection, so equal ids are neighbours.
        let mut connection_ids: Vec<&String> = favorites.iter().map(|(id, _)| id).collect();
        connection_ids.dedup();
        let connections = connection_ids
            .iter()
            .filter_map(|id| services.connection(id))
            .map(|connection| {
                (queries::signature(connection), services.lists.stamp(&connection.id))
            })
            .collect();
        let epoch = services.lists.epoch();
        let key = FavoritesKey { role, state, favorites, connections, epoch };
        if self.key.as_ref() == Some(&key) {
            return;
        }
        if self.key.as_ref().is_some_and(|old| old.state != key.state) {
            self.leasing.switch_state();
        }
        let mut before = std::mem::take(&mut self.results);
        for (connection_id, repository) in &key.favorites {
            let Some(connection) = services.connection(connection_id).cloned() else {
                continue;
            };
            let listing = Listing::repository(role, state, repository);
            let list = services.lists.stamp(connection_id).map(|stamp| listing.key(stamp));
            // A card is kept while its list is: a list the connections dropped needs its recipe.
            let kept = list
                .as_ref()
                .filter(|list| services.lists.view(list).is_some())
                .and_then(|list| before.iter().position(|card| card.key() == Some(list)));
            if let Some(index) = kept {
                self.results.push(before.swap_remove(index));
                continue;
            }
            self.results.push(ConnectionResult::new(services, &connection, listing).starred());
        }
        let keys: HashSet<&ListKey> = self.results.iter().filter_map(|card| card.key()).collect();
        self.leasing.keep_owed(&keys);
        self.key = Some(key);
    }

    /// After the frame's cards were painted: leases every card for this frame while the lane is
    /// open and `is_on_screen`.
    pub(crate) fn lease(&mut self, services: &mut Services, is_on_screen: bool) {
        let is_shown = is_on_screen && !services.settings.favorites.is_collapsed;
        let keys = self.results.iter().filter(|_| is_shown).filter_map(|card| card.key().cloned());
        self.leasing.set(services, HOLDER, keys.collect(), Names::Nothing);
    }

    /// The lane was expanded (a user action): the owner asks for every card without a fresh answer,
    /// except one whose load flies; that load answers the owner, and when it ends without an answer
    /// of this run the owner's ask goes out then (`Leasing::ask_unless_flying`). The cards as the
    /// frame's sync copied them say which are due; the store, read after the flight, says whether
    /// a load landed since (`leases::is_fresh`).
    pub(crate) fn expand(&mut self, services: &Services) {
        let due = self.results.iter().filter(|card| queries::is_due(card, services));
        let keys = due.filter_map(|card| card.key().cloned()).collect::<Vec<_>>();
        let now = services.wall_now();
        self.leasing
            .ask_unless_flying(services, keys, |lists, key| leases::is_fresh(lists, key, now));
    }

    /// The owner's Refresh or Retry of the lane: every card, the leased ones now, the failed ones
    /// also while the lane is collapsed or off screen (`queries::leases`).
    pub(crate) fn revalidate(&mut self, services: &Services) {
        self.leasing.retry(queries::failed_keys(&self.results));
        let keys = self.results.iter().filter_map(|card| card.key().cloned());
        self.leasing.refresh(services, keys.collect::<Vec<_>>());
    }

    /// Brings every card up to date with its view, as `reader` reads it.
    pub(crate) fn sync(&mut self, services: &Services, reader: view::Reader) {
        for card in &mut self.results {
            let is_leased = card.key().is_some_and(|key| self.leasing.is_leased(key));
            view::sync(card, services, is_leased, reader);
        }
    }

    /// The cards' leases and what they keep (`queries::leases`).
    pub(crate) fn leasing(&self) -> &Leasing {
        &self.leasing
    }

    /// Every starred repository's listing, a card of its own to the rest of the list.
    pub(crate) fn cards(&self) -> &[ConnectionResult] {
        &self.results
    }

    pub(in crate::pull_request_list) fn cards_mut(&mut self) -> &mut [ConnectionResult] {
        &mut self.results
    }

    /// Every loaded row with its result, most recently updated first; a pull request that two
    /// results list shows once.
    pub(crate) fn rows(&self) -> Vec<(&ConnectionResult, &PullRequestSummary)> {
        let mut rows: Vec<(&ConnectionResult, &PullRequestSummary)> = Vec::new();
        for result in &self.results {
            for pull_request in result.rows().into_iter().flatten() {
                let is_known = rows.iter().any(|(known, row)| {
                    known.connection_id == result.connection_id
                        && row.repository_key == pull_request.repository_key
                        && row.number == pull_request.number
                });
                if !is_known {
                    rows.push((result, pull_request));
                }
            }
        }
        rows.sort_by_key(|(_, pull_request)| std::cmp::Reverse(pull_request.last_activity()));
        rows
    }

    /// Results as if they had loaded, for tests of what reads them.
    #[cfg(test)]
    pub(crate) fn loaded_for_test(results: Vec<ConnectionResult>) -> Self {
        Self { results, ..Self::default() }
    }
}

#[cfg(test)]
mod tests {
    use review_core::{ProviderKind, PullRequestSummary};
    use time::macros::datetime;

    use super::FavoriteQueries;
    use crate::pull_request_list::queries::ConnectionResult;

    fn row(repository: &str, number: u64, updated: time::OffsetDateTime) -> PullRequestSummary {
        PullRequestSummary {
            repository_key: repository.into(),
            repository_name: repository.rsplit('/').next().unwrap_or(repository).into(),
            updated_at: Some(updated),
            ..crate::pull_request_list::list_rows::tests::row(number)
        }
    }

    #[test]
    fn rows_of_every_platform_mix_newest_updated_first_without_duplicates() {
        let github = ConnectionResult::loaded_for_test(
            "gh",
            ProviderKind::GitHub,
            vec![
                row("acme/app", 3, datetime!(2026-10-18 10:00 UTC)),
                row("acme/app", 1, datetime!(2026-10-10 10:00 UTC)),
            ],
        );
        let gitlab = ConnectionResult::loaded_for_test(
            "gl",
            ProviderKind::GitLab,
            vec![row("group/api", 7, datetime!(2026-10-15 10:00 UTC))],
        );
        let again = ConnectionResult::loaded_for_test(
            "gh",
            ProviderKind::GitHub,
            vec![row("acme/app", 3, datetime!(2026-10-18 10:00 UTC))],
        );
        let queries = FavoriteQueries::loaded_for_test(vec![github, gitlab, again]);
        let order: Vec<(&str, u64)> = queries
            .rows()
            .iter()
            .map(|(result, row)| (result.connection_id.as_str(), row.number))
            .collect();
        assert_eq!(order, [("gh", 3), ("gl", 7), ("gh", 1)]);
    }
}
