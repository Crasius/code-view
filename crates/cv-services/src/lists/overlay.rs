//! An own write as the store's overlay: the write shows on its row at once, in every list, for the
//! settle window after it and then until a unit that lists the row takes an answer asked after the
//! window (the rule in `cv_runtime::lists`'s `rows.rs`). The window's length stays with the writes
//! (`SETTLE_WINDOW` in `writes.rs`); the caller hands it in.

use std::time::Duration;

use cv_runtime::lists::policy::SHOWN;
use cv_runtime::lists::{Apply, Overlay, Want};
use cv_runtime::route::PullRequestKey;
use review_core::WallTime;

/// What a write asks of every unit that lists its row: a load sent after the write, in the class
/// of a shown card, so the host's own word replaces the overlay soon.
pub(crate) const AFTER_A_WRITE: Want = Want { by_user: false, class: SHOWN };

/// The overlay of `change` on `row`, written at `written`, whose window ends `settle` after it.
pub(crate) fn of_write(
    row: PullRequestKey,
    change: Apply,
    written: WallTime,
    settle: Duration,
) -> Overlay {
    Overlay { row, apply: change, written, expires: written.plus(settle) }
}
