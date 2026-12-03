//! [`ListStore`]: the handle every list reader and writer shares (module doc of [`super`]).
//!
//! One mutex guards the state. It is held for a merge or a read only: never across an `await`,
//! never for disk or JSON work, never while the clock is read (a test clock may take egui's
//! context lock). Rows are decoded and weighed by the caller's task before the lock is taken.
//! The state behind the lock and its memory budget are in `state.rs`.

use std::cmp;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use review_core::listing::{ListUnit, Listed, Rank, UnitId, UnitRows, Window};
use review_core::{Clock, ProviderError, PullRequestSummary, WallTime};

use super::entry::{ConnectionStamp, Entry, ListKey, ListView, UnitKey};
use super::leases::Lease;
use super::persist::{self, Restored};
use super::policy::SHOWN;
use super::rows::{AskUnder, HeldStatus, Incoming, Observation, Overlay, StatusPart};
use super::state::{State, key_of};
use super::units::{Answered, Origin, Pending, UnitError, Want};
use crate::cache::cold::ColdTier;
use crate::cache::memory::debug_weight;
use crate::route::PullRequestKey;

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

/// What the policy reads about one unit.
#[derive(Debug, Clone)]
pub struct UnitFacts {
    pub key: UnitKey,
    pub unit: ListUnit,
    /// The most urgent class of the leases that reach the unit; `None`: no lease, never loaded.
    pub class: Option<u8>,
    pub asked_at: Option<WallTime>,
    pub answered_at: Option<WallTime>,
    pub full_at: Option<WallTime>,
    pub error: Option<UnitError>,
    pub failures: u32,
    pub pending: Option<Pending>,
    pub origin: Option<Origin>,
    /// The window the unit's last answer applied.
    pub window: Option<Window>,
    /// The widest window the leased lists that name the unit ask for; `None` while none asks for
    /// one, which leaves the window to the provider.
    pub ask_window: Option<Window>,
    pub page_size: Option<usize>,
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

    /// The units `listed` plans for `key`, asked within `window` (the page's activity window;
    /// `None` leaves it to the provider): new units join, known ones take the new label and rank.
    /// The units answers found stay while a unit of the new recipe still reaches them as their
    /// finder; the others leave with their rows (`Entry::plan`). A recipe of a connection that
    /// left is dropped.
    pub fn set_recipe(&self, key: &ListKey, listed: Listed, window: Option<Window>) {
        let mut state = self.lock();
        if !state.is_current(&key.connection) {
            return;
        }
        let tick = state.touch();
        let Listed { units, keep } = listed;
        let recipe: Vec<UnitId> = units.iter().map(|unit| unit.id.clone()).collect();
        state.add_units(&key.connection, units, tick);
        let entry = state
            .entries
            .entry(key.clone())
            .or_insert_with(|| Entry::new(Vec::new(), keep.clone()));
        entry.window = window;
        entry.plan(recipe, keep);
        state.prune();
    }

