//! The lists' disk form, in kinds of their own in the cold tier: one file per unit (its rows in the
//! host's order, each as the pair `[row, named_for]` of the table's merged copy and the update time
//! a full reviewer report named its reviewers for (`rows/merge.rs`; written in the form of
//! the row's `updated_at`, not in the unix milliseconds of the file's other times, so the two still
//! compare equal after a round trip), when it was asked for
//! and answered, its truncation, page size, label, rank and what its rows report) and one
//! per entry (its recipe, the units answers found as (finder, unit) pairs, its keep rule, when it
//! was last shown; never the units a plan that is not final awaits beside the recipe, which live
//! in memory only, so a start or its end before they answer writes no entry for them). Errors are
//! not saved: a new run asks again. Neither is a row's status (its
//! checks and votes as the app last read them, `rows/status.rs`): it lives in memory only, and a
//! new run asks the rows on screen again.
//!
//! - Saving takes a snapshot under the store's lock (the rows are shared, not copied) and encodes
//!   it on the cold tier's writer thread. A unit is written when what it holds changed, or every
//!   [`TIME_ONLY_EVERY`] when only its answer time moved, so a saved age is never older than that
//!   by much and an idle list does not write every refresh. An answer that moves only the time a
//!   row's reviewers were named for changes what the units that list the row hold: they are
//!   written, while the lists are told no change.
//! - [`restore`] is a plain blocking function for a background task: it reads the entries shown
//!   within [`RESTORE_WITHIN`] and the units they name, and decodes and weighs them there. The
//!   store then [adopts](super::ListStore::adopt) what it holds no newer answer of; a restored
//!   unit keeps its true answer time and says its rows are saved. A restored found unit joins
//!   only an entry that names its finder (`Entry::adopt_found`), so a list planned under another
//!   recipe, before or after the restore, takes none of the old recipe's found units.
//! - A file of another layout version does not decode and is skipped: a cache has no migration.
//!   Entry files moved to [`ENTRY_VERSION`] 2 when they began to save each found unit's finder; a
//!   start that finds only version 1 entries restores no list, once.
//! - Unit files moved to [`UNIT_VERSION`] 2 when what a unit's rows report
//!   (`ListUnit::reports`) and each row's `named_for` became part of the saved unit, without a
//!   fallback: a unit file of version 1 is skipped once, and one of version 2 without them (a row
//!   that is not a `[row, named_for]` pair) is malformed and skipped like any other malformed
//!   file. A restored unit keeps its saved description for its live answers until a recipe or its
//!   finder names it again (`State::add_units`), so **a build that changes a unit's description
//!   (what its rows report, its rank) or the keys of the unit file raises [`UNIT_VERSION`]**.
//!   Version 3: providers no longer plan `Rank::Named` (a saved `Named` would outlive the change
//!   until a recipe names the unit again), and the unit file lost the activity window's key; a
//!   start that finds unit files of version 2 skips them once and loads those lists from their
//!   hosts. The entry files hold unit ids only (the recipe and the found pairs), never a
//!   description, and stay at their version.
//! - Every unit file that lists a row holds the table's copy of it: an answer or a detail that
//!   changes what a file saves of a row (the observed copy or its `named_for`) marks every unit
//!   that lists the row for saving (`ListStore::merge_answer`, `ListStore::learn_row`), and an
//!   answer that changes nothing saved marks nothing. A detail marks them only when a field a
//!   listing shares with it moved: one that names only the commits saves no unit, and a restart
//!   learns them again with the next detail. So the files agree on every row in all but the
//!   commits and what a new commit clears (checks, line counts), and neither wall times nor the
//!   order of adoption decide between them: not a clock set back between two answers, not two
//!   answers in one millisecond, not a unit that stopped listing the row after it brought the
//!   newest copy. Left, by our own choice: files of two saves can differ in the commits a detail
//!   planted, and a push only a detail saw (a row without an update time, as Azure DevOps lists
//!   them) restores with the old head and its checks until the row's first listing answers.
//! - At adoption each saved row reaches the row merge as a saved copy with its saved `named_for`;
//!   the unit's saved report does not decide how it merges. A saved copy is the table's merged
//!   copy at the file's write, so the guard's copy stands whole (`rows/merge.rs`).
//!   Units are adopted in the order their answers arrived. Left, by our own choice: a save that
//!   broke off between two files (the exit's flush ran out of time, a write failed) leaves files of
//!   two ages, and then the guard decides between them by update time and, at one update time, by
//!   the unit's ask time standing in for the copy's age, with its limits: the ask time of a unit
//!   whose row copy the guard refused (a lagging answer) or of one asked before the wall clock was
//!   set back can outrank a later table state another file holds, and at one update time and one
//!   ask time the order the answers arrived (to the millisecond, then the recipe's) decides; the
//!   restart then shows the older copy until the first live answer. Whichever copy stands, an
//!   adopted unit whose file holds another copy of a row than the table took (or another
//!   `named_for`) is marked for saving, also when another unit's live answer landed first, so
//!   the first save after the restart makes the files agree again. An entry whose unit files were
//!   skipped comes back without their records and counts as having no recipe (`holds_recipe` in
//!   `store.rs`), so the page plans it again and its units load.

