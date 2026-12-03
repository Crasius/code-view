//! A card: how it is built, and how the rest of the list reads it, through these methods only,
//! never its fields (the seam over views, plan D17). What a card shows comes from its copy of the
//! lists service's view ([`Shown`], `view.rs`); how current it is, whether the owner's refresh of
//! it runs, and what each of its sources says ([`Source`]).

use cv_runtime::lists::policy::Schedule;
use cv_runtime::lists::{HeldStatus, ListKey};
use cv_runtime::route::PullRequestKey;
use cv_services::Services;
use review_core::http::Api;
use review_core::listing::Truncated;
use review_core::{Connection, PullRequestSummary, StateFilter, WallTime};

use super::super::changes::RowChanges;
use super::super::pauses::Pauses;
use super::listing::Listing;
use super::sources::{Source, Star};
use super::view::Shown;
use super::{ConnectionResult, Leaving};
use crate::repositories;

/// The keys of the cards among `results` whose last load failed: what the page's Retry speaks of.
pub(in crate::pull_request_list) fn failed_keys(results: &[ConnectionResult]) -> Vec<ListKey> {
    let failed =
        results.iter().filter(|card| card.error().is_some() || card.refresh_error().is_some());
    failed.filter_map(|card| card.key().cloned()).collect()
}

/// The card as synced is stale ([`is_stale`]); a preview of rows other lists brought has no age.
/// The owner expanding it asks for a load.
pub(in crate::pull_request_list) fn is_due(card: &ConnectionResult, services: &Services) -> bool {
    is_stale(card.is_saved(), card.answered_wall(), services.wall_now())
}

/// The one home of the rule [`is_due`] reads on a card as synced and `leases::is_fresh` on the
/// live view: a list's answer is stale at `now` when it is a saved copy of an earlier run
/// (`is_saved`), when there is none (`age`, its oldest answer), or when it is older than a lease
/// that appears loads (`on_lease`).
pub(in crate::pull_request_list) fn is_stale(
    is_saved: bool,
    age: Option<WallTime>,
    now: WallTime,
) -> bool {
    is_saved || age.is_none_or(|at| now.since(at) > Schedule::unseen().on_lease)
}

/// The user saw the row of `pull_request` (the pointer rested on it, or it was opened): wherever
/// `results` list it, it is no longer marked as changed.
pub(in crate::pull_request_list) fn seen(
    results: &mut [ConnectionResult],
    pull_request: &PullRequestKey,
) {
    let lists =
        results.iter_mut().filter(|result| result.connection_id == pull_request.connection_id);
    for result in lists {
        result.changes.seen(&pull_request.repository_key, pull_request.number);
    }
}

impl ConnectionResult {
    /// One connection's rows as if they had loaded: a card of no list, whose rows are its own.
    #[cfg(test)]
    pub(crate) fn loaded_for_test(
        connection_id: &str,
        kind: review_core::ProviderKind,
        rows: Vec<PullRequestSummary>,
    ) -> Self {
        // The overview's search on GitHub, a REST listing elsewhere.
        let api = if kind == review_core::ProviderKind::GitHub { Api::GraphQl } else { Api::Rest };
        Self {
            connection_id: connection_id.to_owned(),
            connection_name: connection_id.to_owned(),
            kind,
            has_token: true,
            base_url: String::new(),
            key: None,
            ask: super::ask(review_core::PullRequestScope::Visible, StateFilter::Open, None),
            is_star: false,
            apis: vec![api],
            shown: Shown::of_rows_for_test(rows),
            writes_seen: 0,
            leaving: Vec::new(),
            changes: RowChanges::default(),
        }
    }