    /// The list of `key` has a recipe: [`Self::set_recipe`] set one, or the saved units brought
    /// it, no change of its connection and no eviction dropped it since, and every unit it names
    /// has a record. An entry restored without its unit files (skipped as another layout version,
    /// or damaged, or a unit that never answered, since only answered units are saved) has none
    /// until it is planned again: its units would have no record, so nothing would ever load them.
    /// The cost grows with the list's own units only.
    pub fn has_recipe(&self, key: &ListKey) -> bool {
        let state = self.lock();
        let held = state.units.get(&key.connection);
        state.entries.get(key).is_some_and(|entry| {
            entry.units().all(|id| held.is_some_and(|held| held.contains_key(id)))
        })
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
    /// `rows/status.rs`). Weighed before the lock; moves the statuses' count only, never the change
    /// count, a unit's content or a row's copy, so nothing is saved for it.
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
        for (key, part, weight) in weighed {
            state.rows.learn_status(&key, part, weight, now);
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
        let needle = text.trim().to_lowercase();
        let number = needle.trim_start_matches(['#', '!']).parse::<u64>().ok();
        let state = self.expired();
        let mut found: Vec<Found<'_>> = state
            .rows
            .iter()
            .filter_map(|(key, row)| Some((rank(row, &needle, number)?, key, row)))
            .collect();
        let numbers = found.iter().filter(|(rank, ..)| *rank == SearchRank::Number).count();
        let kept = limit.max(numbers);
        if found.len() > kept {
            found.select_nth_unstable_by(kept, in_search_order);
            found.truncate(kept);
        }
        found.sort_by(in_search_order);
        found.into_iter().map(|(_, key, row)| (key.clone(), Arc::clone(row))).collect()
    }

    /// Takes in the answer of `unit` to a fetch sent at `asked`. When it changed what a unit file
    /// saves of a row, every unit that lists the row is saved again with it, as [`Self::learn_row`]
    /// does for a detail; an answer that changes nothing saved marks nothing.
    pub fn merge_answer(&self, unit: &UnitKey, asked: WallTime, answer: UnitRows) -> Merged {
        let now = self.clock.wall();
        let UnitRows { rows, kind, truncated, window, page_size, found, access } = answer;
        let weighed: Vec<(PullRequestKey, usize, PullRequestSummary)> = rows
            .into_iter()
            .map(|row| (key_of(&unit.connection, &row), debug_weight(&row), row))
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
        // disk form, not of what the lists show (module doc of `rows.rs`).
        let mut saved = HashSet::new();
        for (key, weight, row) in weighed {
            let incoming = Incoming::Listed(row, reports);
            if rows.observe(&key, incoming, asked, weight, now).is_saved {
                saved.insert(key.clone());
            }
            ids.push(key);
        }
        // An answer asked at or after an overlay's expiry ends it, whether the unit still lists
        // the row or listed it before (a merge leaves the open list).
        rows.settle(asked, |key| ids.contains(key) || record.ids.contains(key));
        record.answered(
            asked,
            now,
            Answered { ids, kind, truncated, window, page_size, access },
            tick,
        );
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

    /// Takes in a row the pull request page read, asked for at `asked`: it changes only what a
    /// detail owns of a row the table holds (a row a unit names, or one a write of the user's
    /// still waits on), and stores nothing for any other pull request (module doc of `rows.rs`).
    /// When it changed the held copy, every unit that lists the row is saved again with it, so a
    /// restart does not bring back the copy before it; the units' ask and answer times stay.
    pub fn learn_row(&self, key: &PullRequestKey, row: PullRequestSummary, asked: WallTime) {
        let weight = debug_weight(&row);
        let now = self.clock.wall();
        let mut state = self.lock();
        let Some(before) = state.rows.observed(key).cloned() else {
            return;
        };
        state.rows.observe(key, Incoming::Detail(row), asked, weight, now);
        if state.rows.observed(key) != Some(&before) {
            let listing = state.units.values_mut().flat_map(HashMap::values_mut);
            for record in listing.filter(|record| record.ids.contains(key)) {
                record.content += 1;
            }
        }
        state.touch();
    }

    /// Lays a write of the user's on its row (the module doc of `rows.rs`), and asks every unit
    /// that lists the row with `want` for a load sent after the write: its answer shows the write
    /// before the overlay expires. At the expiry those units are asked once more, and the overlay
    /// stays until one of them takes an answer asked after it, so the row does not fall back to an
    /// answer that still lagged.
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
    /// lists. Its record keeps the rank its recipe gave.
    pub fn facts(&self) -> Vec<UnitFacts> {
        let state = self.expired();
        let mut leased: HashMap<(&ConnectionStamp, &UnitId), (u8, Vec<&str>)> = HashMap::new();
        for lease in state.leases.iter() {
            let Some(entry) = state.entries.get(&lease.key) else {
                continue;
            };
            for id in entry.units() {
                let (class, named) =
                    leased.entry((&lease.key.connection, id)).or_insert((lease.class, Vec::new()));
                *class = (*class).min(lease.class);
                named.extend(lease.repositories.iter().map(String::as_str));
            }
        }
        // Only a leased list asks: an unshown one with a wider window does not widen the loads of
        // the lists on screen.
        let leased_lists: HashSet<&ListKey> = state.leases.iter().map(|lease| &lease.key).collect();
        let mut asked: HashMap<(&ConnectionStamp, &UnitId), Window> = HashMap::new();
        for (key, entry) in &state.entries {
            let Some(window) = entry.window.filter(|_| leased_lists.contains(key)) else {
                continue;
            };
            for id in entry.units() {
                let widest = asked.entry((&key.connection, id)).or_insert(window);
                *widest = (*widest).max(window);
            }
        }
        let mut facts = Vec::new();
        for (stamp, units) in &state.units {
            for (id, record) in units {
                let (class, named) = leased
                    .remove(&(stamp, id))
                    .map_or((None, Vec::new()), |(class, named)| (Some(class), named));
                let ask_window = asked.get(&(stamp, id)).copied();
                facts.push(UnitFacts {
                    key: UnitKey { connection: stamp.clone(), unit: id.clone() },
                    unit: as_leased(&record.unit, &named),
                    class,
                    asked_at: record.asked_at,
                    answered_at: record.answered_at,
                    full_at: record.full_at,
                    error: record.error.clone(),
                    failures: record.failures,
                    pending: record.pending,
                    origin: record.origin,
                    window: record.window,
                    ask_window,
                    page_size: record.page_size,
                });
            }
        }
        facts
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
    /// entries it holds no recipe of.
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

    /// The state with the overlays that expired by now dropped; the clock is read before the
    /// lock is taken.
    fn expired(&self) -> MutexGuard<'_, State> {
        let now = self.clock.wall();
        let mut state = self.lock();
        state.expire(now);
        state
    }
}

/// `unit` as the policy reads it under leases that name the repositories `named`: a `Favorite` or
/// `Rest` unit of a named repository counts as `Named` ([`ListStore::facts`]).
fn as_leased(unit: &ListUnit, named: &[&str]) -> ListUnit {
    let is_named = unit.repository.as_deref().is_some_and(|repository| named.contains(&repository));
    match unit.rank {
        Rank::Favorite | Rank::Rest if is_named => ListUnit { rank: Rank::Named, ..unit.clone() },
        _ => unit.clone(),
    }
}

/// How a row matches the search's text, the best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum SearchRank {
    /// Its number is the text.
    Number,
    /// Its title starts with the text.
    TitleStart,
    /// The text is in its title, author, repository or a label.
    Other,
}

/// A row the search found, by reference into the store.
type Found<'a> = (SearchRank, &'a PullRequestKey, &'a Arc<PullRequestSummary>);

/// How `row` matches `needle` (trimmed and lowercased; `number`: the number it names, without
/// `#`/`!`); `None` when it does not. Every row matches an empty needle.
fn rank(row: &PullRequestSummary, needle: &str, number: Option<u64>) -> Option<SearchRank> {
    if number == Some(row.number) {
        return Some(SearchRank::Number);
    }
    let title = row.title.to_lowercase();
    if title.starts_with(needle) {
        return Some(SearchRank::TitleStart);
    }
    let contains = |text: &str| text.to_lowercase().contains(needle);
    let is_match = title.contains(needle)
        || contains(&row.author.display_name)
        || contains(&row.repository_key)
        || row.labels.iter().any(|label| contains(&label.name));
    is_match.then_some(SearchRank::Other)
}

/// The search's order: by [`SearchRank`], then the newest created, then by repository and number.
fn in_search_order(a: &Found<'_>, b: &Found<'_>) -> cmp::Ordering {
    let (a_rank, a_key, a_row) = a;
    let (b_rank, b_key, b_row) = b;
    a_rank.cmp(b_rank).then_with(|| {
        (b_row.created_at, &a_key.repository_key, a_row.number).cmp(&(
            a_row.created_at,
            &b_key.repository_key,
            b_row.number,
        ))
    })
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
