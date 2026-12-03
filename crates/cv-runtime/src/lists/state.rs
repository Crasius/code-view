//! The store's shared state behind its one lock, and its upkeep: the change count views rebuild
//! by, the units a recipe or an answer adds, the overlays that reach their expiry and ask their
//! units again, the owner's wants a lease set leaves behind, and the memory budget.
//!
//! Memory: units a lease reaches keep their rows. The others keep at most [`UNLEASED_BUDGET`] of
//! rows, the least recently shown going first: such a unit drops its rows and answer time but
//! stays a unit of its lists, so an answer under way still lands and a lease loads it again (or
//! the disk brings it back). Units no entry names are dropped, and rows no unit names unless a
//! write's overlay still waits on the row (`Rows::retain`).

use std::collections::{HashMap, HashSet};

use review_core::listing::{AnswerKind, ListUnit, UnitId};
use review_core::{PullRequestSummary, WallTime};

use super::entry::{ConnectionStamp, Entry, ListKey, UnitKey};
use super::leases::{Lease, Leases};
use super::rows::Rows;
use super::units::UnitRecord;
use crate::route::PullRequestKey;

/// Bytes of rows the units without a lease may keep in memory: our number. A connection's
/// overview of a few hundred rows weighs well under one MiB.
const UNLEASED_BUDGET: usize = 2 * 1024 * 1024;

#[derive(Default)]
pub(crate) struct State {
    /// Moves with every change; views rebuild when it moved. A row status stored moves the row
    /// table's own count instead (`Rows::status_rev`), and a unit's `bytes` take statuses in at the
    /// unit's next own answer only.
    pub(crate) tick: u64,
    /// `None` until the connections are set: until then nothing is pruned.
    pub(crate) connections: Option<HashSet<ConnectionStamp>>,
    pub(crate) rows: Rows,
    pub(crate) units: HashMap<ConnectionStamp, HashMap<UnitId, UnitRecord>>,
    pub(crate) entries: HashMap<ListKey, Entry>,
    pub(crate) leases: Leases,
    /// How often [`Self::prune`] ran: the tests' count of a batch's prunes.
    #[cfg(test)]
    pub(crate) prunes: usize,
}

impl State {
    /// Counts a change; the count is the change's revision.
    pub(crate) fn touch(&mut self) -> u64 {
        self.tick += 1;
        self.tick
    }

    pub(crate) fn is_current(&self, stamp: &ConnectionStamp) -> bool {
        self.connections.as_ref().is_none_or(|kept| kept.contains(stamp))
    }

    pub(crate) fn unit_mut(&mut self, unit: &UnitKey) -> Option<&mut UnitRecord> {
        self.units.get_mut(&unit.connection)?.get_mut(&unit.unit)
    }

    /// Adds the units of `stamp` the store does not hold; known ones take the new description at
    /// revision `rev`, so the views that show them change. A connection that left adds nothing.
    pub(crate) fn add_units(&mut self, stamp: &ConnectionStamp, units: Vec<ListUnit>, rev: u64) {
        if !self.is_current(stamp) {
            return;
        }
        let held = self.units.entry(stamp.clone()).or_default();
        for unit in units {
            match held.get_mut(&unit.id) {
                Some(record) if record.unit != unit => {
                    record.unit = unit;
                    record.content += 1;
                    record.rev = rev;
                }
                Some(_) => {}
                None => {
                    held.insert(unit.id.clone(), UnitRecord::new(unit));
                }
            }
        }
    }

    /// The units `found` by `unit`'s answer of `kind` join the store and every entry that names
    /// `unit`. A full answer also replaces what `unit` found before in those entries, when it finds
    /// nothing too; a delta only adds (`Entry::replace_found`). The units that left go at the next
    /// prune.
    pub(crate) fn take_found(
        &mut self,
        unit: &UnitKey,
        found: Vec<ListUnit>,
        kind: AnswerKind,
        rev: u64,
    ) {
        let is_delta = kind == AnswerKind::Delta;
        if (is_delta && found.is_empty()) || !self.is_current(&unit.connection) {
            return;
        }
        let ids: Vec<UnitId> = found.iter().map(|unit| unit.id.clone()).collect();
        self.add_units(&unit.connection, found, rev);
        for (key, entry) in &mut self.entries {
            if key.connection != unit.connection || !entry.names(&unit.unit) {
                continue;
            }
            if is_delta {
                for id in &ids {
                    entry.add_found(&unit.unit, id);
                }
            } else {
                entry.replace_found(&unit.unit, &ids);
            }
        }
    }

    /// The overlays at `now` (`rows/overlays.rs`): the units that list the row of one that reached
    /// its expiry are asked once more, and where no unit lists it the overlay ends (rule 3); one
    /// past its bound leaves. A row no unit lists leaves with its last overlay, under this lock.
    pub(crate) fn expire(&mut self, now: WallTime) {
        let (is_bound, asks) = self.rows.expire(now);
        if !is_bound && asks.is_empty() {
            return;
        }
        let tick = self.touch();
        let mut is_unlisted = false;
        for ask in asks {
            let listing = self.units.values_mut().flat_map(HashMap::values_mut);
            let mut is_listed = false;
            for record in listing.filter(|record| record.ids.contains(&ask.row)) {
                record.want(ask.want, ask.at, tick);
                is_listed = true;
            }
            is_unlisted |= !is_listed;
        }
        let is_ended = is_unlisted && self.end_unlisted(now);
        if is_bound || is_ended {
            self.prune();
        }
    }

