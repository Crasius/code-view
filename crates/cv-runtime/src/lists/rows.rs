//! The row table: one record per pull request, whatever listed it, and the user's writes on top.
//!
//! A record holds the copy last taken in (the observation), when the request that carried it was
//! sent and where it came from, and the copy every list shows: the observation with the user's
//! writes that succeeded laid over it until they end (`overlays.rs`). An observation takes over
//! the record by the merge guard; what a copy that wins keeps of the held one depends on where it
//! came from (`merge.rs` states the rules and why).
//!
//! Beside its copies a record holds the row's status, its checks and votes as the app last read
//! them (`status.rs`), with the ask times of the last takeovers that reported the checks and the
//! votes. A status asked earlier never replaces one asked later (`merge.rs`, rule 3); a requested
//! status of another head than the row's goes, at its answer or at the takeover that names the new
//! head, and a listed one with a copy that proves another commit; a status of a row the table does
//! not hold is not kept, and a row that leaves takes its status with it. A status a listing
//! brought travels in its row's copy ([`Incoming::Listed`]) and is learned with it under the
//! unit's ask time (`status.rs`); the record's status and its listing times are a sub-type of
//! their own there (`StatusRecord`). The overlays lie on the status's reviewers as they lie on the
//! copy's. A status is held in memory only, and a unit's bytes take it in at the unit's next own
//! answer, so they can lag the statuses until then.

use std::collections::HashMap;
use std::sync::Arc;

use review_core::{PullRequestSummary, Timestamp, WallTime};

pub use self::columns::{Checks, Columns, columns};
pub use self::merge::{DetailBy, Observation, Source, detail_row, take_shared};
pub(crate) use self::merge::{Guard, Incoming, Saved, Taken, is_shared_moved};
use self::merge::{detail_over, guard, listing_over};
pub use self::overlays::{Apply, Overlay, WrittenPart};
pub(crate) use self::overlays::{AskAgain, OVERLAY_BOUND};
use self::overlays::{Laid, Overlays, Takeover};
pub(crate) use self::status::Brought;
pub use self::status::{AskUnder, HeldStatus, StatusPart, Under, Via};
use self::status::{ListedOver, RequestedOver, StatusRecord, with_reviewers};
use super::units::Want;
use crate::route::PullRequestKey;

mod columns;
mod merge;
mod overlays;
mod status;

struct RowRecord {
    observed: Arc<PullRequestSummary>,
    shown: Arc<PullRequestSummary>,
    observation: Observation,
    /// The update time a full reviewer report named the observed copy's reviewers for
    /// (`merge.rs`); `None` while no such report named them for any.
    named_for: Option<Timestamp>,
    /// The bytes of the observed copy, weighed by the caller before the lock.
    weight: usize,
    /// The row's checks and votes, with the ask times of the takeovers that reported them.
    status: StatusRecord,
}

/// Every row the store holds, and the overlays on them.
#[derive(Default)]
pub(crate) struct Rows {
    records: HashMap<PullRequestKey, RowRecord>,
    overlays: Overlays,
    /// Moves with every status stored or confirmed ([`Self::learn_status`], `learn_listed`).
    status_rev: u64,
}

