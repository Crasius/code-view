//! The pull request lists' one store: every row, unit and list once, for every page.
//!
//! Why one store: a list used to be a private row copy inside a page, judged fresh by a stamp in
//! another structure and refreshed only while a frame drew it. Every way lists went wrong was a
//! seam between those copies: a page showed an answer its cache refused, two pages on one key
//! disagreed, a patch from another list hid a failure, a merge seen on the pull request page never
//! reached the list. Here a pull request is one row, a host listing is one unit, a page's list is
//! one entry, and pages only read views.
//!
//! The rules the store keeps:
//!
//! - **Row merge guard** (`rows/merge.rs`): an older observation never replaces a newer one, by
//!   the host's update time where both carry one and by the time it was asked for otherwise; what
//!   a unit says it reports stands as answered, an empty value included (the pending requests of
//!   GitHub's REST listing only where the row names another update time than the one a full
//!   reviewer report named the held reviewers for), and what it does not report stays (checks and
//!   line counts while the head is the same); a saved copy adopted at a start stands whole.
//! - **The user's writes** (`rows/overlays.rs`): they lie on top as overlays; no answer inside a
//!   write's window retires it, and past its expiry it ends only by an answer that can show what
//!   was written, when no unit lists its row any more, or by a reload by hand.
//! - **Row statuses** (`rows/status.rs`, shown by `rows/columns.rs`): a row's checks and votes as
//!   the app last read them are
//!   one state for every list, beside the row's copy and in memory only; an older ask never
//!   replaces a newer one, and one function decides what a list shows of the status and the
//!   listing (`columns`).
//! - **Membership** (`entry.rs`): a full answer replaces its unit's ids, a delta adds and updates.
//!   A view lists a row when a unit of its entry names it, the entry's [`Keep`] rule holds and the
//!   state filter lists the row's state now: a merge seen on the pull request page leaves every
//!   open list without a request.
//! - **Unit state** (`units.rs`): only a unit's own answer moves its time or clears its error; a
//!   failed unit keeps its ids, rows and time; a pending load is cleared only by a fetch started at
//!   or after it. Units an answer finds join every entry that names the unit that found them and
//!   belong to it there: its full answer replaces what it found, a delta adds, a failure keeps
//!   them, and they leave with it when a new recipe no longer reaches it (`entry.rs`).
//! - **List age** is the oldest answer among the entry's units; **list state** names what the
//!   owner can act on first.
//! - **Leases** (`leases.rs`): holders replace their whole lease set; units no lease reaches are
//!   never loaded and drop their rows from memory first (`state.rs`); a unit stays while a list
//!   names it. A write asks the units that list its row for a load sent after it.
//! - **Loads belong to the store**: an answer is merged whatever became of the page that wanted it.
//! - **Locking** (`store.rs`): rows are decoded and weighed before the lock; the lock covers the
//!   merge only, never an `await`, the disk, JSON or the clock; a view is an `Arc` swapped when it
//!   changed. Saving snapshots under the lock and encodes on the cold tier's writer thread
//!   (`persist.rs`); restoring is a blocking function for a background task.
//!
//! The policy (who loads when) and the engine (the loads themselves) read the store's facts and
//! merge into it; they live beside it.
//!
//! [`Keep`]: review_core::listing::Keep

pub mod engine;
mod entry;
mod leases;
mod persist;
pub mod policy;
mod rows;
mod state;
mod store;
mod units;

pub use engine::{Answers, Engine, Fetcher, Gates, JournalLine, Logged, Parts, Tick};
pub use entry::{ConnectionStamp, ListKey, ListState, ListView, UnitKey, UnitNote};
pub use leases::Lease;
pub use persist::{Restored, restore};
pub use policy::{Cause, ConnectionFacts, Decision, Presence, Reason, Refusal, Schedule};
pub use rows::{
    Apply, AskUnder, Checks, Columns, DetailBy, HeldStatus, Observation, Overlay, Source,
    StatusPart, Under, Via, WrittenPart, columns, detail_row, take_shared,
};
pub use store::{ListStore, Marks, Merged, UnitFacts, Unplanned};
pub use units::{Origin, Pending, UnitError, Want};

