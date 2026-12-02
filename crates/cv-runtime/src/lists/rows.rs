//! The row table: one record per pull request, whatever listed it, and the user's writes on top.
//!
//! A record holds the copy last taken in (the observation), when the request that carried it was
//! sent and where it came from, and the copy every list shows: the observation with the active
//! write overlays applied. An observation takes over the record by the merge guard:
//!
//! 1. An unknown pull request is inserted.
//! 2. Where both copies carry the host's update time and the incoming one is older, its source
//!    lags (GitHub's search index trails its REST API): the held copy stays. The sighting still
//!    counts for membership; that is the unit's business, not the row's.
//! 3. Where both carry the same update time, or one carries none (Azure DevOps lists carry none),
//!    the copy asked for later wins. A held copy asked after now was asked before the wall clock
//!    was set back (D22): the incoming one wins, as its unit takes the answer.
//! 4. A newer update time wins.
//!
//! A copy that wins keeps what its source does not report from the held one: the reviewers when
//! it names none, and the checks and line counts while the head is the same (a slim listing node
//! leaves them out).
//!
//! An overlay is a write of the user's that succeeded: it is applied to every observation. No
//! observation inside its window retires it, not even one that shows the write: lists come from
//! endpoints that lag apart, and a later answer of another source that still lags would win by
//! rule 3 (rows without an update time) and put the old state back inside the window. Its expiry
//! (the time the caller gave) does not drop it on the clock alone, since the answer asked right
//! after the write may still lag and nothing asks again before the next interval: at the expiry
//! the units that list its row are asked once more, and the overlay ends when one of them takes an
//! answer asked at or after the expiry, at a reload by hand, or at [`OVERLAY_BOUND`] past the
//! expiry.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use review_core::{PullRequestSummary, WallTime};

use super::units::Want;
use crate::route::PullRequestKey;

/// How long an overlay past its expiry waits at most for an answer asked after it: our number.
/// Ten minutes leave a focused window several retries of a unit that fails, and keep a unit that
/// keeps failing, or a row no unit lists any more, from holding the write on its row for good.
pub(crate) const OVERLAY_BOUND: Duration = Duration::from_secs(600);

/// Where an observation of a row came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// A unit's answer.
    Listing,
    /// The pull request page's own detail.
    Detail,
}

/// What a row record knows about its observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Observation {
    /// When the request that carried the copy was sent.
    pub asked: WallTime,
    pub source: Source,
}

/// Applies a write to a row; true when it changed the row, false when the row shows it already.
pub type Apply = Arc<dyn Fn(&mut PullRequestSummary) -> bool + Send + Sync>;

/// A write of the user's on one row, applied on top of every observation of it.
#[derive(Clone)]
pub struct Overlay {
    pub row: PullRequestKey,
    pub apply: Apply,
    /// When the write succeeded.
    pub written: WallTime,
    /// When it stops being applied (`cv_services::writes::SETTLE_WINDOW` after `written`).
    pub expires: WallTime,
}

impl fmt::Debug for Overlay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Overlay")
            .field("row", &self.row)
            .field("written", &self.written)
            .field("expires", &self.expires)
            .finish_non_exhaustive()
    }
}

struct RowRecord {
    observed: Arc<PullRequestSummary>,
    shown: Arc<PullRequestSummary>,
    observation: Observation,
    /// The bytes of the observed copy, weighed by the caller before the lock.
    weight: usize,
}

/// An overlay as the row table holds it.
struct Laid {
    overlay: Overlay,
    /// What asks for the units that list its row, again at its expiry.
    want: Want,
    /// The expiry passed and its units were asked once more.
    is_asked_again: bool,
}

/// A row whose overlay reached its expiry: its units are asked once more with `want`, for a load
/// sent at or after `at`.
pub(crate) struct AskAgain {
    pub(crate) row: PullRequestKey,
    pub(crate) want: Want,
    pub(crate) at: WallTime,
}