impl Rows {
    /// Takes `incoming`, asked for at `asked` and weighing `weight` bytes, in by the merge guard
    /// at `now`, and then the status a listing's copy brought (`rows/status.rs`). A copy the guard
    /// refuses changes nothing, its reviewers' time included; one it finds behind the held copy
    /// brings no status, one refused by its ask order alone still does.
    pub(crate) fn observe(
        &mut self,
        key: &PullRequestKey,
        incoming: Incoming,
        asked: WallTime,
        weight: usize,
        now: WallTime,
    ) -> Taken {
        let (row, named_for, source, brought) = incoming.into_parts();
        let observation = Observation { asked, source };
        let Some(held) = self.records.get(key) else {
            let shown = Arc::new(self.overlaid(key, &row));
            let observed = Arc::new(row);
            let mut status = StatusRecord::default();
            status.took(source, asked);
            let record = RowRecord { observed, shown, observation, named_for, weight, status };
            self.records.insert(key.clone(), record);
            self.learn_listed(key, brought, now);
            return Taken { guard: Guard::Took, is_shown: true, is_saved: true };
        };
        let held_asked = held.observation.asked;
        let (row, named_for) = match source {
            Source::Listing(reports) => {
                listing_over(row, named_for, &held.observed, held.named_for, reports)
            }
            Source::Detail(_) => (detail_over(&row, &held.observed), held.named_for),
            // The table's own merged copy of its time stands whole (`merge.rs`).
            Source::Saved => (row, named_for),
        };
        let verdict = guard(&row, asked, &held.observed, held_asked, now);
        if verdict != Guard::Took {
            // A copy refused by its ask order alone still brings its status; one that names the
            // reviewers is what the approvals column reads from now on, asked with the copy, so it
            // ends the vote and reviewer writes that expired by then and that the copy's update
            // time lies past (`overlays.rs`, rule 2).
            if verdict == Guard::AskedEarlier && self.learn_listed(key, brought, now) {
                let ended = self.overlays.end_by_status(key, asked, row.updated_at);
                let is_shown = ended && self.reshow(key);
                return Taken { guard: verdict, is_shown, is_saved: false };
            }
            return Taken::refused(verdict);
        }
        // Only a copy that took the record over can show a write (`overlays.rs`, rule 1). The
        // approvals column reads the status that names reviewers after this answer: the one it
        // brought, where that names them, otherwise the held one.
        let is_ended = match source {
            Source::Listing(reports) => {
                let brought_asked =
                    brought.as_ref().filter(|b| b.part.names_reviewers()).map(|_| asked);
                let reviewers_asked = brought_asked.or_else(|| held.status.reviewers_asked());
                let updated_at = row.updated_at;
                let copy = Takeover { asked, reports, updated_at, reviewers_asked };
                self.overlays.end_by_copy(key, &copy)
            }
            Source::Detail(_) | Source::Saved => false,
        };
        let shown = self.overlaid(key, &row);
        let Some(held) = self.records.get_mut(key) else {
            return Taken::refused(verdict);
        };
        // A status leaves with another commit (`rows/status.rs`); read before the copy moves.
        held.status.leave_with_commit(&row, &held.observed);
        // The file saves the observed copy: a change an overlay masks is still one to save.
        let is_observed_moved = *held.observed != row;
        held.observed = Arc::new(row);
        let is_named_moved = held.named_for != named_for;
        held.named_for = named_for;
        // A detail's copy is the held one with a few fields changed: it weighs what the held copy
        // weighed, not what the caller weighed of the detail's stripped row.
        if !matches!(source, Source::Detail(_)) {
            held.weight = weight;
        }
        held.observation = observation;
        held.status.took(source, asked);
        let is_shown = replace_if_changed(&mut held.shown, shown);
        self.learn_listed(key, brought, now);
        // An ended write leaves the status's reviewers too.
        let is_shown = (is_ended && self.reshow(key)) | is_shown;
        let is_saved = is_observed_moved || is_named_moved;
        Taken { guard: Guard::Took, is_shown, is_saved }
    }

    /// The pull request page opened over the detail the read-ahead read last of `key` and asked
    /// none of its own (`merge.rs`): the row's last copy becomes the page's, so lists count it as
    /// seen. True when it did; a row whose last copy came from elsewhere stays as it is, also one a
    /// listing took over since the read-ahead, so its mark stays although the page showed it.
    pub(crate) fn seen_on_page(&mut self, key: &PullRequestKey) -> bool {
        let Some(record) = self.records.get_mut(key) else {
            return false;
        };
        if record.observation.source != Source::Detail(DetailBy::ReadAhead) {
            return false;
        }
        record.observation.source = Source::Detail(DetailBy::Page);
        true
    }

