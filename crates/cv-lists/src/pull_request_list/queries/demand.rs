//! When a card's listing goes out. A [`Demand`] remembers that a load is wanted, by whom and since
//! when: the user (Refresh, Retry, expanding a card) or the schedule (a stale answer, the
//! scheduler's beat). A want that comes while a load runs stays, so the next load starts as soon
//! as that one landed; only a load that actually started at or after the want clears it. A card
//! with no provider (its connection was removed meanwhile) keeps its want.
//!
//! A load goes out once the card is open and on screen (`super::ConnectionQueries::load_owed`),
//! the schedule's only while the window is active, the user's always.

use std::time::Duration;

use cv_base::platform::is_window_active;
use cv_runtime::refresh::WhenInactive;
use cv_services::Services;

use super::{ANONYMOUS_LIST_INTERVAL, ConnectionResult, LIST_INTERVAL, ListRequest, PAGE_SIZE};

/// Who wants a load.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum By {
    /// Refresh, Retry, expanding a card: goes out also while the window is inactive.
    User,
    /// A missing or stale answer, the scheduler's beat: waits for an active window.
    Schedule,
}

/// A wanted load of one card (see the module doc).
#[derive(Debug, Default)]
pub(crate) struct Demand {
    want: Option<Want>,
    /// Who wanted the load that started last.
    started_by: Option<By>,
}

#[derive(Clone, Copy, Debug)]
struct Want {
    by: By,
    /// Monotonic time ([`review_core::Clock::mono`]) of the first want not yet answered.
    since: Duration,
}

impl Demand {
    /// Remembers a load wanted by `by` at monotonic time `now`. A want already there keeps its
    /// time; the user's raises it to the user's.
    pub(crate) fn want(&mut self, by: By, now: Duration) {
        let want = self.want.get_or_insert(Want { by, since: now });
        if by == By::User {
            want.by = By::User;
        }
    }

    pub(crate) fn is_wanted(&self) -> bool {
        self.want.is_some()
    }

    /// The user wants the load: it goes out also while the window is inactive.
    pub(crate) fn is_by_user(&self) -> bool {
        self.want.is_some_and(|want| want.by == By::User)
    }

    /// A load started at monotonic time `at`: it answers a want from then or before.
    pub(crate) fn started(&mut self, at: Duration) {
        if let Some(want) = self.want.filter(|want| want.since <= at) {
            self.started_by = Some(want.by);
            self.want = None;
        }
    }

    /// The user wants the load that started last, or one that waits for it: while it runs, the
    /// card says it checks.
    pub(crate) fn is_users(&self) -> bool {
        self.started_by == Some(By::User) || self.is_by_user()
    }
}

/// Asks `result`'s provider now; the card's next beat comes a full interval later. False when the
/// connection has no provider: the want stays.
fn start(result: &mut ConnectionResult, services: &mut Services) -> bool {
    let Some(provider) = services.provider(&result.connection_id) else {
        return false;
    };
    services.refresh.restart(&services.background.ctx(), &refresh_key(result));
    let request = result.request.clone();
    result.asked_at = services.now();
    result.demand.started(services.clock.mono());
    result.load.start(&services.background, async move {
        match request {
            ListRequest::Query(query) => provider.list_pull_requests(&query).await,
            ListRequest::Repositories { keys, role, state } => {
                provider.list_repositories_pull_requests(&keys, role, state, PAGE_SIZE).await
            }
        }
    });
    true
}

/// Remembers a load of `result` wanted by `by` ([`Demand::want`]).
pub(in crate::pull_request_list) fn want(
    result: &mut ConnectionResult,
    services: &Services,
    by: By,
) {
    result.demand.want(by, services.clock.mono());
}

/// Wants a load of `result` by `by` when its answer is missing or stale and none is on its way:
/// the running one brings a current answer.
pub(in crate::pull_request_list) fn want_if_due(
    result: &mut ConnectionResult,
    services: &Services,
    by: By,
) {
    if !result.load.is_loading() && is_due(result, services) {
        want(result, services, by);
    }
}