use std::collections::{HashSet, hash_map};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use review_core::http::Api;
use review_core::listing::{Keep, ListUnit, Truncated, UnitId};
use review_core::{PullRequestSummary, Timestamp, WallTime};
use serde_json::{Value, json};

use super::entry::{ConnectionStamp, Entry, ListKey, Planned};
use super::rows::{Incoming, Saved};
use super::state::{State, key_of};
use super::units::{Origin, SavedMark, UnitRecord};
use crate::cache::cold::ColdTier;
use crate::cache::memory::debug_weight;

const UNIT_KIND: &str = "list-unit";
const ENTRY_KIND: &str = "list-entry";
/// The layout version of the unit files: 2 saves what the unit's rows report and each row's
/// `named_for`; 3 saves no `Rank::Named` and no activity window (module doc).
const UNIT_VERSION: u32 = 3;
/// The layout version of the entry files: 2 saves the found units as (finder, unit) pairs.
const ENTRY_VERSION: u32 = 2;
/// How often a unit whose answer time alone moved is written again: our number.
const TIME_ONLY_EVERY: Duration = Duration::from_mins(5);
/// Entries not shown for this long are not restored: our number. A list shown a week ago is
/// asked for again when it is shown; its rows would be a week old.
const RESTORE_WITHIN: Duration = Duration::from_hours(7 * 24);
/// The entry files read at most: our number, far above what a few hundred recipes take.
const ENTRY_BYTES: u64 = 1024 * 1024;

/// A unit as it is saved and restored.
struct UnitForm {
    connection: ConnectionStamp,
    unit: ListUnit,
    rows: Vec<Saved>,
    asked_at: Option<WallTime>,
    answered_at: WallTime,
    full_at: Option<WallTime>,
    truncated: Option<Truncated>,
    page_size: Option<usize>,
}

/// An entry as it is saved and restored.
struct EntryForm {
    key: ListKey,
    recipe: Vec<UnitId>,
    /// (finder, unit), in the order the units were found.
    found: Vec<(UnitId, UnitId)>,
    keep: Keep,
    shown_at: WallTime,
}

/// What changed since the last save, taken under the store's lock.
pub(crate) struct Snapshot {
    units: Vec<UnitForm>,
    entries: Vec<EntryForm>,
}

/// What [`restore`] read, decoded and weighed.
pub struct Restored {
    units: Vec<(UnitForm, Vec<usize>)>,
    entries: Vec<EntryForm>,
}

/// The units and entries of `state` to write at `now`; marks them written.
pub(crate) fn snapshot(state: &mut State, now: WallTime) -> Snapshot {
    let State { units, rows, entries, .. } = state;
    let mut forms = Vec::new();
    for (stamp, units) in units.iter_mut() {
        for record in units.values_mut() {
            let Some(answered_at) = record.answered_at else {
                continue;
            };
            let saved = record.saved;
            let is_changed = saved.at.is_none() || saved.content != record.content;
            let is_time_due = saved.answered_at != Some(answered_at)
                && saved.at.is_none_or(|at| now.since(at) >= TIME_ONLY_EVERY);
            if !(is_changed || is_time_due) {
                continue;
            }
            record.saved = SavedMark {
                content: record.content,
                answered_at: Some(answered_at),
                at: Some(now),
            };
            forms.push(UnitForm {
                connection: stamp.clone(),
                unit: record.unit.clone(),
                rows: record.ids.iter().filter_map(|id| rows.saved(id)).collect(),
                asked_at: record.asked_at,
                answered_at,
                full_at: record.full_at,
                truncated: record.truncated,
                page_size: record.page_size,
            });
        }
    }
    let mut entry_forms = Vec::new();
    for (key, entry) in entries.iter_mut() {
        let Some(shown_at) = entry.shown_at else {
            continue;
        };
        let is_due = entry.saved.is_none_or(|(content, saved_shown)| {
            content != entry.content
                || saved_shown.is_none_or(|saved| shown_at.since(saved) >= TIME_ONLY_EVERY)
        });
        if !is_due {
            continue;
        }
        entry.saved = Some((entry.content, Some(shown_at)));
        entry_forms.push(EntryForm {
            key: key.clone(),
            recipe: entry.recipe.clone(),
            found: entry.found.pairs(),
            keep: entry.keep.clone(),
            shown_at,
        });
    }
    Snapshot { units: forms, entries: entry_forms }
}

