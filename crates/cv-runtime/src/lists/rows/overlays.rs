//! The user's writes on the rows: an overlay is a write of the user's that succeeded, applied to
//! every observation of its row.
//!
//! No observation inside its window retires it, not even one that shows the write: lists come from
//! endpoints that lag apart, and a later answer of another source that still lags would win by
//! rule 3 of the merge guard (rows without an update time; the module doc of `merge.rs`) and put the
//! old state back inside the window. Its expiry (the time the caller gave) does not drop it on the
//! clock alone, since the answer asked right after the write may still lag and nothing asks again
//! before the next interval: at the expiry the units that list its row are asked once more.
//!
//! An overlay names what of the row it wrote ([`WrittenPart`]), and past its expiry it ends only by
//! an answer that can show that part:
//!
//! 1. A listing's copy, when it was asked at or after the expiry, took the record over (the guard's
//!    [`Guard::Took`]: a copy refused by its ask order or behind the held one shows nothing new), its
//!    unit's report carries the part ([`WrittenPart::is_carried_by`]), and, where the copy and the
//!    copy held when the write was laid ([`Laid`]'s `before`) both name an update time, the copy's is
//!    later: a search index that still answers the state before the write can take the record over
//!    by its ask order at the same update time. For a vote or a reviewer write the status that
//!    names reviewers after the answer was not asked before the expiry: the approvals column reads
//!    that status (`rows/columns.rs`, rule 4), so the write would vanish from it until a new status
//!    came. That status is the one the answer brought where it names reviewers (GitHub's full
//!    search node), asked with the copy, otherwise the one the row holds.
//! 2. A status that names reviewers, asked at or after the expiry, ends the vote and reviewer
//!    writes of its row when the approvals column reads it after the answer: a requested one
//!    stored (`Rows::learn_status`), and a listed one stored although the guard refused its copy
//!    by its ask order alone (`Rows::observe`) when, as in rule 1, that copy's update time is later
//!    than the one the write was laid over: a lagging index node at the old time names the old
//!    reviewers, whichever copy landed first. A requested one refused only because the held
//!    status was asked later still ends them too when the held one names reviewers: the column
//!    reads that one, asked later still. Where the held status came by a listing (a full search
//!    brings the row's status), a requested one, stored or refused, ends them only once the row's
//!    copy passed the update time the write was laid over, as in rule 1: a listing that still
//!    answers the state before the write ends nothing, whichever answer lands first, and the write
//!    stays on whichever status the column reads until a copy at a later update time takes over
//!    or [`OVERLAY_BOUND`]. Where the held status was requested, or the row holds none (GitLab,
//!    Azure DevOps, rows only a REST or slim unit lists), a requested one ends them as it comes. A
//!    listed status whose copy took over ends nothing by itself: the copy does, by rule 1. Left:
//!    a row whose status once came by a listing and whose listing no longer brings it keeps the
//!    write while no copy passes that update time, until a requested status lands over a
//!    requested one or the bound ends it.
//! 3. No unit lists the row any more: checked at the expiry and after each unit answer while an
//!    overlay past its expiry exists. A row that left one unit does not end it: a merge stays merged
//!    on the list whose unit has not answered.
//! 4. A reload by hand, and [`OVERLAY_BOUND`] past the expiry.
//!
//! An overlay that ends by rule 3 or by the bound takes its row with it when no unit lists the row
//! (`State::expire`, under the same lock): the record was kept only for the overlay.
//!
//! | Part | full search, Azure DevOps (`WithVotes`) | REST (`Requested`) | GitLab (`Asked`) | slim, nothing (`Unreported`) | detail |
//! |---|---|---|---|---|---|
//! | [`WrittenPart::Row`] | ends | ends | ends | ends | no |
//! | [`WrittenPart::Vote`] | ends | no | no | no | no |
//! | [`WrittenPart::Reviewers`] | ends | ends | ends | no | no |
//!
//! What bounds an overlay's life beyond these: rows off screen, a write whose host does not move
//! the update time \[untested on the hosts\] and a write the host refused silently end at
//! [`OVERLAY_BOUND`]. A vote or reviewer write on a row on screen asks the row's status once at its
//! expiry (`HeldStatus::awaits`), so rule 2 can end it without a second listing.
//!
//! [`Guard::Took`]: super::Guard::Took

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use review_core::listing::{Reports, ReviewerReport};
use review_core::{PullRequestSummary, Timestamp, WallTime};

