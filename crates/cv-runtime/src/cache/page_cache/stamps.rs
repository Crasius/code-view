//! The times an answer of the page cache carries, and the disk form that saves its wall-clock
//! answer time with it.

use review_core::WallTime;

/// When an answer was asked for and arrived, what changed it since, and whether a write outdated
/// it.
#[derive(Clone, Copy)]
pub(super) struct Stamps {
    /// Input time (seconds) the answer was asked for from the host: no answer asked for earlier
    /// replaces it.
    pub(super) asked_at: f64,
    /// Input time (seconds) the value arrived, which its freshness counts from.
    pub(super) stored_at: f64,
    /// Input time (seconds) of the last write of the user's that changed it.
    pub(super) written_at: f64,
    /// Input time (seconds) the last answer that patched it was asked for
    /// ([`super::PageCache::patch`]).
    pub(super) patched_at: f64,
    /// Wall-clock time the answer arrived, also in this run's absence (saved with it).
    pub(super) answered: WallTime,
    /// Restored from an earlier run and not answered in this one.
    pub(super) is_saved: bool,
    /// A write of the user's changed what the host would answer now: stale whatever its age.
    pub(super) is_outdated: bool,
}

impl Stamps {
    /// An answer asked for at `asked_at` that arrived at `now`, at `answered` on the wall clock.
    pub(super) fn answer(asked_at: f64, now: f64, answered: WallTime) -> Self {
        Self {
            asked_at,
            stored_at: now,
            written_at: f64::NEG_INFINITY,
            patched_at: f64::NEG_INFINITY,
            answered,
            is_saved: false,
            is_outdated: false,
        }
    }

    /// An answer saved by an earlier run at `answered`: stale, and replaced by any answer.
    pub(super) fn saved(answered: WallTime) -> Self {
        let never = f64::NEG_INFINITY;
        Self { is_saved: true, ..Self::answer(never, never, answered) }
    }

    /// When a write or another list's answer last changed the value.
    pub(super) fn touched_at(self) -> f64 {
        self.written_at.max(self.patched_at)
    }
}

/// The disk form of an answer: its wall-clock answer time in Unix milliseconds (8 bytes, little
/// endian), then the value's own bytes.
pub(super) fn envelope(answered: WallTime, value: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(8 + value.len());
    bytes.extend_from_slice(&answered.unix_millis().to_le_bytes());
    bytes.extend_from_slice(value);
    bytes
}

/// The answer time and the value's bytes of an [`envelope`]; `None` for a damaged one.
pub(super) fn open_envelope(bytes: &[u8]) -> Option<(WallTime, &[u8])> {
    let (head, value) = bytes.split_first_chunk::<8>()?;
    Some((WallTime::from_unix_millis(i64::from_le_bytes(*head)), value))
}
