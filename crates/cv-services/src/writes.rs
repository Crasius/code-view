//! The user's own writes that succeeded (merge, close, reopen, draft, vote, reviewers, labels,
//! thread status, auto-complete), as an app-wide log, so everything that shows the pull request shows what the
//! write did at once instead of waiting for the host.
//!
//! - A write is logged as on its way when it starts ([`flights`]); lists show its row as pending.
//!   Its task lands it, and [`land`] records the success in the frame it lands, whatever page
//!   shows, also when the write's page is hidden or gone.
//! - [`record`] logs a write where it succeeded, with its [`Effect`], and changes the page cache
//!   at once: the pull request's detail, summary and threads, marked outdated, so the next visit
//!   still asks the host for what the effect does not model (the merge commit, the timeline,
//!   policies). The lists take it as an overlay on the row (`Lists::apply_write`): every list
//!   shows it at once, the units that list the row are asked for a later answer, and the overlay
//!   lasts until an answer asked after `SETTLE_WINDOW` lands or the owner reloads the lists by
//!   hand.
//! - Views catch up by sequence number ([`Writes::last`]): an open page's session applies the
//!   writes it has not seen yet when it next polls, also after it was hidden; a list tells a row a
//!   write moved out of it from one the host changed by it, and the rows written since it last
//!   looked ([`Writes::keys_since`]) from those a host answer changed.
//! - Hosts lag: a detail or thread list answered after the write may still show the old state
//!   (GitHub's search index trails its REST API). Until an answer confirms an effect, every newly
//!   arrived detail and thread list for that pull request gets it applied again
//!   ([`Writes::settle_detail`], [`Writes::settle_threads`]); one that shows it retires it for its
//!   kind. A row's votes from its checks get the reviewer effects ([`Writes::settle_reviewers`])
//!   until the window ends or a reload by hand.
//! - A later write of the same thing (a second vote, reopening after a close) replaces the earlier
//!   entry. A reload by hand (F5, Refresh) retires the entries it reloads: the user asked for the
//!   host's word.
//!
//! "Me" (the vote's reviewer, "Add me as reviewer") is the signed-in user as
//! [`crate::self_review::Identities`] knows them; a write whose "me" is unknown is not logged and
//! only the refresh after it shows it.

mod change;
pub mod flights;
#[cfg(test)]
mod tests;

use std::sync::Arc;
use std::time::Duration;

use review_core::{
    AutoComplete, Label, PullRequestDetail, PullRequestState, ReviewThread, ReviewVote, Reviewer,
    ThreadStatus, UserIdentity,
};

use cv_runtime::cache::page_cache::pull_request_part;
use cv_runtime::lists::Apply;
use cv_runtime::route::PullRequestKey;

use self::change::{Change, Outcome};
use crate::Services;

/// How long an effect is applied to answers that do not show it yet: our number. GitHub's search
/// listing has been seen to trail a merge by tens of seconds; two minutes covers that with room,
/// and is short enough that a change made on the platform meanwhile shows soon after.
pub(crate) const SETTLE_WINDOW: Duration = Duration::from_secs(120);

/// What a write changes, as the caller knows it when it starts.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    State(PullRequestState),
    Draft(bool),
    /// The signed-in user's vote.
    Vote(ReviewVote),
    ReviewerAdded(Added),
    /// The reviewer with this [`UserIdentity::id`].
    ReviewerRemoved(String),
    /// Exactly these labels.
    Labels(Vec<Label>),
    ThreadStatus {
        thread_id: String,
        status: ThreadStatus,
    },
    /// The auto-complete now set (`None`: cancelled). One without [`AutoComplete::set_by`] was set
    /// by the signed-in user.
    AutoComplete(Option<AutoComplete>),
}

/// Who a reviewer add names.
#[derive(Debug, Clone, PartialEq)]
pub enum Added {
    /// The signed-in user.
    Me,
    /// A login, username or e-mail as typed; the platform resolves it its own way.
    Named(String),
}

