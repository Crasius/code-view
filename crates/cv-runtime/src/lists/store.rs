//! [`ListStore`]: the handle every list reader and writer shares (module doc of [`super`]).
//!
//! One mutex guards the state. It is held for a merge or a read only: never across an `await`,
//! never for disk or JSON work, never while the clock is read (a test clock may take egui's
//! context lock). Rows are decoded and weighed by the caller's task before the lock is taken.
//! The state behind the lock and its memory budget are in `state.rs`.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use review_core::listing::{ListUnit, Listed, ListedStatus, UnitId, UnitRows};
use review_core::{CheckState, Clock, ProviderError, PullRequestSummary, WallTime};

pub use self::facts::UnitFacts;
use super::entry::{ConnectionStamp, Entry, ListKey, ListView, Planned, UnitKey};
use super::leases::Lease;
use super::persist::{self, Restored};
use super::policy::SHOWN;
use super::rows::{
    AskUnder, Brought, DetailBy, Guard, HeldStatus, Incoming, Observation, Overlay, StatusPart,
    Under, Via, is_shared_moved,
};
use super::state::{State, key_of};
use super::units::{Answered, Want};
use crate::cache::cold::ColdTier;
use crate::cache::memory::debug_weight;
use crate::route::PullRequestKey;

mod facts;
mod search;

/// What became of an answer or a failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Merged {
    Taken,
    /// The fetch was sent before the answer the unit holds: nothing changed.
    Refused,
    /// The store holds no such unit (its connection left, or it was never planned).
    Unknown,
}

/// The store's change count and the row statuses' own (`rows/status.rs`), read together: what a
/// list read of the statuses needs reading again only when either moved.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Marks {
    pub changes: u64,
    pub statuses: u64,
}

/// The lists' shared state; cheap to clone, every clone the same store.
#[derive(Clone)]
pub struct ListStore {
    state: Arc<Mutex<State>>,
    clock: Arc<dyn Clock>,
    /// Units saved and not yet written by the disk tier's writer ([`Self::unwritten`]).
    unwritten: Arc<AtomicUsize>,
}