/// Sends `result`'s wanted load unless one is on its way already (the want then stays for after
/// it); the schedule's only while the window is active, the user's (also `by_user`) always.
pub(in crate::pull_request_list) fn load_owed(
    result: &mut ConnectionResult,
    services: &mut Services,
    by_user: bool,
) {
    if !result.demand.is_wanted() || result.load.is_loading() {
        return;
    }
    let ctx = services.background.ctx();
    let is_active = ctx.input(|input| is_window_active(input.viewport()));
    if by_user || result.demand.is_by_user() || is_active {
        start(result, services);
    }
}

/// `result`'s card was expanded (a user action): loads it unless a fresh answer is on screen or
/// on its way.
pub(in crate::pull_request_list) fn expand(result: &mut ConnectionResult, services: &mut Services) {
    want_if_due(result, services, By::User);
    load_owed(result, services, true);
}

/// Each frame `result`'s card is on screen and open: wants a load when the card just `came` on
/// screen with a stale answer, or on the scheduler's beat ([`LIST_INTERVAL`], caught up once
/// after the window was inactive, at once after a return). True on a beat.
pub(in crate::pull_request_list) fn follow(
    result: &mut ConnectionResult,
    services: &Services,
    came: bool,
) -> bool {
    if came {
        want_if_due(result, services, By::Schedule);
    }
    let interval = if result.has_token { LIST_INTERVAL } else { ANONYMOUS_LIST_INTERVAL };
    let ctx = services.background.ctx();
    let has_beat = services.refresh.due(&ctx, &refresh_key(result), interval, WhenInactive::Pause);
    if has_beat {
        want(result, services, By::Schedule);
    }
    has_beat
}

/// The scheduler's key, per listing: a repository's list and the Favorites card that share one
/// share its beat.
fn refresh_key(result: &ConnectionResult) -> String {
    format!("list|{}", result.cache_key)
}

/// `result` has no answer yet, a saved copy of an earlier run (whatever the page cache still holds
/// for the key: it may have let it go), or an answer older than the page cache's freshness window.
pub(super) fn is_due(result: &ConnectionResult, services: &Services) -> bool {
    result.load.ready().is_none()
        || result.is_saved()
        || services.cache.is_stale(&result.cache_key, services.now())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use cv_testkit::ScratchDir;
    use review_core::ProviderKind;

    use super::{By, Demand};
    use crate::pull_request_list::queries::{ConnectionResult, tests};

    const SECOND: Duration = Duration::from_secs(1);

    /// F5 during a running load: the load started before it, so its answer cannot be the one the
    /// user asked for; the want stays, and the next load clears it.
    #[test]
    fn a_refresh_asked_during_a_load_runs_after_it() {
        let mut demand = Demand::default();
        demand.want(By::Schedule, SECOND);
        demand.started(SECOND);
        assert!(!demand.is_wanted(), "the load answers the want it started for");

        demand.want(By::User, 3 * SECOND);
        demand.started(2 * SECOND);
        assert!(demand.is_wanted(), "a load started before the want does not answer it");
        assert!(demand.is_by_user(), "it goes out also while the window is inactive");
        demand.want(By::Schedule, 4 * SECOND);
        assert!(demand.is_by_user(), "a later beat keeps the user's want");
        demand.started(5 * SECOND);
        assert!(!demand.is_wanted());
    }

    /// A card whose connection has no provider (removed meanwhile) keeps its want instead of
    /// losing it to a load that never started.
    #[test]
    fn a_want_without_a_provider_is_kept() {
        let scratch = ScratchDir::new("lists-want-without-provider");
        let mut services = tests::services(&scratch);
        let mut result = ConnectionResult::loaded_for_test("gone", ProviderKind::GitLab, vec![]);
        super::want(&mut result, &services, By::User);
        super::load_owed(&mut result, &mut services, true);
        assert!(!result.load.is_loading(), "nothing to ask");
        assert!(result.demand.is_wanted(), "the want stays for when the connection is back");
    }
}