    /// A card for `connection` showing `listing`, whose key and recipe come from one place
    /// (`listing.rs`); a connection the lists hold no stamp of gives no key. The recipe is set
    /// here, as `listing::set_recipes` sets it, only for a list the store says is planned now
    /// (`ListStore::plan_mark`): one with none, one restored, one whose waiting plan (GitHub
    /// before it knows the login) can have changed since. The store keeps a recipe against a plan
    /// that is not final, adding only the units that plan awaits beside it, so a restored one
    /// shows its rows until the final plan replaces it once. Another holder of the key (the
    /// Favorites lane under the overview's repository filter) that planned it already is left
    /// alone. A changed connection is a new key. The mark is read before the provider is asked
    /// and the plan stored under it, as `listing::set_recipes` does.
    pub(in crate::pull_request_list) fn new(
        services: &mut Services,
        connection: &Connection,
        listing: Listing,
    ) -> Self {
        let Listing { ask, .. } = &listing;
        let key = services.lists.stamp(&connection.id).map(|stamp| listing.key(stamp));
        let mark = key.as_ref().and_then(|key| services.lists.plan_mark(key));
        let listed = services.provider(&connection.id).map(|provider| provider.list_units(ask));
        let apis = listed.iter().flat_map(|listed| &listed.units).map(|unit| unit.api).collect();
        if let (Some(key), Some(listed), Some(asked)) = (&key, listed, mark) {
            services.lists.set_recipes(vec![(key.clone(), listed)], asked);
        }
        let mut shown = Shown::of_list(services, key.as_ref());
        let repository = key.as_ref().and_then(|key| key.repository.as_deref());
        shown.web_url =
            repository.and_then(|key| repositories::web_url(&mut services.cache, connection, key));
        Self {
            connection_id: connection.id.clone(),
            connection_name: connection.name.clone(),
            kind: connection.kind,
            has_token: connection.token().is_some(),
            base_url: connection.base_url().to_owned(),
            key,
            ask: listing.ask,
            is_star: false,
            apis,
            shown,
            writes_seen: services.writes.last(),
            leaving: Vec::new(),
            changes: RowChanges::default(),
        }
    }

    /// The list the card shows; `None` without a stamp of its connection, or for a test card.
    pub(in crate::pull_request_list) fn key(&self) -> Option<&ListKey> {
        self.key.as_ref()
    }

    /// The repositories the card lists, for messages about it; `None` for a connection's listing.
    pub(crate) fn repositories_label(&self) -> Option<String> {
        let repositories = &self.ask.repositories;
        self.ask
            .repository
            .clone()
            .or_else(|| (!repositories.is_empty()).then(|| repositories.join(", ")))
    }

    /// The repository the card lists: the repository page's, a Favorites card's or the overview
    /// filter's own list's; `None` for a connection's card of the overview.
    pub(crate) fn repository(&self) -> Option<&str> {
        self.key.as_ref()?.repository.as_deref()
    }

    /// The web address of [`Self::repository`], where the page cache held it when the card was
    /// built (`repositories::web_url`).
    pub(crate) fn web_url(&self) -> Option<&str> {
        self.shown.web_url.as_deref()
    }

    /// The card is the Favorites lane's card of a starred repository ([`Self::star`]).
    pub(in crate::pull_request_list) fn starred(mut self) -> Self {
        self.is_star = true;
        self
    }

    /// The starred repository the card lists: a Favorites card's, whose "Remove star" unstars it.
    /// The overview's repository filter shows the same list under every role, and offers no star.
    pub(crate) fn star(&self) -> Option<Star> {
        let [repository] = self.ask.repositories.as_slice() else {
            return None;
        };
        (self.is_star && self.ask.repository.is_none()).then(|| Star {
            connection_id: self.connection_id.clone(),
            repository_key: repository.clone(),
        })
    }

    /// The card lists one repository, the repository page's, a starred one or the overview
    /// filter's, starred or not: a source of it that is gone says "Repository not found".
    pub(super) fn can_be_gone(&self) -> bool {
        self.ask.repository.is_some() || self.ask.repositories.len() == 1
    }

    /// The state filter the rows are listed by.
    pub(super) fn state(&self) -> StateFilter {
        self.ask.state
    }

    /// The rows on screen: what the lists show once a unit answered or came from disk; `None`
    /// before.
    pub(crate) fn rows(&self) -> Option<&[PullRequestSummary]> {
        self.shown.rows.as_deref()
    }

    /// A unit of the card's own list answered in this run or came from disk: a header counts the
    /// card's own rows. Until then its rows (those other lists brought) are a preview without a
    /// count.
    pub(crate) fn has_own_answer(&self) -> bool {
        self.shown.has_own_answer
    }

    /// `row` is one other lists brought (`cv_runtime::lists::ListView::known`): a header never
    /// counts it.
    pub(crate) fn is_known_row(&self, row: &PullRequestSummary) -> bool {
        let known = self.shown.known_rows.get(row.repository_key.as_str());
        known.is_some_and(|numbers| numbers.contains(&row.number))
    }

    /// A header counts `row`: one of the card's own answer, not a known one.
    pub(crate) fn counts(&self, row: &PullRequestSummary) -> bool {
        self.has_own_answer() && !self.is_known_row(row)
    }

    /// The card shows rows other lists brought while its own list has neither answered nor
    /// failed: it says no empty result yet, it waits for its own.
    pub(crate) fn is_previewing(&self) -> bool {
        self.rows().is_some() && !self.has_own_answer() && self.shown.notes.failure.is_none()
    }