impl ListStore {
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self { state: Arc::default(), clock, unwritten: Arc::default() }
    }

    /// The connections as configured now: everything of another stamp leaves. True when a list
    /// left with it: a page that keeps the key sets its recipe again.
    pub fn set_connections(&self, stamps: &[ConnectionStamp]) -> bool {
        let mut state = self.lock();
        let kept: HashSet<ConnectionStamp> = stamps.iter().cloned().collect();
        let entries = state.entries.len();
        state.units.retain(|stamp, _| kept.contains(stamp));
        state.entries.retain(|key, _| kept.contains(&key.connection));
        state.leases.retain(|key| kept.contains(&key.connection));
        state.connections = Some(kept);
        state.prune();
        state.touch();
        state.entries.len() != entries
    }

    /// The units `listed` plans for `key` ([`Self::set_recipes`] with one plan).
    pub fn set_recipe(&self, key: &ListKey, listed: Listed) {
        self.set_recipes(vec![(key.clone(), listed)]);
    }

    /// The units each plan names for its key, under one lock, with one prune at the end (a start
    /// in "Created by me" brings the final plans of every starred list in one frame). New units
    /// join, known ones take the new label and rank. The units answers found stay while a unit of
    /// the new recipe still reaches them as their finder; the others leave with their rows
    /// (`Entry::plan`). A plan that is not final (`Listed::awaits`: the provider waits for an
    /// answer, GitHub for the login) keeps the units it awaits beside the recipe, in memory only
    /// (`Entry::await_units`), so no entry file names them; it sets a recipe only where none is
    /// (`holds_recipe`) and never replaces one, so a recipe a start restored keeps its rows until
    /// the final plan comes, and over a held recipe it adds only the units it awaits
    /// (`await_beside`), so the answer that makes the plan final comes. A final plan ends the wait;
    /// one equal to the held recipe moves no saved form. A recipe of a connection that left is
    /// dropped.
    pub fn set_recipes(&self, plans: Vec<(ListKey, Listed)>) {
        let mut state = self.lock();
        let mut is_replaced = false;
        for (key, listed) in plans {
            is_replaced |= plan(&mut state, &key, listed);
        }
        if is_replaced {
            state.prune();
        }
    }

    /// The list of `key` has a recipe (`holds_recipe`); the cv-runtime tests' view of the rule.
    #[cfg(test)]
    pub(crate) fn has_recipe(&self, key: &ListKey) -> bool {
        holds_recipe(&self.lock(), key)
    }

    /// What a save now would write (and marks it written, as [`Self::save`] does).
    #[cfg(test)]
    pub(crate) fn snapshot(&self) -> persist::Snapshot {
        let now = self.clock.wall();
        persist::snapshot(&mut self.lock(), now)
    }

    /// How often the store pruned its units and rows.
    #[cfg(test)]
    pub(crate) fn prunes(&self) -> usize {
        self.lock().prunes
    }

    /// The list of `key` has a recipe (`holds_recipe`) from a final plan of this run.
    #[cfg(any(test, feature = "test-support"))]
    pub fn has_final_recipe(&self, key: &ListKey) -> bool {
        let state = self.lock();
        let is_final = state.entries.get(key).is_some_and(|entry| entry.planned == Planned::Final);
        is_final && holds_recipe(&state, key)
    }

    /// Of `keys`, the lists a page plans now (`needs_plan`), under one lock; a frame whose lists
    /// need none copies no key.
    pub fn unplanned<'a>(&self, keys: impl IntoIterator<Item = &'a ListKey>) -> Vec<ListKey> {
        let state = self.lock();
        keys.into_iter().filter(|key| needs_plan(&state, key)).cloned().collect()
    }

    /// The list of `key` is planned now (`needs_plan`).
    pub fn needs_plan(&self, key: &ListKey) -> bool {
        needs_plan(&self.lock(), key)
    }

    /// Every list of `connection` is planned again, once ([`Planned::Not`]): its connection was
    /// saved, and a new token can belong to another account, whose final plan differs (GitHub's
    /// "Created by me" keeps rows by the login). A plan equal to the held one moves nothing.
    pub fn replan(&self, connection: &ConnectionStamp) {
        let mut state = self.lock();
        let entries = state.entries.iter_mut().filter(|(key, _)| key.connection == *connection);
        for (_, entry) in entries {
            entry.planned = Planned::Not;
        }
    }

    /// Replaces `holder`'s whole lease set. The owner's wants of the units only the old set reached
    /// are no longer the owner's (module doc of `leases.rs`). Its leases of a shown card
    /// ([`SHOWN`], or the owner's own class) count as showing their lists; a kept or background
    /// lease does not, nor does another holder's: the eviction order and the restore window
    /// follow the last time a list was really shown.
    pub fn set_leases(&self, holder: &str, leases: Vec<Lease>) {
        let now = self.clock.wall();
        let mut state = self.lock();
        if let Some(before) = state.leases.set(holder, leases) {
            let tick = state.touch();
            state.release_wants(&before, tick);
            state.evict();
        }
        let State { leases, entries, .. } = &mut *state;
        for lease in leases.of(holder).iter().filter(|lease| lease.class <= SHOWN) {
            if let Some(entry) = entries.get_mut(&lease.key) {
                entry.shown_at = Some(now);
            }
        }
    }

    /// What the list of `key` shows now; `None` before its recipe is set. Reading it counts as
    /// showing it.
    pub fn view(&self, key: &ListKey) -> Option<Arc<ListView>> {
        self.read_view(key, true)
    }

    /// What the list of `key` shows now, read for a page kept while another one shows; `None`
    /// before its recipe is set. Reading it does not count as showing it: the order of eviction
    /// and the saved entry stay those of the page the user last saw.
    pub fn view_kept(&self, key: &ListKey) -> Option<Arc<ListView>> {
        self.read_view(key, false)
    }

    fn read_view(&self, key: &ListKey, is_shown: bool) -> Option<Arc<ListView>> {
        let now = self.clock.wall();
        let mut state = self.lock();
        state.expire(now);
        let State { tick, rows, units, entries, .. } = &mut *state;
        let entry = entries.get(key)?;
        // Built from borrows of the store: the other entries bring a role list's known rows.
        let fresh = (!entry.is_built_at(*tick))
            .then(|| entry.build(key, units.get(&key.connection), rows, entries));
        let entry = entries.get_mut(key)?;
        if is_shown {
            entry.shown_at = Some(now);
        }
        Some(entry.view(*tick, fresh).clone())
    }

    /// The units the list of `key` names now, the found ones included; none before its recipe is
    /// set. Reading them does not count as showing the list. The slice is shared until the units
    /// change (`Entry::unit_keys`): a card reads it every frame.
    pub fn units_of(&self, key: &ListKey) -> Arc<[UnitKey]> {
        let mut state = self.lock();
        state.entries.get_mut(key).map_or_else(|| Arc::from([]), |entry| entry.unit_keys(key))
    }

    /// Every unit of the list of `key` had a fetch sent at or after `since` land, answered or
    /// failed: a want made at `since` is served. False before its recipe is set. Reading it does
    /// not count as showing the list.
    pub fn is_served(&self, key: &ListKey, since: WallTime) -> bool {
        let state = self.lock();
        let (Some(entry), Some(units)) = (state.entries.get(key), state.units.get(&key.connection))
        else {
            return false;
        };
        entry.units().all(|id| {
            units.get(id).is_some_and(|record| {
                let failed = record.error.as_ref().map(|error| error.asked);
                record.asked_at.max(failed).is_some_and(|asked| asked >= since)
            })
        })
    }

    /// A unit of the list of `key` waits for a load the owner asked for. Reading it does not
    /// count as showing the list.
    pub fn is_checking(&self, key: &ListKey) -> bool {
        let state = self.lock();
        let (Some(entry), Some(units)) = (state.entries.get(key), state.units.get(&key.connection))
        else {
            return false;
        };
        entry.units().filter_map(|id| units.get(id)?.pending).any(|pending| pending.want.by_user)
    }

    /// The version of the view of `key`, 0 before its recipe is set; a page reads the view again
    /// when it moved.
    pub fn version(&self, key: &ListKey) -> u64 {
        self.view(key).map_or(0, |view| view.version)
    }

    /// A counter that moves with every change of the store; facts need reading again only when it
    /// moved.
    pub fn changes(&self) -> u64 {
        self.lock().tick
    }

    /// The change count and the statuses' count, under one lock, without a clock read.
    pub fn marks(&self) -> Marks {
        let state = self.lock();
        Marks { changes: state.tick, statuses: state.rows.status_rev() }
    }

    /// Takes in one status answer: the part of each row it asked for (module doc of
    /// `rows/status.rs`). Weighed before the lock; moves the statuses' count, never a unit's
    /// content or a row's copy, so nothing is saved for it. The change count moves only where a
    /// status that names reviewers ended a write of the user's and so changed a row lists show
    /// (`rows/overlays.rs`, rule 2).
    pub fn learn_status(&self, parts: Vec<(PullRequestKey, StatusPart)>) {
        let now = self.clock.wall();
        let weighed: Vec<(PullRequestKey, Arc<StatusPart>, usize)> = parts
            .into_iter()
            .map(|(key, part)| {
                let weight = debug_weight(&part);
                (key, Arc::new(part), weight)
            })
            .collect();
        let mut state = self.lock();
        let mut is_shown = false;
        for (key, part, weight) in weighed {
            is_shown |= state.rows.learn_status(&key, part, weight, now);
        }
        if is_shown {
            state.touch();
        }
    }

    /// The statuses of `keys`, in their order, with the marks they were read at; one lock.
    pub fn statuses(&self, keys: &[PullRequestKey]) -> (Marks, Vec<Option<HeldStatus>>) {
        let state = self.lock();
        let marks = Marks { changes: state.tick, statuses: state.rows.status_rev() };
        (marks, keys.iter().map(|key| state.rows.status(key)).collect())
    }

    /// What a status request for `keys` would leave under, in their order: per row the held
    /// status's ask time and the head; `None` for a row the table does not hold.
    pub fn status_asks(&self, keys: &[PullRequestKey]) -> Vec<Option<AskUnder>> {
        let state = self.lock();
        keys.iter().map(|key| state.rows.status_ask(key)).collect()
    }

    /// The row of `key` as lists show it.
    pub fn row(&self, key: &PullRequestKey) -> Option<Arc<PullRequestSummary>> {
        self.expired().rows.shown(key).cloned()
    }

    /// When the copy held for `key` was asked for, and where it came from.
    pub fn observation(&self, key: &PullRequestKey) -> Option<Observation> {
        self.expired().rows.observation(key)
    }

    /// The update time a full reviewer report named the held reviewers of `key` for.
    #[cfg(test)]
    pub(crate) fn named_for(&self, key: &PullRequestKey) -> Option<review_core::Timestamp> {
        self.lock().rows.saved(key).and_then(|saved| saved.named_for())
    }

    /// Up to `limit` rows, one per pull request, where `text` (any case) is in the title, author,
    /// repository or a label, or is the number (with or without `#`/`!`). The rows of that number
    /// lead and are never cut, then titles that start with the text, then the newest created
    /// (`SearchRank`); the ranking runs before the cut, and only the rows kept are cloned. Every row is
    /// still looked at: a caller that asks every frame keeps its results while [`Self::changes`]
    /// stands still.
    pub fn search(
        &self,
        text: &str,
        limit: usize,
    ) -> Vec<(PullRequestKey, Arc<PullRequestSummary>)> {
        search::search(&self.expired(), text, limit)
    }

    /// Takes in the answer of `unit` to a fetch sent at `asked`. When it changed what a unit file
    /// saves of a row, every unit that lists the row is saved again with it, as [`Self::learn_row`]
    /// does for a detail; an answer that changes nothing saved marks nothing. The statuses it
    /// brought travel with their rows' copies and are learned under `asked` (`rows/status.rs`).
    pub fn merge_answer(&self, unit: &UnitKey, asked: WallTime, answer: UnitRows) -> Merged {
        let now = self.clock.wall();
        let UnitRows { rows, kind, truncated, page_size, found, access, statuses } = answer;
        let brought = brought_statuses(statuses, &rows, asked);
        let weighed: Vec<(PullRequestKey, usize, PullRequestSummary, Option<Brought>)> = rows
            .into_iter()
            .zip(brought)
            .map(|(row, brought)| {
                (key_of(&unit.connection, &row), debug_weight(&row), row, brought)
            })
            .collect();
        let mut state = self.lock();
        state.expire(now);
        let tick = state.touch();
        let State { units, rows, .. } = &mut *state;
        let Some(record) =
            units.get_mut(&unit.connection).and_then(|units| units.get_mut(&unit.unit))
        else {
            return Merged::Unknown;
        };
        if record.is_older(asked, now) {
            return Merged::Refused;
        }
        let reports = record.unit.reports;
        let mut ids = Vec::with_capacity(weighed.len());
        // A change of the time a row's reviewers were named for alone is a change of the unit's
        // disk form, not of what the lists show (module doc of `rows/merge.rs`).
        let mut saved = HashSet::new();
        for (key, weight, row, brought) in weighed {
            let incoming = Incoming::Listed(row, reports, brought);
            if rows.observe(&key, incoming, asked, weight, now).is_saved {
                saved.insert(key.clone());
            }
            ids.push(key);
        }
        record.answered(asked, now, Answered { ids, kind, truncated, page_size, access }, tick);
        record.weigh(rows);
        // Every unit that lists a row whose saved form moved, the answering one included, is
        // saved again with the table's copy, so the files one save writes agree (`persist.rs`).
        if !saved.is_empty() {
            let listing = units.get_mut(&unit.connection).into_iter().flat_map(HashMap::values_mut);
            for record in listing.filter(|record| record.ids.iter().any(|id| saved.contains(id))) {
                record.content += 1;
            }
        }
        state.take_found(unit, found, kind, tick);
        // A row the answer left may be listed by no unit any more (`rows/overlays.rs`, rule 3).
        state.end_unlisted(now);
        state.evict();
        Merged::Taken
    }

    /// Takes in the failure of `unit`'s fetch sent at `asked`: its rows and age stay.
    pub fn fail_unit(&self, unit: &UnitKey, asked: WallTime, error: ProviderError) -> Merged {
        let now = self.clock.wall();
        let mut state = self.lock();
        let tick = state.touch();
        let Some(record) = state.unit_mut(unit) else {
            return Merged::Unknown;
        };
        if record.is_older(asked, now) {
            return Merged::Refused;
        }
        record.failed(asked, now, error, tick);
        Merged::Taken
    }

    /// The sign-in of `connection` was saved again (a new token, a renewal that landed): its units
    /// refused with a sign-in failure lose that failure and are asked for a load with `want`, so a
    /// lease that reaches them loads them once more without the owner's retry. The units of
    /// `flying` (their fetch, sent with the old sign-in, still runs) get the want too: a refusal
    /// they land afterwards is retried once. Nothing of the token is read: the caller says it
    /// changed.
    pub fn forget_refusals(&self, connection: &ConnectionStamp, flying: &[UnitKey], want: Want) {
        let now = self.clock.wall();
        let mut state = self.lock();
        let rev = state.tick + 1;
        let Some(units) = state.units.get_mut(connection) else {
            return;
        };
        let mut is_changed = false;
        for (id, record) in units.iter_mut() {
            let is_flying =
                flying.iter().any(|key| key.connection == *connection && key.unit == *id);
            is_changed |= record.forget_refusal(want, now, rev, is_flying);
        }
        if is_changed {
            state.touch();
        }
    }

    /// Takes in the row of a detail `by` read, asked for at `asked` ([`super::detail_row`]): it
    /// changes only what a detail owns of a row the table holds (a row a unit names, or one a
    /// write of the user's still waits on), and stores nothing for any other pull request (module
    /// doc of `rows/merge.rs`). In this order:
    ///
    /// 1. A detail asked after now is refused: the wall clock was set back since its request (a
    ///    read-ahead can land long after it left, behind a page visit).
    /// 2. A row the table does not hold: nothing.
    /// 3. The merge guard decides; a detail it refuses changes nothing.
    /// 4. When a field a listing shares with a detail moved, every unit that lists the row is
    ///    saved again with it, so a restart does not bring back the copy before it; commits alone
    ///    save no unit (`persist.rs`). The units' ask and answer times stay.
    /// 5. The change count moves when the copy lists show changed, when a unit is to be saved,
    ///    or when the page's read took the row over (the lists look whether a marked row was seen
    ///    there); a read-ahead that showed nothing new moves nothing.
    pub fn learn_row(
        &self,
        key: &PullRequestKey,
        row: PullRequestSummary,
        by: DetailBy,
        asked: WallTime,
    ) {
        let weight = debug_weight(&row);
        let now = self.clock.wall();
        if asked > now {
            return;
        }
        let mut state = self.lock();
        let Some(before) = state.rows.observed(key).cloned() else {
            return;
        };
        let taken = state.rows.observe(key, Incoming::Detail(row, by), asked, weight, now);
        if taken.guard != Guard::Took {
            return;
        }
        let is_saved =
            state.rows.observed(key).is_some_and(|after| is_shared_moved(&before, after));
        if is_saved {
            let listing = state.units.values_mut().flat_map(HashMap::values_mut);
            for record in listing.filter(|record| record.ids.contains(key)) {
                record.content += 1;
            }
        }
        if taken.is_shown || is_saved || by == DetailBy::Page {
            state.touch();
        }
    }

    /// The pull request page opened over the read-ahead's fresh detail of `key` without asking its
    /// own: the row's last copy, when that detail is it, counts as the page's (`Rows::seen_on_page`),
    /// and the change count moves so the lists look whether a marked row was seen.
    pub fn seen_on_page(&self, key: &PullRequestKey) {
        let mut state = self.lock();
        if state.rows.seen_on_page(key) {
            state.touch();
        }
    }

    /// Lays a write of the user's on its row (`rows/overlays.rs`), and asks every unit
    /// that lists the row with `want` for a load sent after the write: its answer shows the write
    /// before the overlay expires. At the expiry those units are asked once more, and the overlay
    /// stays until an answer that can carry what it wrote ends it (`rows/overlays.rs`), so the row
    /// does not fall back to an answer that still lagged or cannot show the write.
    pub fn overlay(&self, overlay: Overlay, want: Want) {
        let mut state = self.lock();
        let tick = state.touch();
        let (row, written) = (overlay.row.clone(), overlay.written);
        state.rows.add_overlay(overlay, want);
        for record in state.units.values_mut().flat_map(HashMap::values_mut) {
            if record.ids.contains(&row) {
                record.want(want, written, tick);
            }
        }
    }

    /// The owner reloaded by hand: every row takes the host's word.
    pub fn retire_overlays(&self) {
        let mut state = self.lock();
        state.rows.retire_overlays();
        state.touch();
    }

    /// Asks for a load of every unit of the lists `keys` name, at `now`.
    pub fn want(&self, keys: &[ListKey], want: Want, now: WallTime) {
        let mut state = self.lock();
        let tick = state.touch();
        let State { units, entries, .. } = &mut *state;
        for key in keys {
            let (Some(entry), Some(units)) = (entries.get(key), units.get_mut(&key.connection))
            else {
                continue;
            };
            for id in entry.units() {
                if let Some(record) = units.get_mut(id) {
                    record.want(want, now, tick);
                }
            }
        }
    }

    /// Asks for a load of `units` alone, at `now`: a retry of one source leaves the other units of
    /// its lists as they are.
    pub fn want_units(&self, units: &[UnitKey], want: Want, now: WallTime) {
        let mut state = self.lock();
        let tick = state.touch();
        for unit in units {
            if let Some(record) = state.unit_mut(unit) {
                record.want(want, now, tick);
            }
        }
    }

    /// What the policy reads about every unit the store holds, the loads an overlay at its expiry
    /// asks for included. A `Favorite` or `Rest` unit whose repository a lease that reaches it
    /// names counts as `Named` while that lease holds it (the overview's repository filter, the
    /// repository page): it loads first within its class and at the interval of the owner's own
    /// lists. Its record keeps the rank its recipe gave; no provider plans `Named`, so this is the
    /// only place a unit becomes it.
    pub fn facts(&self) -> Vec<UnitFacts> {
        facts::of(&self.expired())
    }

    /// Queues what changed since the last save for the disk tier; the encoding runs on its
    /// writer thread.
    pub fn save(&self, cold: &ColdTier) {
        let now = self.clock.wall();
        let snapshot = persist::snapshot(&mut self.lock(), now);
        snapshot.write(cold, &self.unwritten);
    }

    /// The units queued by [`Self::save`] that the disk tier's writer has not written yet.
    pub fn unwritten(&self) -> usize {
        self.unwritten.load(Ordering::SeqCst)
    }

    /// Takes in what [`persist::restore`] read: units the store holds no newer answer of, and
    /// entries. An entry it holds no recipe of joins; a held entry whose plan is not final takes
    /// the saved recipe when every unit that recipe names came back with its record, and keeps the
    /// units its plan awaits beside it (`persist::adopt`).
    pub fn adopt(&self, restored: Restored) {
        let now = self.clock.wall();
        let mut state = self.lock();
        persist::adopt(&mut state, restored, now);
        state.touch();
        state.evict();
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The state with the overlays brought to now (`State::expire`): those that reached their
    /// expiry asked their units once more, and those that ended gone with the rows only they kept;
    /// the clock is read before the lock is taken.
    fn expired(&self) -> MutexGuard<'_, State> {
        let now = self.clock.wall();
        let mut state = self.lock();
        state.expire(now);
        state
    }
}

