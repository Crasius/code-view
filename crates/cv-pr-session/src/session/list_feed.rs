//! What the pull request page and the lists tell each other: a pull request is one row in the
//! lists' row table (`Services::lists`), whichever of them read it last.
//!
//! - **The page feeds the lists.** Every detail that answers reaches the row table with the wall
//!   time it was asked for (`Lists::learn_detail`): its state, title, draft flag, head commit,
//!   update time and target branch. The table's merge guard decides whether it wins, never this
//!   module, so a merge seen on the page leaves the open lists without a request, and a listing
//!   that lags behind the page does not list the pull request open again. The detail goes as the
//!   host answered it: the table lays the user's own writes over every row itself. Checks and
//!   votes stay the listing's; the page feeds them in a later step.
//! - **The lists feed the page.** A page opens over the row the table holds. Without a cached
//!   detail its header paints that row until the detail answers. Over a cached detail the host
//!   updated since (both carry the host's update time), the row's fields above paint the header
//!   until the detail answers, and the detail is asked for again however young it is. The row
//!   is read from the table, not handed over by the list that opened the page: every list, the
//!   title bar's search and a link show the same row.

use cv_runtime::load::Live;
use cv_runtime::route::PullRequestKey;
use cv_services::Services;
use review_core::{DiffStat, PullRequestDetail, PullRequestSummary, WallTime};

/// When the detail on its way, or the last one, was asked for on the wall clock.
#[derive(Default)]
pub(super) struct ListFeed {
    asked: Option<WallTime>,
}

impl ListFeed {
    /// A request for the detail leaves now.
    pub(super) fn asked(&mut self, services: &Services) {
        self.asked = Some(services.wall_now());
    }

    /// Polls `detail` ([`Live::poll`]); when the one asked for last answered, the lists learn its
    /// row as the host sent it, before the user's writes settle on it. True when it answered.
    pub(super) fn poll(
        &self,
        detail: &mut Live<PullRequestDetail>,
        services: &Services,
        key: &PullRequestKey,
    ) -> bool {
        let is_answered = detail.poll();
        if let (true, Some(asked), Some(answer)) = (is_answered, self.asked, detail.ready()) {
            learn(services, key, answer, asked);
        }
        is_answered
    }
}

/// The lists learn the row `detail`, asked for at `asked`, carries.
pub(super) fn learn(
    services: &Services,
    key: &PullRequestKey,
    detail: &PullRequestDetail,
    asked: WallTime,
) {
    let held = services.lists.row(key);
    services.lists.learn_detail(key, learned_row(held.as_deref(), detail), asked);
}

/// What a page opens with ([`opened`]).
pub(super) struct Opened {
    /// The cached detail, with a newer row's fields.
    pub(super) detail: Option<PullRequestDetail>,
    /// The row the header paints while no detail is cached.
    pub(super) listed: Option<PullRequestSummary>,
    /// The cached detail is young and the host updated nothing since: no need to ask again.
    pub(super) is_fresh: bool,
}

/// What the page of `key` opens with, from the row the lists hold and the cached detail (module
/// doc).
pub(super) fn opened(services: &mut Services, key: &PullRequestKey) -> Opened {
    let part = super::cache_key(&key.storage_key(), "detail");
    let cached: Option<PullRequestDetail> = services.cache.get(&part);
    let is_fresh = !services.cache.is_stale(&part, services.now());
    match (services.lists.row(key).as_deref(), cached) {
        (row, None) => Opened { detail: None, listed: row.cloned(), is_fresh },
        (Some(row), Some(mut detail)) if is_newer(row, &detail.summary) => {
            take_shared(&mut detail.summary, row);
            Opened { detail: Some(detail), listed: None, is_fresh: false }
        }
        (_, cached) => Opened { detail: cached, listed: None, is_fresh },
    }
}

/// The host updated `row` after `than`: both carry an update time, `row`'s is later.
fn is_newer(row: &PullRequestSummary, than: &PullRequestSummary) -> bool {
    matches!((row.updated_at, than.updated_at), (Some(row), Some(than)) if row > than)
}

/// The row the lists learn from `detail`: the `held` row (the detail's own summary when the lists
/// hold none) with the fields a detail reads. Checks and votes are not fed; checks and line counts
/// of another head go, as a listing of a new head drops them.
fn learned_row(
    held: Option<&PullRequestSummary>,
    detail: &PullRequestDetail,
) -> PullRequestSummary {
    let mut row = held.cloned().unwrap_or_else(|| PullRequestSummary {
        checks: None,
        reviewers: Vec::new(),
        ..detail.summary.clone()
    });
    let head = Some(detail.head_sha.clone());
    if row.head_sha.is_some() && row.head_sha != head {
        row.checks = None;
        row.diff_stat = DiffStat::default();
    }
    take_shared(&mut row, &detail.summary);
    row.head_sha = head;
    row.target_sha = Some(detail.target_sha.clone());
    row
}

/// `from`'s fields a listing and a detail both read, and that the page's header shows: state,
/// title, draft flag, update time and target branch.
fn take_shared(to: &mut PullRequestSummary, from: &PullRequestSummary) {
    to.state = from.state;
    to.title.clone_from(&from.title);
    to.is_draft = from.is_draft;
    to.updated_at = from.updated_at;
    to.target_branch.clone_from(&from.target_branch);
}

#[cfg(test)]
#[path = "list_feed_tests.rs"]
mod tests;