    /// The overlays past their expiry at `now` whose row no unit lists any more end
    /// (`rows/overlays.rs`, rule 3), and the change count moves; true when one did. The caller
    /// prunes: the row stayed only for its overlay.
    pub(crate) fn end_unlisted(&mut self, now: WallTime) -> bool {
        if !self.rows.has_expired(now) {
            return false;
        }
        let State { rows, units, .. } = self;
        let is_listed = |key: &PullRequestKey| {
            units.values().flat_map(HashMap::values).any(|record| record.ids.contains(key))
        };
        let is_ended = rows.end_unlisted(now, is_listed);
        if is_ended {
            self.touch();
        }
        is_ended
    }

    /// The units `ended` reached and no lease reaches now keep their pending want, but no longer
    /// as the owner's, at revision `rev` (module doc of `leases.rs`).
    pub(crate) fn release_wants(&mut self, ended: &[Lease], rev: u64) {
        let State { leases, entries, units, .. } = self;
        let reached: HashSet<(&ConnectionStamp, &UnitId)> = leases
            .iter()
            .filter_map(|lease| Some((&lease.key.connection, entries.get(&lease.key)?)))
            .flat_map(|(stamp, entry)| entry.units().map(move |id| (stamp, id)))
            .collect();
        for lease in ended {
            let (Some(entry), Some(held)) =
                (entries.get(&lease.key), units.get_mut(&lease.key.connection))
            else {
                continue;
            };
            for id in entry.units().filter(|id| !reached.contains(&(&lease.key.connection, *id))) {
                if let Some(record) = held.get_mut(id) {
                    record.release_want(rev);
                }
            }
        }
    }

    /// Keeps the rows of the unleased units within [`UNLEASED_BUDGET`], the least recently shown
    /// unit dropping its rows first (module doc), then prunes. Only units an entry names count: a
    /// unit no entry names (a found unit an answer just dropped, a restored one no entry took)
    /// weighs nothing, since the prune drops it.
    pub(crate) fn evict(&mut self) {
        let leased: HashSet<(&ConnectionStamp, &UnitId)> = self
            .leases
            .iter()
            .filter_map(|lease| Some((&lease.key.connection, self.entries.get(&lease.key)?)))
            .flat_map(|(stamp, entry)| entry.units().map(move |id| (stamp, id)))
            .collect();
        let mut shown: HashMap<(&ConnectionStamp, &UnitId), WallTime> = HashMap::new();
        for (key, entry) in &self.entries {
            let at = entry.shown_at.unwrap_or(WallTime::from_unix_millis(i64::MIN));
            for id in entry.units() {
                let last = shown.entry((&key.connection, id)).or_insert(at);
                *last = (*last).max(at);
            }
        }
        let mut unleased: Vec<(WallTime, ConnectionStamp, UnitId, usize)> = self
            .units
            .iter()
            .flat_map(|(stamp, units)| units.iter().map(move |(id, record)| (stamp, id, record)))
            .filter_map(|(stamp, id, record)| {
                let shown_at = *shown.get(&(stamp, id))?;
                if leased.contains(&(stamp, id)) {
                    return None;
                }
                let used = shown_at.max(record.answered_at.unwrap_or(shown_at));
                Some((used, stamp.clone(), id.clone(), record.bytes))
            })
            .collect();
        drop((leased, shown));
        let mut total: usize = unleased.iter().map(|(.., bytes)| bytes).sum();
        if total > UNLEASED_BUDGET {
            unleased.sort_by_key(|(used, ..)| *used);
            let tick = self.touch();
            for (_, stamp, id, bytes) in unleased {
                if total <= UNLEASED_BUDGET {
                    break;
                }
                if let Some(record) = self.units.get_mut(&stamp).and_then(|held| held.get_mut(&id))
                {
                    record.evict(tick);
                }
                total -= bytes;
            }
        }
        self.prune();
    }

    /// Drops the units no entry names and the rows no unit names, except a row a write's overlay
    /// still waits on (`Rows::retain`).
    pub(crate) fn prune(&mut self) {
        #[cfg(test)]
        {
            self.prunes += 1;
        }
        let State { units, entries, rows, .. } = self;
        let listed: HashSet<(&ConnectionStamp, &UnitId)> = entries
            .iter()
            .flat_map(|(key, entry)| entry.units().map(move |id| (&key.connection, id)))
            .collect();
        for (stamp, held) in units.iter_mut() {
            held.retain(|id, _| listed.contains(&(stamp, id)));
        }
        units.retain(|_, held| !held.is_empty());
        let named: HashSet<&PullRequestKey> =
            units.values().flat_map(HashMap::values).flat_map(|record| &record.ids).collect();
        rows.retain(|key| named.contains(key));
    }
}

/// The row table's key of `row`, listed by a unit of `connection`.
pub(crate) fn key_of(connection: &ConnectionStamp, row: &PullRequestSummary) -> PullRequestKey {
    PullRequestKey {
        connection_id: connection.id.clone(),
        repository_key: row.repository_key.clone(),
        number: row.number,
    }
}
