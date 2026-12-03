//! The user's writes on the rows: an overlay is a write of the user's that succeeded, applied to
//! every observation of its row.
//!
//! No observation inside its window retires it, not even one that shows the write: lists come from
//! endpoints that lag apart, and a later answer of another source that still lags would win by
//! rule 3 of the merge guard (rows without an update time; the module doc of `rows.rs`) and put the
//! old state back inside the window. Its expiry (the time the caller gave) does not drop it on the
//! clock alone, since the answer asked right after the write may still lag and nothing asks again
//! before the next interval: at the expiry the units that list its row are asked once more, and
//! the overlay ends when one of them takes an answer asked at or after the expiry, at a reload by
//! hand, or at [`OVERLAY_BOUND`] past the expiry.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use review_core::{PullRequestSummary, WallTime};

use super::super::units::Want;
use crate::route::PullRequestKey;

/// How long an overlay past its expiry waits at most for an answer asked after it: our number.
/// Ten minutes leave a focused window several retries of a unit that fails, and keep a unit that
/// keeps failing, or a row no unit lists any more, from holding the write on its row for good.
pub(crate) const OVERLAY_BOUND: Duration = Duration::from_secs(600);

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

/// An overlay as the row table holds it.
pub(super) struct Laid {
    pub(super) overlay: Overlay,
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

/// The overlays the row table holds (module doc).
#[derive(Default)]
pub(super) struct Overlays {
    laid: Vec<Laid>,
}

impl Overlays {
    /// Lays `overlay` from now on; `want` asks its units again at its expiry.
    pub(super) fn push(&mut self, overlay: Overlay, want: Want) {
        self.laid.push(Laid { overlay, want, is_asked_again: false });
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
