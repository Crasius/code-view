//! What the pull request page and the lists tell each other: a pull request is one row in the
//! lists' row table (`Services::lists`), whichever of them read it last.
//!
//! - **The page feeds the lists.** Every detail that answers reaches the row table with the wall
//!   time it was asked for (`Lists::learn_detail`). It changes only rows the table holds, which
//!   are the rows a unit names and the rows a write of the user's still waits on, and of them only
//!   what a detail owns: state, title, draft flag, update time, target branch and the commits;
//!   author, labels, votes, checks and line counts stay the listing's, the checks and line counts
//!   until the detail names another head than the held one and the held copy is older
//!   (`cv_runtime::lists`, the module doc of `rows/merge.rs`). Any other pull request is not stored:
//!   the page keeps its own detail. The table's merge guard decides whether it wins, never this
//!   module, so a merge seen on the page leaves
//!   the open lists without a request, and a listing that lags behind the page does not list the
//!   pull request open again. The detail goes as the host answered it, stripped by the one
//!   function the list's read-ahead uses too (`cv_runtime::lists::detail_row`): the table lays the
//!   user's own writes over every row itself. The page's reads count as seen by the user
//!   (`DetailBy::Page`); those of the read-ahead, of a line count and of a link's access check do
//!   not. A page that opens
//!   over a fresh detail of theirs asks none, and tells the lists the page showed its row
//!   (`Lists::seen_on_page`), so a mark on it goes on Back as after a read of the page's own.
//!   Every detail that lands is fed: the page's (here), the read-ahead's, a line count's and a
//!   browser link's access check (`links::link_access` in `cv-shell`), each as it lands, so a
//!   page that opens over one of theirs finds the lists showing what it shows.
//! - **The lists feed the page.** A page opens over the row the table holds. Without a cached
//!   detail its header paints that row until the detail answers. Over a cached detail the host
//!   updated since (both carry the host's update time), the fields a listing and a detail share
//!   (`take_shared`: state, title, draft flag, update time, target branch) paint the header
//!   until the detail answers, and the detail is asked for again however young it is. The row
//!   is read from the table, not handed over by the list that opened the page: every list, the
//!   title bar's search and a link show the same row.

use cv_runtime::lists::{DetailBy, detail_row, take_shared};
use cv_runtime::load::Live;
use cv_runtime::route::PullRequestKey;
use cv_services::Services;
use review_core::{PullRequestDetail, PullRequestSummary, WallTime};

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
    services.lists.learn_detail(key, detail_row(detail), DetailBy::Page, asked);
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

#[cfg(test)]
#[path = "list_feed_tests.rs"]
mod tests;
