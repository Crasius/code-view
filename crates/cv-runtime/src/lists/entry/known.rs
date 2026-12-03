//! The rows a repository's list already knows before its own units answer in this run: the rows
//! the table holds for that repository, connection and state, brought by the units of other lists
//! (the overview, a role list, the Favorites lane), with the origin of those units. A preview names
//! no age: the age of a list is the age of its own answers.
//!
//! A role list ("Created by me", "Assigned to me") takes a row only where the row proves the role:
//! its own keep rule keeps it (a list kept by author or by reviewer), or a unit that lists it is a
//! unit of another list of the same connection and role whose keep rule keeps it. So no row that
//! only a unit of another role, or of "All", brought shows under a role. A list of the whole
//! repository (the repository page's scope, or "All" narrowed to it) takes every row of it.
//!
//! The own units' answer is the list once one of them answered in this run: the known rows leave
//! then, those its answer does not bring for good, by the store's rules. A saved own answer is the
//! list already for every row older than it: only a unit whose last full answer came after the
//! list's newest own answer brings a known row, so a row the own answer dropped does not come back
//! from an older one. A unit's time is its last full answer, not its last answer: a delta adds ids
//! and lists none of the old ones again, so it proves nothing about them. The rows a delta found
//! show as known rows once their unit answers in full.
//!
//! A known row failed when every unit that brings it failed, whatever the list's own units do; the
//! mark names the first of them by id. Known rows come by number, the newest first: the same rows
//! keep their order from build to build.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::sync::Arc;

use review_core::listing::{Keep, UnitId};
use review_core::{PullRequestScope, PullRequestSummary, WallTime};

use super::super::rows::Rows;
use super::super::units::{Origin, UnitRecord};
use super::failures::is_failure;
use super::{Entry, ListKey, UnitNote};
use crate::route::PullRequestKey;

/// The scope lists every row of its repository: no role to prove.
fn is_whole(scope: PullRequestScope) -> bool {
    matches!(scope, PullRequestScope::Visible | PullRequestScope::Repository)
}

/// One row a list knows before its own answer.
pub(crate) struct KnownRow<'a> {
    pub(crate) key: &'a PullRequestKey,
    pub(crate) row: &'a Arc<PullRequestSummary>,
    /// The first unit by id, with its record, while every unit that brings the row failed.
    pub(crate) failed: Option<(&'a UnitId, &'a UnitRecord)>,
}

/// What a list knows before its own answer: the rows, and whether one of them is this computer's
/// copy of an earlier run.
#[derive(Default)]
pub(crate) struct Known<'a> {
    pub(crate) rows: Vec<KnownRow<'a>>,
    pub(crate) origin: Option<Origin>,
}

/// Per row: the freshest full answer among the units that bring it, and the first failed one of
/// them while all failed.
struct Bringers<'a> {
    row: &'a Arc<PullRequestSummary>,
    /// That unit's last full answer.
    answered: WallTime,
    origin: Origin,
    is_all_failed: bool,
    failed: Option<(&'a UnitId, &'a UnitRecord)>,
}

/// The known rows of the list of `key` with the keep rule `keep` and the notes of its own units,
/// from the connection's `units`, the row table `rows` and the store's other `entries` (module
/// doc): none once an own unit answered in this run.
pub(crate) fn of<'a>(
    key: &ListKey,
    keep: &Keep,
    notes: &[UnitNote],
    units: Option<&'a HashMap<UnitId, UnitRecord>>,
    rows: &'a Rows,
    entries: &HashMap<ListKey, Entry>,
) -> Known<'a> {
    let is_answered = notes.iter().any(|note| note.origin == Some(Origin::Answered));
    let (Some(repository), Some(units), false) = (key.repository.as_deref(), units, is_answered)
    else {
        return Known::default();
    };
    let own_newest = notes.iter().filter_map(|note| note.answered_at).max();
    let is_own = |id: &UnitId| notes.iter().any(|note| note.id == *id);
    // The other lists of a role list's connection and role, which may vouch for a row.
    let needs_peers = !is_whole(key.scope) && *keep == Keep::All;
    let is_peer = |other: &ListKey| {
        other != key && other.connection == key.connection && other.scope == key.scope
    };
    let peers: Vec<&Entry> = if needs_peers {
        entries.iter().filter(|(other, _)| is_peer(other)).map(|(_, entry)| entry).collect()
    } else {
        Vec::new()
    };
    let vouches = |id: &UnitId, row: &PullRequestSummary| {
        peers.iter().any(|entry| entry.names(id) && entry.keep.keeps(row))
    };
    let mut found: HashMap<&PullRequestKey, Bringers<'a>> = HashMap::new();
    for (id, record) in units.iter().filter(|(id, _)| !is_own(id)) {
        let (Some(answered), Some(origin)) = (record.full_at, record.origin) else {
            continue;
        };
        if own_newest.is_some_and(|own| answered <= own) {
            continue;
        }
        let is_failed = is_failure(record.error.as_ref());
        for row_key in record.ids.iter().filter(|it| it.repository_key == repository) {
            let Some(row) = rows.shown(row_key) else {
                continue;
            };
            let is_role = !needs_peers || vouches(id, row);
            if !(is_role && key.state.lists(row.state) && keep.keeps(row)) {
                continue;
            }
            let failed = is_failed.then_some((id, record));
            let first = Bringers { row, answered, origin, is_all_failed: is_failed, failed };
            let best = found.entry(row_key).or_insert(first);
            if answered > best.answered {
                (best.row, best.answered, best.origin) = (row, answered, origin);
            }
            best.is_all_failed &= is_failed;
            if failed
                .is_some_and(|(id, _)| best.failed.is_none_or(|(by, _)| id.as_str() < by.as_str()))
            {
                best.failed = failed;
            }
        }
    }
    let is_saved = found.values().any(|bringers| bringers.origin == Origin::Restored);
    let origin =
        (!found.is_empty()).then_some(if is_saved { Origin::Restored } else { Origin::Answered });
    let mut rows: Vec<KnownRow<'a>> = found
        .into_iter()
        .map(|(key, bringers)| KnownRow {
            key,
            row: bringers.row,
            failed: bringers.failed.filter(|_| bringers.is_all_failed),
        })
        .collect();
    rows.sort_by_key(|known| Reverse(known.key.number));
    Known { rows, origin }
}