/// An answer an effect is applied to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Answer {
    /// Just arrived from the host, asked for at input time `asked_at`: it may confirm effects.
    Host { asked_at: f64 },
    /// Already on screen, catching up with writes logged since: it confirms nothing.
    Shown,
}

/// One write in the log.
#[derive(Debug, Clone)]
struct Written {
    key: PullRequestKey,
    /// Its sequence number ([`Writes::last`] when it was logged).
    seq: u64,
    change: Change,
    /// Input time the write succeeded.
    at: f64,
    /// A detail (resp. thread list) confirmed it, or the user reloaded the page by hand.
    is_detail_settled: bool,
    is_threads_settled: bool,
    /// The user reloaded the lists by hand.
    is_lists_settled: bool,
}

#[derive(Default)]
pub struct Writes {
    log: Vec<Written>,
    last: u64,
    /// The writes on their way.
    pub flights: flights::Flights,
}

impl Writes {
    /// The sequence number of the latest write; views that saw it have nothing to catch up.
    pub fn last(&self) -> u64 {
        self.last
    }

    /// The pull requests written after sequence number `seen`, among the writes still in the log
    /// (a write leaves it after the settle window): what a view that saw `seen` follows rather
    /// than marks.
    pub fn keys_since(&self, seen: u64) -> impl Iterator<Item = &PullRequestKey> + '_ {
        self.log.iter().filter(move |written| written.seq > seen).map(|written| &written.key)
    }

    /// Logs `effect` on `key`, succeeded at input time `now`; `me` is the signed-in user where
    /// known. `None` when the effect needs "me" and it is unknown.
    fn record(
        &mut self,
        key: &PullRequestKey,
        effect: Effect,
        me: Option<UserIdentity>,
        now: f64,
    ) -> Option<&Written> {
        self.log.retain(|written| written.is_active(now));
        let change = Change::of(effect, me)?;
        self.log.retain(|written| !(written.key == *key && written.change.replaces(&change)));
        self.last += 1;
        self.log.push(Written {
            key: key.clone(),
            seq: self.last,
            change,
            at: now,
            is_detail_settled: false,
            is_threads_settled: false,
            is_lists_settled: false,
        });
        self.log.last()
    }

    /// Applies the unconfirmed effects on `key` to `detail`; true when it changed. A host answer
    /// that shows an effect confirms it for the detail.
    pub fn settle_detail(
        &mut self,
        key: &PullRequestKey,
        detail: &mut PullRequestDetail,
        answer: Answer,
        now: f64,
    ) -> bool {
        let mut is_changed = false;
        for written in self.log.iter_mut().filter(|written| written.key == *key) {
            if written.is_detail_settled || !written.is_active(now) {
                continue;
            }
            if written.is_taken_as_answered(answer) {
                written.is_detail_settled = true;
                continue;
            }
            match written.change.apply_detail(detail) {
                Outcome::Changed => is_changed = true,
                Outcome::Shown => written.is_detail_settled |= answer != Answer::Shown,
                Outcome::Unrelated => {}
            }
        }
        is_changed
    }

    /// [`Self::settle_detail`] for the thread list of `key`.
    pub fn settle_threads(
        &mut self,
        key: &PullRequestKey,
        threads: &mut [ReviewThread],
        answer: Answer,
        now: f64,
    ) -> bool {
        let mut is_changed = false;
        for written in self.log.iter_mut().filter(|written| written.key == *key) {
            if written.is_threads_settled || !written.is_active(now) {
                continue;
            }
            match written.change.apply_threads(threads) {
                Outcome::Changed => is_changed = true,
                Outcome::Shown => written.is_threads_settled |= answer != Answer::Shown,
                Outcome::Unrelated => {}
            }
        }
        is_changed
    }

    /// Applies the reviewer effects on the pull request `storage_key` names to `reviewers`, a
    /// list row's votes that its checks brought; true when they changed.
    pub fn settle_reviewers(
        &self,
        storage_key: &str,
        reviewers: &mut Vec<Reviewer>,
        now: f64,
    ) -> bool {
        let mut is_changed = false;
        for written in self
            .log
            .iter()
            .filter(|written| written.is_for_lists(now) && written.key.storage_key() == storage_key)
        {
            is_changed |= written.change.apply_reviewers(reviewers) == Outcome::Changed;
        }
        is_changed
    }

    /// The user reloaded the page of `key` by hand: its detail and threads take the host's word.
    pub fn reloaded_by_hand(&mut self, key: &PullRequestKey) {
        for written in self.log.iter_mut().filter(|written| written.key == *key) {
            written.is_detail_settled = true;
            written.is_threads_settled = true;
        }
    }

    /// The user reloaded the lists by hand: their rows take the host's word.
    pub fn lists_reloaded_by_hand(&mut self) {
        for written in &mut self.log {
            written.is_lists_settled = true;
        }
    }

    /// Logs `effect` without touching a page cache, for tests of what reads the log.
    #[cfg(any(test, feature = "test-support"))]
    pub fn logged_for_test(
        &mut self,
        key: &PullRequestKey,
        effect: Effect,
        me: Option<UserIdentity>,
        now: f64,
    ) -> bool {
        self.record(key, effect, me, now).is_some()
    }
}