    /// Why the row `number` of `repository` was not updated: every unit that names or brings it
    /// failed (`cv_runtime::lists::ListView::failure`); for a known row the source is a unit of
    /// another list; "{source}: {failure}".
    pub(crate) fn row_failure(&self, repository: &str, number: u64) -> Option<&str> {
        self.shown.row_failures.get(repository)?.get(&number).map(String::as_str)
    }

    /// The status the lists hold for the row stored under `storage_key`, as the card last read it
    /// (`view.rs`): a lookup, no lock.
    pub(crate) fn status(&self, storage_key: &str) -> Option<&HeldStatus> {
        self.shown.statuses.get(storage_key)
    }

    /// The card lists the row stored under `storage_key`, or it leaves the card.
    pub(crate) fn lists(&self, storage_key: &str) -> bool {
        self.shown.statuses.lists(storage_key)
    }

    /// Why the card has no rows: a unit failed and none answered.
    pub(crate) fn error(&self) -> Option<&str> {
        self.shown.notes.failure.as_deref().filter(|_| self.shown.rows.is_none())
    }

    /// Why a unit's last load failed while the rows stayed.
    pub(crate) fn refresh_error(&self) -> Option<&str> {
        self.shown.notes.failure.as_deref().filter(|_| self.shown.rows.is_some())
    }

    /// One source per unit of the card's view, in recipe order: its label, failure, access
    /// problem, age and row limit (`sources.rs`).
    pub(crate) fn sources(&self) -> &[Source] {
        &self.shown.notes.sources
    }

    /// Set when a unit stopped at its row limit: the list's own rows, known ones aside, and the
    /// host's total only when exactly one unit is cut.
    pub(crate) fn truncated(&self) -> Option<Truncated> {
        self.shown.truncated
    }

    /// When the engine retries a failed unit of the card next, the earliest of them.
    pub(super) fn next_try(&self) -> Option<WallTime> {
        self.shown.next_try
    }

    /// Until when our quota guard held a unit of the card's list, until its next answer landed.
    pub(super) fn slowed_until(&self) -> Option<WallTime> {
        self.shown.slowed
    }

    /// A load of the card's list runs now, the owner's or the schedule's.
    pub(in crate::pull_request_list) fn is_loading(&self) -> bool {
        self.shown.is_loading
    }

    /// A unit of the card is on its first load: it has neither rows nor an error yet.
    pub(in crate::pull_request_list) fn is_unanswered(&self) -> bool {
        self.shown.notes.is_unanswered
    }

    /// A refresh the owner asked for (Refresh, Retry, expanding the card) has not landed behind
    /// the rows on screen. Only this one shows on the card: a scheduled one shows nothing until its
    /// answer lands, and a first load shows its skeleton.
    pub(crate) fn is_checking(&self) -> bool {
        self.shown.rows.is_some() && self.shown.is_leased && self.shown.notes.is_checking
    }

    /// The page's last lease set holds the card: it is open and on screen, or a Retry reaches it.
    pub(super) fn is_leased(&self) -> bool {
        self.shown.is_leased
    }

    /// The rows the host changed since the user last saw them.
    pub(crate) fn changes(&self) -> &RowChanges {
        &self.changes
    }

    #[cfg(test)]
    pub(crate) fn changes_mut(&mut self) -> &mut RowChanges {
        &mut self.changes
    }

    /// Rows a write of the user's moved out of the list, while they leave it.
    pub(crate) fn leaving(&self) -> &[Leaving] {
        &self.leaving
    }

    /// The connection has a token: how its rows' lines are counted.
    pub(crate) fn has_token(&self) -> bool {
        self.has_token
    }

    /// The wall-clock time of the list's oldest answer among its units, saved or not; `None`
    /// before any.
    pub(crate) fn answered_wall(&self) -> Option<WallTime> {
        self.shown.notes.age
    }

    /// When the card's rows count as listed, which their statuses renew against: the oldest
    /// answer among its units whose last load did not fail (`ListView::listed_at`).
    pub(crate) fn listed_wall(&self) -> Option<WallTime> {
        self.shown.notes.listed_at
    }

    /// Rows of the card are a saved copy of an earlier run that nothing answered in this one.
    pub(crate) fn is_saved(&self) -> bool {
        self.shown.notes.is_saved
    }

    /// The pause of an API one of the card's units goes through holds its listing back.
    pub(crate) fn is_held(&self, pauses: &Pauses) -> bool {
        self.apis().any(|api| pauses.holds(&self.connection_id, api))
    }

    /// Pauses hold back every API the card's units go through, so none of its loads goes out
    /// until one of them ends; `false` for a card that names no API.
    pub(crate) fn is_wholly_held(&self, pauses: &Pauses) -> bool {
        let mut apis = self.apis().peekable();
        apis.peek().is_some() && apis.all(|api| pauses.holds(&self.connection_id, api))
    }