/// Every row the store holds, and the overlays on them.
#[derive(Default)]
pub(crate) struct Rows {
    records: HashMap<PullRequestKey, RowRecord>,
    overlays: Vec<Laid>,
}

impl Rows {
    /// Takes `row`, asked for at `asked` and weighing `weight` bytes, in by the merge guard at
    /// `now`; true when the copy lists show changed.
    pub(crate) fn observe(
        &mut self,
        key: &PullRequestKey,
        row: PullRequestSummary,
        observation: Observation,
        weight: usize,
        now: WallTime,
    ) -> bool {
        let Some(held) = self.records.get(key) else {
            let shown = Arc::new(self.overlaid(key, &row));
            let observed = Arc::new(row);
            let record = RowRecord { observed, shown, observation, weight };
            self.records.insert(key.clone(), record);
            return true;
        };
        let held_asked = held.observation.asked;
        if !takes_over(&row, observation.asked, &held.observed, held_asked, now) {
            return false;
        }
        let row = with_unreported(row, &held.observed);
        let shown = self.overlaid(key, &row);
        let Some(held) = self.records.get_mut(key) else {
            return false;
        };
        held.observed = Arc::new(row);
        held.observation = observation;
        held.weight = weight;
        replace_if_changed(&mut held.shown, shown)
    }

    /// Lays `overlay` on its row from now on; `want` asks its units again at its expiry. True when
    /// the shown copy changed.
    pub(crate) fn add_overlay(&mut self, overlay: Overlay, want: Want) -> bool {
        let key = overlay.row.clone();
        self.overlays.push(Laid { overlay, want, is_asked_again: false });
        self.reshow(&key)
    }

    /// Drops every overlay (a reload by hand: the rows take the host's word); true when a shown
    /// copy changed.
    pub(crate) fn retire_overlays(&mut self) -> bool {
        let keys: Vec<PullRequestKey> =
            self.overlays.drain(..).map(|laid| laid.overlay.row).collect();
        keys.iter().fold(false, |is_changed, key| self.reshow(key) | is_changed)
    }

    /// At `now`: the overlays that reached their expiry ask their units once more (returned), and
    /// those past [`OVERLAY_BOUND`] after it are dropped; true when a shown copy changed.
    pub(crate) fn expire(&mut self, now: WallTime) -> (bool, Vec<AskAgain>) {
        let mut asks = Vec::new();
        for laid in self.overlays.iter_mut().filter(|laid| laid.overlay.expires <= now) {
            if !laid.is_asked_again {
                laid.is_asked_again = true;
                let at = laid.overlay.expires;
                asks.push(AskAgain { row: laid.overlay.row.clone(), want: laid.want, at });
            }
        }
        let is_over = |laid: &Laid| laid.overlay.expires.plus(OVERLAY_BOUND) <= now;
        (self.drop_overlays(is_over), asks)
    }

    /// A unit's answer asked at `asked` listed the rows `listed` names, or did before: the overlays
    /// on them that expired at or before `asked` end. True when a shown copy changed.
    pub(crate) fn settle(
        &mut self,
        asked: WallTime,
        listed: impl Fn(&PullRequestKey) -> bool,
    ) -> bool {
        self.drop_overlays(|laid| laid.overlay.expires <= asked && listed(&laid.overlay.row))
    }

    /// Drops the overlays `ends` picks; true when a shown copy changed.
    fn drop_overlays(&mut self, ends: impl Fn(&Laid) -> bool) -> bool {
        if !self.overlays.iter().any(&ends) {
            return false;
        }
        let (ended, active): (Vec<Laid>, Vec<Laid>) = self.overlays.drain(..).partition(ends);
        self.overlays = active;
        ended.iter().fold(false, |is_changed, laid| self.reshow(&laid.overlay.row) | is_changed)
    }