impl Written {
    fn is_active(&self, now: f64) -> bool {
        now - self.at < SETTLE_WINDOW.as_secs_f64()
    }

    /// Lists still apply it. A typed reviewer name is left out of them: the platform resolves it
    /// its own way, and a row would show the name next to the reviewer it became.
    fn is_for_lists(&self, now: f64) -> bool {
        let is_typed = matches!(self.change, Change::ReviewerAdded { is_typed: true, .. });
        !self.is_lists_settled && !is_typed && self.is_active(now)
    }

    /// A typed reviewer name resolves on the platform in ways the app cannot tell (an e-mail to a
    /// login), so the first answer asked for after the write is taken as it is.
    fn is_taken_as_answered(&self, answer: Answer) -> bool {
        let is_typed = matches!(self.change, Change::ReviewerAdded { is_typed: true, .. });
        matches!(answer, Answer::Host { asked_at } if is_typed && asked_at >= self.at)
    }
}

/// Records the writes that landed successfully since the last call ([`flights`]), with "me" as
/// [`crate::self_review::Identities`] knows them; true when one did. Every view that shows pull
/// requests calls it before it polls its answers.
pub fn land(services: &mut Services) -> bool {
    let landed = services.writes.flights.take_landed();
    let is_landed = !landed.is_empty();
    for (key, effect) in landed {
        let me = services.identities.known(&key.connection_id);
        record(services, &key, effect, me);
    }
    is_landed
}

/// Logs a write of the user's on `key` that just succeeded, changes what the page cache remembers
/// of the pull request (its detail, summary and threads, outdated from now on) and lays the write
/// over the row in every list (`Lists::apply_write`), unless lists leave it out (a typed reviewer
/// name, the platform resolves it its own way). False when the write was not logged ("me" unknown).
pub fn record(
    services: &mut Services,
    key: &PullRequestKey,
    effect: Effect,
    me: Option<UserIdentity>,
) -> bool {
    let now = services.now();
    let written_wall = services.wall_now();
    let Some(written) = services.writes.record(key, effect, me, now) else {
        return false;
    };
    let cache = &mut services.cache;
    let storage_key = key.storage_key();
    let change = &written.change;
    cache.update(
        &pull_request_part(&storage_key, "detail"),
        now,
        |detail: &mut PullRequestDetail| change.apply_detail(detail) == Outcome::Changed,
    );
    cache.update(&pull_request_part(&storage_key, "summary"), now, |summary| {
        change.apply_summary(summary) == Outcome::Changed
    });
    cache.update(
        &pull_request_part(&storage_key, "threads"),
        now,
        |threads: &mut Vec<ReviewThread>| change.apply_threads(threads) == Outcome::Changed,
    );
    cache.mark_outdated(&pull_request_part(&storage_key, ""));
    if written.is_for_lists(now) {
        let change = change.clone();
        let apply: Apply = Arc::new(move |row| change.apply_summary(row) == Outcome::Changed);
        services.lists.apply_write(key.clone(), written_wall, apply);
    }
    true
}