    /// Takes in the requested status `part`, weighing `weight` bytes, for the row of `key` at `now`
    /// (module doc): nothing for a row the table does not hold, for a status asked under another
    /// head than the row's, or over a held status asked later. Touches neither copy nor the
    /// observation. Stored, it keeps the held status's `landed` where that lies at or after its own
    /// ask: a listing that landed while the request flew confirms it (`rows/status.rs`). One that
    /// names reviewers ends the vote and reviewer writes on the row that expired by its ask
    /// (`overlays.rs`, rule 2), also when refused by its ask order alone while the held status,
    /// asked later still, names reviewers: the approvals column reads that one. Over a listed one
    /// it ends them only once the row's copy passed the update time they were laid over. True when
    /// the copy lists show changed by that.
    pub(crate) fn learn_status(
        &mut self,
        key: &PullRequestKey,
        part: Arc<StatusPart>,
        weight: usize,
        now: WallTime,
    ) -> bool {
        let Some(record) = self.records.get(key) else {
            return false;
        };
        let names_reviewers = part.names_reviewers();
        let laid_over = record.status.listed_copy_time(record.observed.updated_at);
        let landed = record.status.landed().filter(|landed| *landed >= part.asked);
        match record.status.requested_over(&part, record.observed.head_sha.as_deref(), now) {
            RequestedOver::Replaces => {}
            RequestedOver::OtherHead => return false,
            RequestedOver::AskedEarlier => {
                let is_held_shown = record.status.reviewers_asked().is_some();
                let is_ended = names_reviewers
                    && is_held_shown
                    && self.overlays.end_by_status(key, part.asked, laid_over);
                return is_ended && self.reshow(key);
            }
        }
        let is_ended = names_reviewers && self.overlays.end_by_status(key, part.asked, laid_over);
        let Some(record) = self.records.get(key) else {
            return false;
        };
        let shown = self.status_shown(key, &record.observed, &part);
        let Some(record) = self.records.get_mut(key) else {
            return false;
        };
        record.status.store(part, shown, weight, landed);
        self.status_rev += 1;
        is_ended && self.reshow(key)
    }

    /// Takes in the status a listing `brought` for the row of `key` at `now` (`rows/status.rs`,
    /// the module doc's four cases): stored over none or one asked earlier, with the held one's
    /// required flags; a held status asked later is confirmed. Called by [`Self::observe`] after
    /// the row's own copy was taken in, unless the guard found that copy behind the held one. True
    /// when it stored a status that names the row's reviewers.
    fn learn_listed(
        &mut self,
        key: &PullRequestKey,
        brought: Option<Brought>,
        now: WallTime,
    ) -> bool {
        let (Some(Brought { part, weight }), Some(record)) = (brought, self.records.get_mut(key))
        else {
            return false;
        };
        let part = match record.status.listed_over(part, now) {
            ListedOver::Replaces(part) => Arc::new(part),
            ListedOver::Confirmed => {
                self.status_rev += 1;
                return false;
            }
        };
        let names_reviewers = part.names_reviewers();
        let observed = Arc::clone(&record.observed);
        let shown = self.status_shown(key, &observed, &part);
        let Some(record) = self.records.get_mut(key) else {
            return false;
        };
        record.status.store(part, shown, weight, Some(now));
        self.status_rev += 1;
        names_reviewers
    }

    /// The status of `key` as lists show it, with the ask times of the takeovers that reported the
    /// checks and the votes.
    pub(crate) fn status(&self, key: &PullRequestKey) -> Option<HeldStatus> {
        self.records.get(key)?.status.held(|| self.overlays.awaits(key))
    }

    /// What a status request for `key` leaves under; `None` for a row the table does not hold.
    pub(crate) fn status_ask(&self, key: &PullRequestKey) -> Option<AskUnder> {
        let record = self.records.get(key)?;
        Some(AskUnder { held_asked: record.status.asked(), head: record.observed.head_sha.clone() })
    }

    /// A count that moves with every status stored or confirmed.
    pub(crate) fn status_rev(&self) -> u64 {
        self.status_rev
    }

    /// Lays `overlay` on its row from now on; `want` asks its units again at its expiry. True when
    /// the shown copy changed.
    pub(crate) fn add_overlay(&mut self, overlay: Overlay, want: Want) -> bool {
        let key = overlay.row.clone();
        // A copy asked after the write may show it: its time proves nothing (`overlays.rs`, rule 1).
        let before = self
            .records
            .get(&key)
            .filter(|record| record.observation.asked < overlay.written)
            .and_then(|record| record.observed.updated_at);
        self.overlays.push(overlay, want, before);
        self.reshow(&key)
    }

    /// Drops every overlay (a reload by hand: the rows take the host's word); true when a shown
    /// copy changed.
    pub(crate) fn retire_overlays(&mut self) -> bool {
        let keys = self.overlays.drain();
        keys.iter().fold(false, |is_changed, key| self.reshow(key) | is_changed)
    }

