//! An own write as the store's overlay: the write shows on its row at once, in every list, for the
//! settle window after it and then until an answer that can carry what it wrote ends it (the rules
//! in `cv_runtime::lists`'s `rows/overlays.rs`). The window's length stays with the writes
//! (`SETTLE_WINDOW` in `writes.rs`); the caller hands it in.

use std::time::Duration;

use cv_runtime::lists::policy::SHOWN;
use cv_runtime::lists::{Apply, Overlay, Want, WrittenPart};
use cv_runtime::route::PullRequestKey;
use review_core::WallTime;

/// What a write asks of every unit that lists its row: a load sent after the write, in the class
/// of a shown card, so the host's own word replaces the overlay soon.
pub(crate) const AFTER_A_WRITE: Want = Want { by_user: false, class: SHOWN };

/// The overlay of `change`, which writes `part` of `row`, written at `written`, whose window ends
/// `settle` after it.
pub(crate) fn of_write(
    row: PullRequestKey,
    change: Apply,
    part: WrittenPart,
    written: WallTime,
    settle: Duration,
) -> Overlay {
    Overlay { row, apply: change, part, written, expires: written.plus(settle) }
}