/// The list of `key` has a recipe: [`ListStore::set_recipe`] set one, or the saved units brought
/// it, no change of its connection and no eviction dropped it since, and every unit it names has a
/// record. An entry restored without its unit files (skipped as another layout version, or
/// damaged, or a unit that never answered, since only answered units are saved) has none until it
/// is planned again: its units would have no record, so nothing would ever load them. The cost
/// grows with the list's own units only.
fn holds_recipe(state: &State, key: &ListKey) -> bool {
    let held = state.units.get(&key.connection);
    state
        .entries
        .get(key)
        .is_some_and(|entry| entry.units().all(|id| held.is_some_and(|held| held.contains_key(id))))
}

/// The list of `key` is planned now: its connection is current, and it has no recipe
/// (`holds_recipe`), or this run has not planned it ([`Planned::Not`]: restored, or its connection
/// was saved), or its last plan waited and a unit that plan awaits answered or failed since. A
/// final plan is not planned again, also when another holder of the key asks: a key's final plan
/// is one plan (its ask comes from the key alone). A waiting one is not planned while nothing it
/// awaits landed: the provider's plan changes with an answer it awaits (GitHub's `login` unit;
/// its client may also learn the user from another read, and the unit then answers from memory at
/// its next load, which plans the list again).
fn needs_plan(state: &State, key: &ListKey) -> bool {
    if !state.is_current(&key.connection) {
        return false;
    }
    let Some(entry) = state.entries.get(key) else {
        return true;
    };
    if !holds_recipe(state, key) {
        return true;
    }
    match &entry.planned {
        Planned::Not => true,
        Planned::Final => false,
        Planned::Waiting { awaits, at } => {
            let units = state.units.get(&key.connection);
            let landed =
                |id: &UnitId| units.and_then(|units| units.get(id)).map(|unit| unit.landed);
            awaits.iter().any(|id| landed(id).is_some_and(|landed| landed > *at))
        }
    }
}