    /// The copy lists show.
    pub(crate) fn shown(&self, key: &PullRequestKey) -> Option<&Arc<PullRequestSummary>> {
        self.records.get(key).map(|record| &record.shown)
    }

    /// The copy as its last observation had it, without overlays: what is saved to disk.
    pub(crate) fn observed(&self, key: &PullRequestKey) -> Option<&Arc<PullRequestSummary>> {
        self.records.get(key).map(|record| &record.observed)
    }

    pub(crate) fn observation(&self, key: &PullRequestKey) -> Option<Observation> {
        self.records.get(key).map(|record| record.observation)
    }

    /// The bytes of the copy held for `key`.
    pub(crate) fn weight(&self, key: &PullRequestKey) -> Option<usize> {
        self.records.get(key).map(|record| record.weight)
    }

    /// Every row with its key, in no particular order.
    pub(crate) fn iter(
        &self,
    ) -> impl Iterator<Item = (&PullRequestKey, &Arc<PullRequestSummary>)> + '_ {
        self.records.iter().map(|(key, record)| (key, &record.shown))
    }

    /// Keeps the rows `keep` names and those an overlay is still waiting for.
    pub(crate) fn retain(&mut self, keep: impl Fn(&PullRequestKey) -> bool) {
        let overlays = &self.overlays;
        self.records
            .retain(|key, _| keep(key) || overlays.iter().any(|laid| laid.overlay.row == *key));
    }

    fn overlaid(&self, key: &PullRequestKey, row: &PullRequestSummary) -> PullRequestSummary {
        let mut row = row.clone();
        for laid in self.overlays.iter().filter(|laid| laid.overlay.row == *key) {
            // A write that is already shown changes nothing; its answer is not needed here.
            let _shown_already = (laid.overlay.apply)(&mut row);
        }
        row
    }

    fn reshow(&mut self, key: &PullRequestKey) -> bool {
        let Some(observed) = self.records.get(key).map(|record| record.observed.clone()) else {
            return false;
        };
        let shown = self.overlaid(key, &observed);
        self.records.get_mut(key).is_some_and(|held| replace_if_changed(&mut held.shown, shown))
    }
}

/// Rules 2 to 4 of the module doc: whether `row`, asked for at `asked`, takes over from `held`
/// at `now`. A held copy asked after `now` was asked before the wall clock was set back: the
/// incoming one is the newer.
fn takes_over(
    row: &PullRequestSummary,
    asked: WallTime,
    held: &PullRequestSummary,
    held_asked: WallTime,
    now: WallTime,
) -> bool {
    match (row.updated_at, held.updated_at) {
        (Some(incoming), Some(kept)) if incoming != kept => incoming > kept,
        _ => asked >= held_asked || held_asked > now,
    }
}

/// `row` with what its source does not report kept from `held`: the reviewers when it names none,
/// the checks and line counts while the head is the same, the commits it does not name.
fn with_unreported(mut row: PullRequestSummary, held: &PullRequestSummary) -> PullRequestSummary {
    if row.reviewers.is_empty() {
        row.reviewers.clone_from(&held.reviewers);
    }
    let head = row.head_sha.as_ref().or(held.head_sha.as_ref());
    if head == held.head_sha.as_ref() {
        row.checks = row.checks.or(held.checks);
        row.diff_stat = row.diff_stat.or(held.diff_stat);
    }
    if row.head_sha.is_none() {
        row.head_sha.clone_from(&held.head_sha);
    }
    if row.target_sha.is_none() {
        row.target_sha.clone_from(&held.target_sha);
    }
    row
}

/// Swaps `shown` for `row` when they differ, so a row that did not change keeps its `Arc` and
/// every view that holds it stays the same; true when it changed.
fn replace_if_changed(shown: &mut Arc<PullRequestSummary>, row: PullRequestSummary) -> bool {
    if **shown == row {
        return false;
    }
    *shown = Arc::new(row);
    true
}

#[cfg(test)]
#[path = "rows_tests.rs"]
mod tests;