impl Snapshot {
    /// The units it writes, and the entries with their recipes.
    #[cfg(test)]
    pub(crate) fn written(&self) -> (Vec<UnitId>, Vec<(ListKey, Vec<UnitId>)>) {
        let units = self.units.iter().map(|form| form.unit.id.clone()).collect();
        let entries =
            self.entries.iter().map(|form| (form.key.clone(), form.recipe.clone())).collect();
        (units, entries)
    }

    /// Queues the writes; each encodes on the writer thread. `unwritten` counts the units queued
    /// until the writer has written them.
    pub(crate) fn write(self, cold: &ColdTier, unwritten: &Arc<AtomicUsize>) {
        for form in self.units {
            let key = unit_file(&form.connection, &form.unit.id);
            unwritten.fetch_add(1, Ordering::SeqCst);
            let written = unwritten.clone();
            let handled = move || {
                written.fetch_sub(1, Ordering::SeqCst);
            };
            cold.write_then(UNIT_KIND, UNIT_VERSION, key, move || encode_unit(&form), handled);
        }
        for form in self.entries {
            let key = entry_file(&form.key);
            cold.write(ENTRY_KIND, ENTRY_VERSION, key, move || encode_entry(&form));
        }
    }
}

/// Reads the entries shown within a week (`RESTORE_WITHIN`) of `now` and the units they name. Reads the
/// disk and decodes: a background task only.
pub fn restore(cold: &ColdTier, now: WallTime) -> Restored {
    let entries: Vec<EntryForm> = cold
        .read_all(ENTRY_KIND, ENTRY_VERSION, ENTRY_BYTES)
        .into_iter()
        .filter_map(|(_, bytes)| decode_entry(&bytes))
        .filter(|entry| now.since(entry.shown_at) < RESTORE_WITHIN)
        .collect();
    let mut read: HashSet<String> = HashSet::new();
    let mut units = Vec::new();
    for entry in &entries {
        for id in entry.recipe.iter().chain(entry.found.iter().map(|(_, id)| id)) {
            let key = unit_file(&entry.key.connection, id);
            let Some(bytes) =
                read.insert(key.clone()).then(|| cold.read(UNIT_KIND, UNIT_VERSION, &key))
            else {
                continue;
            };
            let Some(form) = bytes.and_then(|bytes| decode_unit(&bytes)) else {
                continue;
            };
            let weights = form.rows.iter().map(|saved| debug_weight(saved.row())).collect();
            units.push((form, weights));
        }
    }
    Restored { units, entries }
}