/// Plans `listed` for `key` ([`ListStore::set_recipes`]); true when it set the recipe, so the
/// caller prunes once its plans are in.
fn plan(state: &mut State, key: &ListKey, listed: Listed) -> bool {
    if !state.is_current(&key.connection) {
        return false;
    }
    let is_final = listed.is_final();
    let Listed { units, keep, awaits } = listed;
    if !is_final && holds_recipe(state, key) {
        await_beside(state, key, units, awaits);
        return false;
    }
    let tick = state.touch();
    let (awaited, recipe): (Vec<UnitId>, Vec<UnitId>) =
        units.iter().map(|unit| unit.id.clone()).partition(|id| awaits.contains(id));
    state.add_units(&key.connection, units, tick);
    let entry =
        state.entries.entry(key.clone()).or_insert_with(|| Entry::new(Vec::new(), keep.clone()));
    entry.plan(recipe, keep);
    entry.await_units(awaited);
    entry.planned = if is_final { Planned::Final } else { Planned::Waiting { awaits, at: tick } };
    true
}

/// A plan that is not final over the held recipe of `key` ([`ListStore::set_recipes`]): the units
/// it awaits that the list lacks join beside the recipe, so their answer comes and the provider's
/// next plan is final; the recipe's own units and keep stay, and so does its saved form. GitHub's
/// `login` unit beside a restored shared recipe: without it nothing would ask the login, and the
/// list would never have a final plan. A list that names them already moves nothing.
fn await_beside(state: &mut State, key: &ListKey, units: Vec<ListUnit>, awaits: Vec<UnitId>) {
    let Some(entry) = state.entries.get(key) else {
        return;
    };
    let missing: Vec<ListUnit> = units
        .into_iter()
        .filter(|unit| awaits.contains(&unit.id) && !entry.names(&unit.id))
        .collect();
    let mut awaited = entry.awaited().to_vec();
    let at = if missing.is_empty() {
        state.tick
    } else {
        awaited.extend(missing.iter().map(|unit| unit.id.clone()));
        let tick = state.touch();
        state.add_units(&key.connection, missing, tick);
        tick
    };
    if let Some(entry) = state.entries.get_mut(key) {
        entry.await_units(awaited);
        entry.planned = Planned::Waiting { awaits, at };
    }
}

/// The statuses a listing asked at `asked` brought, weighed before the lock: one slot per row of
/// the answer, in its order, `None` where it brought none; a status of no row of the answer is
/// dropped. Each is asked under its row as the listing answered it (`Via::Listing`).
fn brought_statuses(
    statuses: Vec<ListedStatus>,
    rows: &[PullRequestSummary],
    asked: WallTime,
) -> Vec<Option<Brought>> {
    let mut brought: Vec<Option<Brought>> = rows.iter().map(|_| None).collect();
    for listed in statuses {
        let slot = rows.iter().zip(brought.iter_mut()).find(|(row, _)| {
            row.number == listed.number && row.repository_key == listed.repository_key
        });
        let Some((row, slot)) = slot else {
            continue;
        };
        let rollup = row.checks.map(CheckState::from);
        let under = Under { head: row.head_sha.clone(), rollup, via: Via::Listing };
        let part = StatusPart { status: Some(listed.status), asked, under };
        let weight = debug_weight(&part);
        *slot = Some(Brought { part, weight });
    }
    brought
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