use super::super::units::Want;
use crate::route::PullRequestKey;

/// How long an overlay past its expiry waits at most for an answer that can carry it: our number.
/// Ten minutes leave a focused window several retries of a unit that fails, and keep a unit that
/// keeps failing, or a write the host refused silently, from holding the write on its row for good.
pub(crate) const OVERLAY_BOUND: Duration = Duration::from_secs(600);

/// Applies a write to a row; true when it changed the row, false when the row shows it already.
pub type Apply = Arc<dyn Fn(&mut PullRequestSummary) -> bool + Send + Sync>;

/// What of a row a write changes, and so which answers can show it (module doc).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WrittenPart {
    /// The state, the draft flag or the labels; also a thread's status and the auto-complete,
    /// which change nothing on a row.
    Row,
    /// The signed-in user's vote.
    Vote,
    /// A reviewer added or removed.
    Reviewers,
}

impl WrittenPart {
    /// A listing whose unit `reports` this can show the part (module doc, the table).
    pub(crate) fn is_carried_by(self, reports: Reports) -> bool {
        match self {
            WrittenPart::Row => true,
            WrittenPart::Vote => reports.reviewers == ReviewerReport::WithVotes,
            WrittenPart::Reviewers => reports.reviewers != ReviewerReport::Unreported,
        }
    }

    /// The part lies on the reviewers, which a row's status names too.
    fn is_on_reviewers(self) -> bool {
        matches!(self, WrittenPart::Vote | WrittenPart::Reviewers)
    }
}

/// A write of the user's on one row, applied on top of every observation of it.
#[derive(Clone)]
pub struct Overlay {
    pub row: PullRequestKey,
    pub apply: Apply,
    /// What of the row it changes.
    pub part: WrittenPart,
    /// When the write succeeded.
    pub written: WallTime,
    /// When it stops being applied (`cv_services::writes::SETTLE_WINDOW` after `written`).
    pub expires: WallTime,
}

impl fmt::Debug for Overlay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Overlay")
            .field("row", &self.row)
            .field("part", &self.part)
            .field("written", &self.written)
            .field("expires", &self.expires)
            .finish_non_exhaustive()
    }
}

/// An overlay as the row table holds it.
pub(super) struct Laid {
    pub(super) overlay: Overlay,
    /// What asks for the units that list its row, again at its expiry.
    want: Want,
    /// The expiry passed and its units were asked once more.
    is_asked_again: bool,
    /// The observed copy's update time when the overlay was laid, where that copy was asked before
    /// the write; `None` otherwise (module doc, rule 1).
    before: Option<Timestamp>,
}

impl Laid {
    /// A copy at `updated_at` lies past the copy this overlay was laid over: true unless both name
    /// an update time and the copy's is no later (module doc, rules 1 and 2).
    fn is_passed_by(&self, updated_at: Option<Timestamp>) -> bool {
        match (self.before, updated_at) {
            (Some(before), Some(updated)) => updated > before,
            _ => true,
        }
    }
}

/// A row whose overlay reached its expiry: its units are asked once more with `want`, for a load
/// sent at or after `at`.
pub(crate) struct AskAgain {
    pub(crate) row: PullRequestKey,
    pub(crate) want: Want,
    pub(crate) at: WallTime,
}

/// A listing's copy of a row that took the record over, as rule 1 of the module doc reads it.
pub(super) struct Takeover {
    /// When its request left.
    pub(super) asked: WallTime,
    /// What its unit's rows report.
    pub(super) reports: Reports,
    pub(super) updated_at: Option<Timestamp>,
    /// When the status that names the row's reviewers after this answer was asked (module doc,
    /// rule 1).
    pub(super) reviewers_asked: Option<WallTime>,
}

/// The overlays the row table holds (module doc).
#[derive(Default)]
pub(super) struct Overlays {
    laid: Vec<Laid>,
}

impl Overlays {
    /// Lays `overlay` from now on; `want` asks its units again at its expiry; `before` is the held
    /// copy's update time where it was asked before the write.
    pub(super) fn push(&mut self, overlay: Overlay, want: Want, before: Option<Timestamp>) {
        self.laid.push(Laid { overlay, want, is_asked_again: false, before });
    }