    /// At `now`: the overlays that reached their expiry ask their units once more (returned), and
    /// those past [`OVERLAY_BOUND`] after it are dropped; true when one was.
    pub(crate) fn expire(&mut self, now: WallTime) -> (bool, Vec<AskAgain>) {
        let asks = self.overlays.asks_at(now);
        let is_over = |laid: &Laid| laid.overlay.expires.plus(OVERLAY_BOUND) <= now;
        (self.drop_overlays(is_over), asks)
    }

    /// An overlay lies on a row past its expiry at `now`.
    pub(crate) fn has_expired(&self, now: WallTime) -> bool {
        self.overlays.has_expired(now)
    }

    /// The overlays past their expiry at `now` whose row no unit lists any more (`is_listed`) end
    /// (`overlays.rs`, rule 3). True when one did.
    pub(crate) fn end_unlisted(
        &mut self,
        now: WallTime,
        is_listed: impl Fn(&PullRequestKey) -> bool,
    ) -> bool {
        self.drop_overlays(|laid| laid.overlay.expires <= now && !is_listed(&laid.overlay.row))
    }

    /// Drops the overlays `ends` picks and reshows their rows; true when one was dropped.
    fn drop_overlays(&mut self, ends: impl Fn(&Laid) -> bool) -> bool {
        let ended = self.overlays.take(ends);
        for key in &ended {
            self.reshow(key);
        }
        !ended.is_empty()
    }

    /// The copy lists show.
    pub(crate) fn shown(&self, key: &PullRequestKey) -> Option<&Arc<PullRequestSummary>> {
        self.records.get(key).map(|record| &record.shown)
    }

    /// The copy as its last observation had it, without overlays.
    pub(crate) fn observed(&self, key: &PullRequestKey) -> Option<&Arc<PullRequestSummary>> {
        self.records.get(key).map(|record| &record.observed)
    }

    /// What a unit file saves of the row: the observed copy (shared, not copied) with the time its
    /// reviewers were named for.
    pub(crate) fn saved(&self, key: &PullRequestKey) -> Option<Saved> {
        let record = self.records.get(key)?;
        Some(Saved { row: Arc::clone(&record.observed), named_for: record.named_for })
    }

    pub(crate) fn observation(&self, key: &PullRequestKey) -> Option<Observation> {
        self.records.get(key).map(|record| record.observation)
    }

    /// The bytes of the copy held for `key`, its status included.
    pub(crate) fn weight(&self, key: &PullRequestKey) -> Option<usize> {
        self.records.get(key).map(|record| record.weight + record.status.weight())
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
        self.records.retain(|key, _| keep(key) || overlays.is_on(key));
    }

    fn overlaid(&self, key: &PullRequestKey, row: &PullRequestSummary) -> PullRequestSummary {
        self.overlays.applied(key, row)
    }

    /// `answered`'s reviewers with the overlays of `key` on them, `observed` the row's copy they
    /// apply to: the same `Arc` when the row has no overlay, the status names no reviewers, or the
    /// overlays change nothing.
    fn status_shown(
        &self,
        key: &PullRequestKey,
        observed: &PullRequestSummary,
        answered: &Arc<StatusPart>,
    ) -> Arc<StatusPart> {
        let reviewers = answered.status.as_ref().and_then(|status| status.reviewers.as_ref());
        let is_overlaid = self.overlays.is_on(key);
        let Some(reviewers) = reviewers.filter(|_| is_overlaid) else {
            return Arc::clone(answered);
        };
        let row = PullRequestSummary { reviewers: reviewers.clone(), ..observed.clone() };
        with_reviewers(answered, self.overlaid(key, &row).reviewers)
    }

    /// Lays the overlays of `key` on its copy and its status again; true when what lists show
    /// changed.
    fn reshow(&mut self, key: &PullRequestKey) -> bool {
        let Some(record) = self.records.get(key) else {
            return false;
        };
        let observed = Arc::clone(&record.observed);
        let status = record.status.answered().map(Arc::clone);
        let shown = self.overlaid(key, &observed);
        let status_shown = status.map(|answered| self.status_shown(key, &observed, &answered));
        let Some(held) = self.records.get_mut(key) else {
            return false;
        };
        let is_status_moved = status_shown.is_some_and(|shown| held.status.reshow(shown));
        replace_if_changed(&mut held.shown, shown) | is_status_moved
    }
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