/// Takes `restored` into `state` at `now` (`ListStore::adopt`).
pub(crate) fn adopt(state: &mut State, restored: Restored, now: WallTime) {
    let Restored { mut units, entries } = restored;
    // In the order the units' answers arrived (stable): at one update time and one ask time the
    // file of the unit that answered later holds the later table state (module doc).
    units.sort_by_key(|(form, _)| form.answered_at);
    // Each adopted unit with the copies its file holds, checked against the table below.
    let mut adopted = Vec::new();
    for (form, weights) in units {
        if !state.is_current(&form.connection) {
            continue;
        }
        let State { units, rows, .. } = &mut *state;
        let held = units.entry(form.connection.clone()).or_default();
        let record =
            held.entry(form.unit.id.clone()).or_insert_with(|| UnitRecord::new(form.unit.clone()));
        if record.origin.is_some() {
            continue;
        }
        let asked = form.asked_at.unwrap_or(form.answered_at);
        record.ids.clear();
        let mut copies = Vec::with_capacity(form.rows.len());
        for (saved, weight) in form.rows.into_iter().zip(weights) {
            let key = key_of(&form.connection, saved.row());
            copies.push((key.clone(), saved.clone()));
            rows.observe(&key, Incoming::Saved(saved), asked, weight, now);
            record.ids.push(key);
        }
        adopted.push((form.connection.clone(), form.unit.id.clone(), copies));
        record.weigh(rows);
        record.asked_at = form.asked_at;
        record.answered_at = Some(form.answered_at);
        record.full_at = form.full_at;
        record.truncated = form.truncated;
        record.page_size = form.page_size;
        record.origin = Some(Origin::Restored);
        record.saved = SavedMark {
            content: record.content,
            answered_at: Some(form.answered_at),
            at: Some(form.answered_at),
        };
    }
    // A file whose copy of a row is not the table's (the guard refused it, or another file's copy
    // or a live answer replaced it) is written again at the first save (module doc).
    let State { units, rows, .. } = &mut *state;
    for (connection, id, copies) in adopted {
        let is_stale = copies.into_iter().any(|(key, saved)| rows.saved(&key) != Some(saved));
        if is_stale
            && let Some(record) = units.get_mut(&connection).and_then(|held| held.get_mut(&id))
        {
            record.content += 1;
        }
    }
    for form in entries {
        if !state.is_current(&form.key.connection) {
            continue;
        }
        let EntryForm { key, recipe, found, keep, shown_at } = form;
        let held = state.units.get(&key.connection);
        let found: Vec<(UnitId, UnitId)> = found
            .into_iter()
            .filter(|(_, id)| held.is_some_and(|held| held.contains_key(id)))
            .collect();
        // A held entry (the page planned it before the restore landed) stays unwritten: its file
        // may hold another recipe, keep or shown time, so the next save writes it once.
        // A plan that is not final sets nothing over a recipe (`ListStore::set_recipe`), also when
        // it came first: the saved recipe, whose units bring their rows, replaces it, when every
        // unit it names came back with its record; the units the plan awaits stay beside it. One
        // without them would name units nothing loads, so the waiting plan stays.
        let is_usable = recipe.iter().all(|id| held.is_some_and(|held| held.contains_key(id)));
        let is_held = state.entries.contains_key(&key);
        let entry = match state.entries.entry(key) {
            hash_map::Entry::Occupied(held) => {
                let entry = held.into_mut();
                if entry.planned != Planned::Final && is_usable {
                    entry.plan(recipe, keep);
                }
                entry
            }
            hash_map::Entry::Vacant(vacant) => {
                let mut entry = Entry::new(recipe, keep);
                entry.shown_at = Some(shown_at);
                vacant.insert(entry)
            }
        };
        entry.adopt_found(&found);
        if !is_held {
            entry.saved = Some((entry.content, entry.shown_at));
        }
    }
}

fn unit_file(connection: &ConnectionStamp, unit: &UnitId) -> String {
    format!("{}|{}|{unit}", connection.id, connection.digest)
}

fn entry_file(key: &ListKey) -> String {
    let repository = key.repository.as_deref().unwrap_or("*");
    let ListKey { connection, scope, state, .. } = key;
    format!("{}|{}|{scope:?}|{state:?}|{repository}", connection.id, connection.digest)
}

fn millis(at: Option<WallTime>) -> Option<i64> {
    at.map(WallTime::unix_millis)
}

fn api_text(api: Api) -> &'static str {
    match api {
        Api::Rest => "rest",
        Api::GraphQl => "graphql",
    }
}

fn encode_unit(form: &UnitForm) -> Option<Vec<u8>> {
    // Each row with the time its reviewers were named for: `[row, named_for]`.
    let rows: Vec<(&PullRequestSummary, Option<Timestamp>)> =
        form.rows.iter().map(|saved| (saved.row(), saved.named_for())).collect();
    let unit = &form.unit;
    let value = json!({
        "connection": { "id": form.connection.id, "digest": form.connection.digest },
        "unit": {
            "id": unit.id.as_str(),
            "label": unit.label,
            "rank": unit.rank,
            "api": api_text(unit.api),
            "kind": unit.kind,
            "repository": unit.repository,
            "batch": unit.batch,
            "reports": unit.reports,
        },
        "asked_at": millis(form.asked_at),
        "answered_at": form.answered_at.unix_millis(),
        "full_at": millis(form.full_at),
        "truncated": form.truncated,
        "page_size": form.page_size,
        "rows": rows,
    });
    serde_json::to_vec(&value).ok()
}

