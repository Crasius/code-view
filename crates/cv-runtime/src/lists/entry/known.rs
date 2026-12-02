//! The rows a repository's list already knows before its own units answer in this run: the rows
//! the table holds for that repository, connection and state, brought by the units of other lists
//! (the overview, a role list, the Favorites lane), with the age and origin of those units.
//!
//! A role list ("Created by me", "Assigned to me") takes a row only where the row proves the role:
//! its own keep rule keeps it (a list kept by author or by reviewer), or a unit that lists it is a
//! unit of another list of the same connection and role whose keep rule keeps it. So no row that
//! only a unit of another role, or of "All", brought shows under a role. A list of the whole
//! repository (the repository page's scope, or "All" narrowed to it) takes every row of it.
//!
//! The own units' answer is the list once one of them answered in this run: the known rows leave
//! then, those its answer does not bring for good, by the store's rules.

use std::collections::HashMap;
use std::sync::Arc;

use review_core::listing::{Keep, UnitId};
use review_core::{PullRequestScope, PullRequestSummary, WallTime};

use super::super::rows::Rows;
use super::super::units::{Origin, UnitRecord};
use super::{Entry, ListKey, UnitNote};
use crate::route::PullRequestKey;

/// The other lists of a role list's connection and role: their keep rules and units, which may
/// bring the role list's known rows (module doc). Empty for a list of a whole repository, which
/// needs none.
#[derive(Default)]
pub(crate) struct Peers(Vec<(Keep, Vec<UnitId>)>);

impl Peers {
    /// The peers of the list of `key` among `entries`, read only when its view is to be built at
    /// `tick` and it can show known rows.
    pub(crate) fn of(entries: &HashMap<ListKey, Entry>, key: &ListKey, tick: u64) -> Self {
        let is_built = entries.get(key).is_none_or(|entry| entry.built == Some(tick));
        if is_built || key.repository.is_none() || is_whole(key.scope) {
            return Self::default();
        }
        let peers = entries.iter().filter(|(other, _)| {
            *other != key && other.connection == key.connection && other.scope == key.scope
        });
        Self(
            peers
                .map(|(_, entry)| (entry.keep.clone(), entry.units().cloned().collect()))
                .collect(),
        )
    }

    /// A list of the same role keeps `row` from `unit`.
    fn vouch(&self, unit: &UnitId, row: &PullRequestSummary) -> bool {
        self.0.iter().any(|(keep, units)| units.contains(unit) && keep.keeps(row))
    }
}

/// The scope lists every row of its repository: no role to prove.
fn is_whole(scope: PullRequestScope) -> bool {
    matches!(scope, PullRequestScope::Visible | PullRequestScope::Repository)
}

/// What a list knows before its own answer: the rows, newest answer per row first chosen, the
/// oldest of those answers, and whether one of them is this computer's copy of an earlier run.
#[derive(Default)]
pub(crate) struct Known {
    pub(crate) rows: Vec<(PullRequestKey, Arc<PullRequestSummary>)>,
    pub(crate) age: Option<WallTime>,
    pub(crate) origin: Option<Origin>,
}

/// The known rows of the list of `key` with the keep rule `keep`, the own units `own` and their
/// `notes`, from the connection's `units` and the row table `rows` (module doc): none once an own
/// unit answered in this run.
pub(crate) fn of(
    (key, keep, own): (&ListKey, &Keep, &[&UnitId]),
    notes: &[UnitNote],
    units: Option<&HashMap<UnitId, UnitRecord>>,
    (rows, peers): (&Rows, &Peers),
) -> Known {
    let is_answered = notes.iter().any(|note| note.origin == Some(Origin::Answered));
    let (Some(repository), Some(units), false) = (key.repository.as_deref(), units, is_answered)
    else {
        return Known::default();
    };
    let keep_proves = *keep != Keep::All;
    // Per row: the row, and the freshest answer among the units that bring it, with its origin.
    let mut found: HashMap<&PullRequestKey, (&Arc<PullRequestSummary>, WallTime, Origin)> =
        HashMap::new();
    for (id, record) in units.iter().filter(|(id, _)| !own.contains(id)) {
        let (Some(answered), Some(origin)) = (record.answered_at, record.origin) else {
            continue;
        };
        for row_key in record.ids.iter().filter(|it| it.repository_key == repository) {
            let Some(row) = rows.shown(row_key) else {
                continue;
            };
            let is_role = is_whole(key.scope) || keep_proves || peers.vouch(id, row);
            if !(is_role && key.state.lists(row.state) && keep.keeps(row)) {
                continue;
            }
            let best = found.entry(row_key).or_insert((row, answered, origin));
            if answered > best.1 {
                *best = (row, answered, origin);
            }
        }
    }
    let age = found.values().map(|(_, answered, _)| *answered).min();
    let is_saved = found.values().any(|(.., origin)| *origin == Origin::Restored);
    let origin = age.map(|_| if is_saved { Origin::Restored } else { Origin::Answered });
    let rows = found.into_iter().map(|(key, (row, ..))| (key.clone(), row.clone())).collect();
    Known { rows, age, origin }
}