/// What the store's tests share: a store on a [`ManualClock`], one connection, lists and units
/// built in one line each.
///
/// [`ManualClock`]: cv_testkit::clock::ManualClock
#[cfg(test)]
pub(crate) mod fixture {
    use std::sync::Arc;
    use std::time::Duration;

    use cv_testkit::clock::ManualClock;
    use cv_testkit::samples;
    use review_core::http::Api;
    use review_core::listing::{
        AnswerKind, Keep, ListUnit, Listed, Rank, Reports, UnitId, UnitKind, UnitRows,
    };
    use review_core::{PullRequestScope, PullRequestSummary, StateFilter, WallTime};

    use super::{ConnectionStamp, ListKey, ListStore, ListView, UnitKey};
    use crate::route::PullRequestKey;

    pub(crate) const START: WallTime = WallTime::from_unix_millis(1_700_000_000_000);

    /// `seconds` after [`START`].
    pub(crate) fn at(seconds: u64) -> WallTime {
        START.plus(Duration::from_secs(seconds))
    }

    pub(crate) fn stamp() -> ConnectionStamp {
        ConnectionStamp::new("gh", "00ff")
    }

    pub(crate) fn store() -> (ListStore, ManualClock) {
        let clock = ManualClock::new(START);
        (ListStore::new(Arc::new(clock.clone())), clock)
    }

    /// The connection's list of everything in `state`.
    pub(crate) fn key(state: StateFilter) -> ListKey {
        ListKey { connection: stamp(), scope: PullRequestScope::Visible, state, repository: None }
    }

    pub(crate) fn unit(id: &str) -> ListUnit {
        ListUnit {
            id: UnitId::new(id),
            label: id.to_owned(),
            rank: Rank::Rest,
            api: Api::Rest,
            kind: UnitKind::Repository,
            repository: id.strip_prefix("repo:").map(str::to_owned),
            batch: 1,
            reports: Reports::NOTHING,
        }
    }

    /// Plans `units` for `key`, keeping every row, each unit with what its rows report.
    pub(crate) fn planned_reporting(store: &ListStore, key: &ListKey, units: &[(&str, Reports)]) {
        let units = units.iter().map(|&(id, reports)| ListUnit { reports, ..unit(id) }).collect();
        store.set_recipe(key, Listed { units, keep: Keep::All, awaits: Vec::new() });
    }

    pub(crate) fn unit_key(id: &str) -> UnitKey {
        UnitKey { connection: stamp(), unit: UnitId::new(id) }
    }

    /// Plans `units` for `key`, keeping every row.
    pub(crate) fn planned(store: &ListStore, key: &ListKey, units: &[&str]) {
        planned_keeping(store, key, units, Keep::All);
    }

    pub(crate) fn planned_keeping(store: &ListStore, key: &ListKey, units: &[&str], keep: Keep) {
        let units = units.iter().map(|id| unit(id)).collect();
        store.set_recipe(key, Listed { units, keep, awaits: Vec::new() });
    }

    /// Pull request `number` of `acme/app`, without an update time.
    pub(crate) fn row(number: u64) -> PullRequestSummary {
        samples::summary("acme/app", number)
    }

    /// `row`, updated on the host `minutes` after it was created.
    pub(crate) fn updated(row: PullRequestSummary, minutes: u64) -> PullRequestSummary {
        let at = row.created_at + Duration::from_secs(60 * minutes);
        PullRequestSummary { updated_at: Some(at), ..row }
    }

    pub(crate) fn pr(number: u64) -> PullRequestKey {
        PullRequestKey { connection_id: "gh".into(), repository_key: "acme/app".into(), number }
    }

    /// A full answer of `rows`.
    pub(crate) fn full(rows: Vec<PullRequestSummary>) -> UnitRows {
        UnitRows {
            rows,
            kind: AnswerKind::Full,
            truncated: None,
            page_size: None,
            found: Vec::new(),
            access: None,
            statuses: Vec::new(),
        }
    }

    /// The numbers of the rows `key`'s view shows.
    pub(crate) fn shown(store: &ListStore, key: &ListKey) -> Vec<u64> {
        let view: Arc<ListView> = store.view(key).expect("the list is planned");
        view.rows.iter().map(|row| row.number).collect()
    }
}