fn encode_entry(form: &EntryForm) -> Option<Vec<u8>> {
    fn ids(ids: &[UnitId]) -> Vec<&str> {
        ids.iter().map(UnitId::as_str).collect()
    }
    let value = json!({
        "connection": { "id": form.key.connection.id, "digest": form.key.connection.digest },
        "scope": form.key.scope,
        "state": form.key.state,
        "repository": form.key.repository,
        "keep": form.keep,
        "recipe": ids(&form.recipe),
        "found": form.found.iter().map(|(finder, unit)| [finder.as_str(), unit.as_str()]).collect::<Vec<_>>(),
        "shown_at": form.shown_at.unix_millis(),
    });
    serde_json::to_vec(&value).ok()
}

fn decode_unit(bytes: &[u8]) -> Option<UnitForm> {
    let mut value: Value = serde_json::from_slice(bytes).ok()?;
    let time =
        |field: &str| value.get(field).and_then(Value::as_i64).map(WallTime::from_unix_millis);
    let (asked_at, answered_at, full_at) =
        (time("asked_at"), time("answered_at")?, time("full_at"));
    let field = |field: &str| value.get(field).cloned().unwrap_or(Value::Null);
    let truncated: Option<Truncated> = serde_json::from_value(field("truncated")).ok()?;
    let page_size: Option<usize> = serde_json::from_value(field("page_size")).ok()?;
    let connection = decode_stamp(value.get("connection")?)?;
    let unit = decode_list_unit(value.get("unit")?)?;
    // A row that is not such a pair does not decode, so the file is skipped (module doc).
    let rows: Vec<(PullRequestSummary, Option<Timestamp>)> =
        serde_json::from_value(value.get_mut("rows").map(Value::take)?).ok()?;
    Some(UnitForm {
        connection,
        unit,
        rows: rows.into_iter().map(|(row, named_for)| Saved::decoded(row, named_for)).collect(),
        asked_at,
        answered_at,
        full_at,
        truncated,
        page_size,
    })
}

fn decode_list_unit(value: &Value) -> Option<ListUnit> {
    let text = |field: &str| value.get(field).and_then(Value::as_str);
    let api = match text("api")? {
        "rest" => Api::Rest,
        "graphql" => Api::GraphQl,
        _ => return None,
    };
    Some(ListUnit {
        id: UnitId::new(text("id")?),
        label: text("label")?.to_owned(),
        rank: serde_json::from_value(value.get("rank")?.clone()).ok()?,
        api,
        kind: serde_json::from_value(value.get("kind")?.clone()).ok()?,
        repository: serde_json::from_value(value.get("repository")?.clone()).ok()?,
        batch: usize::try_from(value.get("batch")?.as_u64()?).ok()?,
        reports: serde_json::from_value(value.get("reports")?.clone()).ok()?,
    })
}

fn decode_entry(bytes: &[u8]) -> Option<EntryForm> {
    let value: Value = serde_json::from_slice(bytes).ok()?;
    let ids = |field: &str| -> Option<Vec<UnitId>> {
        let ids = value.get(field)?.as_array()?;
        ids.iter().map(|id| id.as_str().map(UnitId::new)).collect()
    };
    let key = ListKey {
        connection: decode_stamp(value.get("connection")?)?,
        scope: serde_json::from_value(value.get("scope")?.clone()).ok()?,
        state: serde_json::from_value(value.get("state")?.clone()).ok()?,
        repository: serde_json::from_value(value.get("repository")?.clone()).ok()?,
    };
    Some(EntryForm {
        key,
        recipe: ids("recipe")?,
        found: decode_pairs(value.get("found")?)?,
        keep: serde_json::from_value(value.get("keep")?.clone()).ok()?,
        shown_at: WallTime::from_unix_millis(value.get("shown_at")?.as_i64()?),
    })
}

/// `[[finder, unit], ...]`.
fn decode_pairs(value: &Value) -> Option<Vec<(UnitId, UnitId)>> {
    let pair = |pair: &Value| match pair.as_array()?.as_slice() {
        [finder, unit] => Some((UnitId::new(finder.as_str()?), UnitId::new(unit.as_str()?))),
        _ => None,
    };
    value.as_array()?.iter().map(pair).collect()
}

fn decode_stamp(value: &Value) -> Option<ConnectionStamp> {
    let text = |field: &str| value.get(field).and_then(Value::as_str);
    Some(ConnectionStamp::new(text("id")?, text("digest")?))
}

#[cfg(test)]
#[path = "persist_tests.rs"]
mod tests;