    /// The APIs the card's units go through: those of its view's units, found ones included, or
    /// before its first view those the provider planned.
    pub(super) fn apis(&self) -> impl Iterator<Item = Api> + '_ {
        self.apis.iter().copied()
    }

    // Cards in the states the list draws, for tests of the drawing.

    /// The card of a connection without a token.
    #[cfg(test)]
    pub(crate) fn without_token(mut self) -> Self {
        self.has_token = false;
        self
    }

    /// The card before any rows, with no load running: collapsed, off screen, or without a provider.
    #[cfg(test)]
    pub(crate) fn without_rows(mut self) -> Self {
        self.shown.rows = None;
        self.shown.notes.is_unanswered = true;
        self
    }

    /// A unit of the card has not answered yet, beside the units whose rows it shows.
    #[cfg(test)]
    pub(crate) fn unanswered_for_test(mut self) -> Self {
        self.shown.notes.is_unanswered = true;
        self.own_unit_on_first_load_for_test()
    }

    /// A unit of the card's own list has neither answered nor failed: one source on its first
    /// load. A card that previews rows other lists brought ([`Self::known_for_test`]) is not on its
    /// first load by the card's notes, though its own unit is.
    #[cfg(test)]
    pub(crate) fn own_unit_on_first_load_for_test(mut self) -> Self {
        let source = Source {
            unit: review_core::listing::UnitId::new("loading"),
            label: self.connection_id.clone(),
            error: None,
            access: None,
            answered_at: None,
            is_unanswered: true,
            api: None,
            truncated: None,
        };
        self.shown.notes.sources.push(source);
        self
    }

    /// [`Self::own_unit_on_first_load_for_test`], its unit loading through `api`.
    #[cfg(test)]
    pub(crate) fn own_unit_on_first_load_through_for_test(self, api: Api) -> Self {
        let mut card = self.own_unit_on_first_load_for_test();
        if let Some(source) = card.shown.notes.sources.last_mut() {
            source.api = Some(api);
        }
        card
    }

    /// A unit of the card's own list as the store's `note` says it ([`Source::of`]).
    #[cfg(test)]
    pub(crate) fn own_unit_for_test(mut self, note: &cv_runtime::lists::UnitNote) -> Self {
        self.shown.notes.sources.push(Source::of(note));
        self
    }

    /// The card's rows answered at `at`; `is_saved`: in an earlier run.
    #[cfg(test)]
    pub(crate) fn answered_at_for_test(mut self, at: WallTime, is_saved: bool) -> Self {
        self.shown.notes.age = Some(at);
        self.shown.notes.listed_at = Some(at);
        self.shown.notes.is_saved = is_saved;
        self
    }

    /// The card is in the page's last lease set.
    #[cfg(test)]
    pub(crate) fn leased_for_test(mut self) -> Self {
        self.shown.is_leased = true;
        self
    }

    /// The card's rows are rows other lists brought: no unit of its own has an origin.
    #[cfg(test)]
    pub(crate) fn known_for_test(mut self) -> Self {
        self.shown.has_own_answer = false;
        for row in self.shown.rows.iter().flatten() {
            let numbers = self.shown.known_rows.entry(row.repository_key.clone()).or_default();
            numbers.insert(row.number);
        }
        self
    }

    /// Our quota guard holds a unit of the card until `until`.
    #[cfg(test)]
    pub(crate) fn slowed_for_test(mut self, until: WallTime) -> Self {
        self.shown.slowed = Some(until);
        self
    }

    /// A load of the card runs; `by_user`: the owner's Refresh or Retry, on a leased card.
    #[cfg(test)]
    pub(crate) fn loading_for_test(&mut self, by_user: bool) {
        self.shown.is_loading = true;
        if by_user {
            self.shown.is_leased = true;
            self.shown.notes.is_checking = true;
        }
    }

    /// The card's last load failed with `message`, from the host's side (a 5xx): one more source,
    /// beside those the card has.
    #[cfg(test)]
    pub(crate) fn failed_for_test(&mut self, message: &str) {
        self.shown.notes.failure = Some(message.to_owned());
        let error = Some((review_core::listing::ErrorKind::Server, message.to_owned()));
        let source = Source {
            unit: review_core::listing::UnitId::new("test"),
            label: self.connection_id.clone(),
            error,
            access: None,
            answered_at: self.shown.notes.age,
            is_unanswered: false,
            api: None,
            truncated: None,
        };
        self.shown.notes.sources.push(source);
    }

    /// The card's units go through `apis`.
    #[cfg(test)]
    pub(crate) fn with_apis_for_test(mut self, apis: Vec<Api>) -> Self {
        self.apis = apis;
        self
    }
}
