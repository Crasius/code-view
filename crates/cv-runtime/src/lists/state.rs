//! The store's shared state behind its one lock, and its upkeep: the change count views rebuild
//! by, the units a recipe or an answer adds, the overlays that expire, and the memory budget.
//!
//! Memory: units a lease reaches stay. The others keep at most [`UNLEASED_BUDGET`] of rows, the
//! least recently shown going first; they come back from disk. Rows no unit names are dropped,
//! as are unleased entries none of whose units the store still holds.

use std::collections::{HashMap, HashSet};

use review_core::listing::{ListUnit, UnitId};
use review_core::{PullRequestSummary, WallTime};

use super::entry::{ConnectionStamp, Entry, ListKey, UnitKey};
use super::leases::Leases;
use super::rows::Rows;
use super::units::UnitRecord;
use crate::route::PullRequestKey;

/// Bytes of rows the units without a lease may keep in memory: our number. A connection's
/// overview of a few hundred rows weighs well under one MiB.
const UNLEASED_BUDGET: usize = 2 * 1024 * 1024;

#[derive(Default)]
pub(crate) struct State {
    /// Moves with every change; views rebuild when it moved.
    pub(crate) tick: u64,
    /// `None` until the connections are set: until then nothing is pruned.
    pub(crate) connections: Option<HashSet<ConnectionStamp>>,
    pub(crate) rows: Rows,
    pub(crate) units: HashMap<ConnectionStamp, HashMap<UnitId, UnitRecord>>,
    pub(crate) entries: HashMap<ListKey, Entry>,
    pub(crate) leases: Leases,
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

    /// Adds the units of `stamp` the store does not hold; known ones take the new description.
    pub(crate) fn add_units(&mut self, stamp: &ConnectionStamp, units: Vec<ListUnit>) {
        let held = self.units.entry(stamp.clone()).or_default();
        for unit in units {
            match held.get_mut(&unit.id) {
                Some(record) if record.unit != unit => {
                    record.unit = unit;
                    record.content += 1;
                }
                Some(_) => {}
                None => {
                    held.insert(unit.id.clone(), UnitRecord::new(unit));
                }
            }
        }
    }

    /// The units `found` by `unit`'s answer join the store and every entry that names `unit`.
    pub(crate) fn add_found(&mut self, unit: &UnitKey, found: Vec<ListUnit>) {
        if found.is_empty() {
            return;
        }
        let ids: Vec<UnitId> = found.iter().map(|unit| unit.id.clone()).collect();
        self.add_units(&unit.connection, found);
        for (key, entry) in &mut self.entries {
            if key.connection == unit.connection && entry.names(&unit.unit) {
                for id in &ids {
                    entry.add_found(id);
                }
            }
        }
    }

    pub(crate) fn expire(&mut self, now: WallTime) {
        if self.rows.expire(now) {
            self.touch();
        }
    }

    /// Keeps the unleased units within [`UNLEASED_BUDGET`], the least recently shown going
    /// first; entries left without units and without a lease go with them, and so do rows no
    /// unit names.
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
            .filter(|(stamp, id, _)| !leased.contains(&(*stamp, *id)))
            .map(|(stamp, id, record)| {
                let used = shown.get(&(stamp, id)).copied().max(record.answered_at);
                let used = used.unwrap_or(WallTime::from_unix_millis(i64::MIN));
                (used, stamp.clone(), id.clone(), record.bytes)
            })
            .collect();
        drop((leased, shown));
        let mut total: usize = unleased.iter().map(|(.., bytes)| bytes).sum();
        unleased.sort_by_key(|(used, ..)| *used);
        for (_, stamp, id, bytes) in unleased {
            if total <= UNLEASED_BUDGET {
                break;
            }
            if let Some(units) = self.units.get_mut(&stamp) {
                units.remove(&id);
            }
            total -= bytes;
        }
        self.prune();
    }

    /// Drops unleased entries none of whose units the store holds, and rows no unit names.
    pub(crate) fn prune(&mut self) {
        let State { units, entries, leases, rows, .. } = self;
        entries.retain(|key, entry| {
            let held = units.get(&key.connection);
            leases.is_leased(key)
                || entry.units().any(|id| held.is_some_and(|held| held.contains_key(id)))
        });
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
