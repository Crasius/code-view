//! The rows a moved view no longer lists that leave the card eased (module doc of `view.rs`,
//! Changed marks: a row a write or a detail moved out of the card's filter).

use std::collections::HashSet;

use cv_services::Services;
use review_core::PullRequestSummary;

use super::super::{ConnectionResult, Leaving, key_of};

/// What may have moved rows out of a card's filter since it last looked.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mover {
    /// A write of the user's was logged: every row it moved out leaves.
    OwnWrite,
    /// No write: only a row whose last copy a detail brought leaves.
    Detail,
}

/// The rows of the old copy that `rows` no longer lists and that the lists now show in a state the
/// card's filter leaves out start to leave, at their old place, as far as `mover` explains them.
pub(super) fn leave(
    card: &mut ConnectionResult,
    services: &Services,
    rows: &[PullRequestSummary],
    now: f64,
    mover: Mover,
) {
    let Some(old) = &card.shown.rows else {
        return;
    };
    let listed: HashSet<(&str, u64)> =
        rows.iter().map(|row| (row.repository_key.as_str(), row.number)).collect();
    let state = card.state();
    for (index, row) in old.iter().enumerate() {
        if listed.contains(&(row.repository_key.as_str(), row.number)) {
            continue;
        }
        let key = key_of(&card.connection_id, row);
        if mover == Mover::Detail && services.lists.detail_reader(&key).is_none() {
            continue;
        }
        let Some(now_shown) = services.lists.row(&key) else {
            continue;
        };
        if !state.lists(now_shown.state) {
            card.leaving.push(Leaving { row: (*now_shown).clone(), index, since: now });
        }
    }
}
