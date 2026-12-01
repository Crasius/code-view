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
//!    the copy asked for later wins.
//! 4. A newer update time wins.
//!
//! A copy that wins keeps what its source does not report from the held one: the reviewers when
//! it names none, and the checks and line counts while the head is the same (a slim listing node
//! leaves them out).
//!
//! An overlay is a write of the user's that succeeded: it is applied to every observation until it
//! expires at the time the caller gave, or until an observation asked for after the write already
//! shows it, or until a reload by hand retires every overlay.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use review_core::{PullRequestSummary, WallTime};

use crate::route::PullRequestKey;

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

/// Every row the store holds, and the overlays on them.
#[derive(Default)]
pub(crate) struct Rows {
    records: HashMap<PullRequestKey, RowRecord>,
    overlays: Vec<Overlay>,
}

impl Rows {
    /// Takes `row`, asked for at `asked` and weighing `weight` bytes, in by the merge guard; true
    /// when the copy lists show changed.
    pub(crate) fn observe(
        &mut self,
        key: &PullRequestKey,
        row: PullRequestSummary,
        observation: Observation,
        weight: usize,
    ) -> bool {
        let Some(held) = self.records.get(key) else {
            let shown = Arc::new(self.overlaid(key, &row));
            let observed = Arc::new(row);
            let record = RowRecord { observed, shown, observation, weight };
            self.records.insert(key.clone(), record);
            return true;
        };
        if !takes_over(&row, observation.asked, &held.observed, held.observation.asked) {
            return false;
        }
        let row = with_unreported(row, &held.observed);
        let asked = observation.asked;
        self.overlays.retain(|overlay| {
            let is_confirmed = overlay.row == *key
                && asked > overlay.written
                && !(overlay.apply)(&mut row.clone());
            !is_confirmed
        });
        let shown = self.overlaid(key, &row);
        let Some(held) = self.records.get_mut(key) else {
            return false;
        };
        held.observed = Arc::new(row);
        held.observation = observation;
        held.weight = weight;
        replace_if_changed(&mut held.shown, shown)
    }

    /// Lays `overlay` on its row from now on; true when the shown copy changed.
    pub(crate) fn add_overlay(&mut self, overlay: Overlay) -> bool {
        let key = overlay.row.clone();
        self.overlays.push(overlay);
        self.reshow(&key)
    }

    /// Drops every overlay (a reload by hand: the rows take the host's word); true when a shown
    /// copy changed.
    pub(crate) fn retire_overlays(&mut self) -> bool {
        let keys: Vec<PullRequestKey> =
            self.overlays.drain(..).map(|overlay| overlay.row).collect();
        keys.iter().fold(false, |is_changed, key| self.reshow(key) | is_changed)
    }

    /// Drops the overlays that expired at `now`; true when a shown copy changed.
    pub(crate) fn expire(&mut self, now: WallTime) -> bool {
        if self.overlays.iter().all(|overlay| overlay.expires > now) {
            return false;
        }
        let (expired, active) =
            self.overlays.drain(..).partition(|overlay: &Overlay| overlay.expires <= now);
        self.overlays = active;
        expired.iter().fold(false, |is_changed, overlay| self.reshow(&overlay.row) | is_changed)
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
            .retain(|key, _| keep(key) || overlays.iter().any(|overlay| overlay.row == *key));
    }

    fn overlaid(&self, key: &PullRequestKey, row: &PullRequestSummary) -> PullRequestSummary {
        let mut row = row.clone();
        for overlay in self.overlays.iter().filter(|overlay| overlay.row == *key) {
            // A write that is already shown changes nothing; its answer is not needed here.
            let _shown_already = (overlay.apply)(&mut row);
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

/// Rules 2 to 4 of the module doc: whether `row`, asked for at `asked`, takes over from `held`.
fn takes_over(
    row: &PullRequestSummary,
    asked: WallTime,
    held: &PullRequestSummary,
    held_asked: WallTime,
) -> bool {
    match (row.updated_at, held.updated_at) {
        (Some(incoming), Some(kept)) if incoming != kept => incoming > kept,
        _ => asked >= held_asked,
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