    /// Drops every overlay; returns their rows.
    pub(super) fn drain(&mut self) -> Vec<PullRequestKey> {
        self.laid.drain(..).map(|laid| laid.overlay.row).collect()
    }

    /// The overlays that reached their expiry by `now` and were not asked again yet: each asks its
    /// units once more (returned).
    pub(super) fn asks_at(&mut self, now: WallTime) -> Vec<AskAgain> {
        let mut asks = Vec::new();
        for laid in self.laid.iter_mut().filter(|laid| laid.overlay.expires <= now) {
            if !laid.is_asked_again {
                laid.is_asked_again = true;
                let at = laid.overlay.expires;
                asks.push(AskAgain { row: laid.overlay.row.clone(), want: laid.want, at });
            }
        }
        asks
    }

    /// Ends the overlays of `key` that `copy` carries (module doc, rule 1); true when one ended.
    pub(super) fn end_by_copy(&mut self, key: &PullRequestKey, copy: &Takeover) -> bool {
        let ends = |laid: &Laid| {
            let overlay = &laid.overlay;
            let is_shown_by_status = overlay.part.is_on_reviewers()
                && copy.reviewers_asked.is_some_and(|asked| asked < overlay.expires);
            overlay.row == *key
                && overlay.expires <= copy.asked
                && overlay.part.is_carried_by(copy.reports)
                && laid.is_passed_by(copy.updated_at)
                && !is_shown_by_status
        };
        !self.take(ends).is_empty()
    }

    /// Ends the vote and reviewer overlays of `key` that expired at or before `asked`, the ask
    /// time of a status that names reviewers (module doc, rule 2); true when one ended. A status a
    /// listing's copy brought passes `updated_at`, that copy's update time, and ends no overlay
    /// laid over a copy at that time or later; a requested status passes the row's copy's where
    /// the held status came by a listing, otherwise `None`.
    pub(super) fn end_by_status(
        &mut self,
        key: &PullRequestKey,
        asked: WallTime,
        updated_at: Option<Timestamp>,
    ) -> bool {
        let ends = |laid: &Laid| {
            laid.overlay.row == *key
                && laid.overlay.part.is_on_reviewers()
                && laid.overlay.expires <= asked
                && laid.is_passed_by(updated_at)
        };
        !self.take(ends).is_empty()
    }

    /// An overlay lies on a row past its expiry at `now`.
    pub(super) fn has_expired(&self, now: WallTime) -> bool {
        self.laid.iter().any(|laid| laid.overlay.expires <= now)
    }

    /// The earliest expiry of a vote or reviewer overlay on `key`: the row's status is asked once
    /// when it passed (module doc).
    pub(super) fn awaits(&self, key: &PullRequestKey) -> Option<WallTime> {
        self.laid
            .iter()
            .filter(|laid| laid.overlay.row == *key && laid.overlay.part.is_on_reviewers())
            .map(|laid| laid.overlay.expires)
            .min()
    }

    /// Drops the overlays `ends` picks; returns their rows, empty when none ended.
    pub(super) fn take(&mut self, ends: impl Fn(&Laid) -> bool) -> Vec<PullRequestKey> {
        if !self.laid.iter().any(&ends) {
            return Vec::new();
        }
        let (ended, active): (Vec<Laid>, Vec<Laid>) = self.laid.drain(..).partition(ends);
        self.laid = active;
        ended.into_iter().map(|laid| laid.overlay.row).collect()
    }

    /// An overlay lies on the row of `key`.
    pub(super) fn is_on(&self, key: &PullRequestKey) -> bool {
        self.laid.iter().any(|laid| laid.overlay.row == *key)
    }

    /// `row` with the overlays of `key` on it.
    pub(super) fn applied(
        &self,
        key: &PullRequestKey,
        row: &PullRequestSummary,
    ) -> PullRequestSummary {
        let mut row = row.clone();
        for laid in self.laid.iter().filter(|laid| laid.overlay.row == *key) {
            // A write that is already shown changes nothing; its answer is not needed here.
            let _shown_already = (laid.overlay.apply)(&mut row);
        }
        row
    }
}
