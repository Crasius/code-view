//! A card: how it is built, and how the rest of the list reads it, through these methods only,
//! never its fields (the seam the store switch re-implements, plan D17). What a card shows, how
//! current it is, and who asked for its running load.

use cv_runtime::load::Live;
use cv_services::Services;
use review_core::http::Api;
use review_core::{
    Connection, ProviderKind, PullRequestScope, PullRequestSummary, StateFilter, WallTime,
};

use super::super::changes::RowChanges;
use super::super::pauses::Pauses;
use super::{Answered, ConnectionResult, Demand, Leaving, ListRequest};

impl ConnectionResult {
    /// One connection's rows as if they had loaded.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn loaded_for_test(
        connection_id: &str,
        kind: ProviderKind,
        rows: Vec<PullRequestSummary>,
    ) -> Self {
        let query = review_core::PullRequestQuery {
            scope: PullRequestScope::Visible,
            state: StateFilter::Open,
            repository_key: None,
            top: super::PAGE_SIZE,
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
    pub(in crate::pull_request_list) fn new(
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
    pub(super) fn state(&self) -> StateFilter {
        match &self.request {
            ListRequest::Query(query) => query.state,
            ListRequest::Repositories { state, .. } => *state,
        }
    }

    /// The rows on screen: the last answer, a patch, or the page cache's copy; `None` before any.
    pub(crate) fn rows(&self) -> Option<&[PullRequestSummary]> {
        self.load.ready().map(Vec::as_slice)
    }

    /// Why the card has no rows: its first load failed.
    pub(crate) fn error(&self) -> Option<&str> {
        self.load.error()
    }

    /// Why the card's last refresh failed while its older rows stayed.
    pub(crate) fn refresh_error(&self) -> Option<&str> {
        self.load.refresh_error()
    }

    /// A newer listing loads behind the rows on screen.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn is_refreshing(&self) -> bool {
        self.load.is_refreshing()
    }

    /// A refresh the user asked for (Refresh, Retry, expanding the card) runs behind the rows on
    /// screen. Only this one shows on the card while it runs: a scheduled one shows nothing until
    /// its answer lands.
    pub(crate) fn is_checking(&self) -> bool {
        self.load.is_refreshing() && self.demand.is_users()
    }

    /// When the provider last answered in this run ([`cv_services::Services::now`]); 0 while the
    /// rows come from the page cache. Rows ask for their checks again once it moves.
    pub(crate) fn listed_at(&self) -> f64 {
        self.answered_at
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

    /// The connection has a token: how often the card refreshes on its own, and how its rows'
    /// lines are counted.
    pub(crate) fn has_token(&self) -> bool {
        self.has_token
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
    pub(super) fn listing_api(&self) -> Api {
        let is_search = match &self.request {
            ListRequest::Query(query) => query.scope != PullRequestScope::Repository,
            ListRequest::Repositories { .. } => true,
        };
        if self.kind == ProviderKind::GitHub && is_search { Api::GraphQl } else { Api::Rest }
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
        self.load = Live::seeded(None);
        self
    }

    /// The card's rows answered at `at`; `is_saved`: in an earlier run.
    #[cfg(test)]
    pub(crate) fn answered_at_for_test(mut self, at: WallTime, is_saved: bool) -> Self {
        self.answered = Some(super::Answered { at, is_saved });
        self
    }

    /// Starts a load of the card that never ends; `by_user`: Refresh, Retry.
    #[cfg(test)]
    pub(crate) fn loading_for_test(
        &mut self,
        background: &cv_runtime::background::Background,
        by_user: bool,
    ) {
        let by = if by_user { super::By::User } else { super::By::Schedule };
        self.demand.want(by, std::time::Duration::ZERO);
        self.demand.started(std::time::Duration::ZERO);
        let never = std::future::pending::<Result<Vec<PullRequestSummary>, _>>();
        self.load.start(background, never);
    }

    /// The card's last load failed with `message`.
    #[cfg(test)]
    pub(crate) fn failed_for_test(&mut self, message: &str) {
        let background = cv_runtime::background::Background::new(egui::Context::default());
        let error = review_core::ProviderError::Local(message.into());
        self.load.start(&background, async move { Err::<Vec<PullRequestSummary>, _>(error) });
        cv_testkit::poll_until("the failed load", || {
            self.load.poll();
            !self.load.is_loading()
        });
    }
}
