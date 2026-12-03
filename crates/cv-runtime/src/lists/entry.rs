//! List entries: what a page shows, as a recipe of units, and the view built from them.
//!
//! - A [`ListKey`] names a list: the connection as it is configured now, scope, state and
//!   repository. Every page that shows the same key reads the same entry and the same view.
//! - The recipe is the units the provider planned for the key and the [`Keep`] rule that picks a
//!   role list's rows out of shared units. The units answers found (the owners a reach lookup
//!   names) join it, each with the units that found it (its finders): a full answer of a finder
//!   replaces what it found, a delta only adds, a failure changes nothing. A found unit stays while
//!   the recipe reaches it through its finders; once none is left, it leaves with the units only it
//!   found, so a new recipe takes no found unit of the old one whose finder it does not name.
//! - A view lists a row when a unit of the recipe names it, the keep rule holds and the state
//!   filter lists the row's state as the row table holds it now: a merge seen anywhere leaves every
//!   open list without a request. Rows come newest created first, so a refresh moves no row.
//! - The view is rebuilt when the store changed since it was built, and its version moves only when
//!   the rebuilt view differs; an unchanged rebuild keeps the old `Arc`, so a page compares one
//!   number per frame.
//! - A repository's list whose own units have not answered in this run shows the rows the store
//!   already knows of that repository from other lists' units (`known`), with their origin; the
//!   own answer is the list from then on. Each such row says so (`ListView::is_known`): a preview,
//!   which a page counts in no header and its cut in no count.
//! - The list's age is the oldest answer among its own units: every own row is at least that
//!   fresh. A preview names none. Its state names what the owner can act on first: sign-in needed,
//!   needs SSO, not found, failed, partly failed, waiting, loading, checking, saved, checked.
//! - A row failed when every unit that names or brings it failed (`failures`).

mod failures;
mod found;
mod known;
mod notes;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use review_core::http::Api;
use review_core::listing::{Keep, Rank, Truncated, UnitId};
use review_core::{AccessProblem, PullRequestScope, PullRequestSummary, StateFilter, WallTime};

use self::failures::{Marks, is_failure};
use self::found::FoundUnits;
use self::notes::{note, state_of, truncated};
use super::rows::Rows;
use super::units::{Origin, UnitError, UnitRecord};
use crate::route::PullRequestKey;

/// A connection as it is configured now: a changed signature (token, organisations) is a new
/// connection, whose lists start over.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ConnectionStamp {
    pub id: String,
    /// A digest of what the connection's lists depend on.
    pub digest: String,
}

impl ConnectionStamp {
    pub fn new(id: &str, digest: &str) -> Self {
        Self { id: id.to_owned(), digest: digest.to_owned() }
    }
}

/// One list a page shows.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ListKey {
    pub connection: ConnectionStamp,
    pub scope: PullRequestScope,
    pub state: StateFilter,
    pub repository: Option<String>,
}

/// One unit of one connection.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct UnitKey {
    pub connection: ConnectionStamp,
    pub unit: UnitId,
}

/// What a list shows now.
#[derive(Debug, Clone)]
pub struct ListView {
    pub rows: Arc<[Arc<PullRequestSummary>]>,
    /// Moves when anything below changed.
    pub version: u64,
    /// The oldest answer among the list's own units that answered; `None` while none did, known
    /// rows or not.
    pub age: Option<WallTime>,
    /// The time the list's rows count as listed at, which their statuses renew against
    /// (`statuses.rs` of the list pages): the oldest answer among the own units whose last load
    /// did not fail, else [`Self::age`]. A unit that keeps failing keeps its old answer, which
    /// would hold `age`, and so every renewal, back until it answers again; the age, the card's
    /// chips and its freshness still go by `age`. A unit a host's rate limit holds does not count
    /// as failing (`failures::is_failure`): its old answer still holds the time back, so a pause
    /// asks no status batch that would only queue behind it. It moves only with the units'
    /// records (an answer, a failure, a restore, an eviction), never with a status answer, so a
    /// renewal asks once per move.
    pub listed_at: Option<WallTime>,
    pub state: ListState,
    /// One note per unit of the recipe, in recipe order.
    pub units: Vec<UnitNote>,
    /// Set when a unit stopped at its row limit (`notes::truncated`): one such unit speaks for the
    /// list as it said; several report the list's own rows, without a total.
    pub truncated: Option<Truncated>,
    /// Set while the rows include rows other lists brought (`known`): whether one of them is this
    /// computer's copy of an earlier run.
    pub known: Option<Origin>,
    /// The rows other lists brought ([`Self::is_known`]).
    known_rows: HashSet<PullRequestKey>,
    /// The notes of the other lists' units that failed a known row (`failures`).
    peer_notes: Vec<UnitNote>,
    /// The failed rows, each with the index of the note that marks it, in `units` then
    /// `peer_notes`.
    failures: HashMap<PullRequestKey, usize>,
}

/// What one unit of a list says about itself.
#[derive(Debug, Clone)]
pub struct UnitNote {
    pub id: UnitId,
    pub label: String,
    pub rank: Rank,
    /// The API the unit loads through, so a card knows which gate's pause holds it; `None` for a
    /// unit the store holds no record of.
    pub api: Option<Api>,
    pub answered_at: Option<WallTime>,
    pub origin: Option<Origin>,
    pub error: Option<UnitError>,
    pub access: Option<AccessProblem>,
    pub truncated: Option<Truncated>,
    /// The owner asked for a load that has not landed yet.
    pub is_checking: bool,
    /// The record's change count; notes of the same unit and count say the same.
    rev: u64,
}

/// A list's state, the first that applies (module doc).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListState {
    SignIn,
    NeedsSso,
    NotFound,
    /// Every unit failed.
    Failed,
    PartlyFailed {
        failed: usize,
        of: usize,
    },
    /// A host asked to wait; the list refreshes on its own at `until`.
    Waiting {
        until: WallTime,
    },
    /// Some units have neither answered nor come from disk.
    Loading {
        answered: usize,
        of: usize,
    },
    Checking,
    /// Rows from this computer's copy of an earlier run.
    Saved,
    Checked,
}

/// How far this run planned a list (`ListStore::set_recipe`); in memory only, so a restored recipe
/// waits for the provider's final plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Planned {
    /// Not in this run, or its connection was saved since (`ListStore::replan`): the next frame
    /// plans it.
    Not,
    /// Its last plan was not final (`Listed::awaits`), asked of the provider at the store's change
    /// count `at` (read before the ask, not when the plan was stored): it is planned again once a
    /// unit of `awaits` answered or failed after `at`.
    Waiting { awaits: Vec<UnitId>, at: u64 },
    /// A final plan of this run (`Listed::is_final`): one key's final plan is one plan.
    Final,
}

pub(crate) struct Entry {
    pub(crate) recipe: Vec<UnitId>,
    /// The units a plan that is not final awaits beside the recipe (GitHub's `login` unit): they
    /// load, lease and stay as the recipe's do, but in memory only. The disk form and its content
    /// mark never name them, and a final plan ends them.
    awaited: Vec<UnitId>,
    /// Units answers found, with their finders (module doc).
    pub(crate) found: FoundUnits,
    pub(crate) keep: Keep,
    pub(crate) planned: Planned,
    /// When a page last read the view.
    pub(crate) shown_at: Option<WallTime>,
    /// Moves when the disk form changed, the shown time aside.
    pub(crate) content: u64,
    pub(crate) saved: Option<(u64, Option<WallTime>)>,
    view: Arc<ListView>,
    /// The store's change count the view was built at.
    built: Option<u64>,
    /// [`Self::units`] as unit keys, shared by every read until the units change
    /// ([`Self::unit_keys`]).
    keys: Option<Arc<[UnitKey]>>,
}

impl Entry {
    pub(crate) fn new(recipe: Vec<UnitId>, keep: Keep) -> Self {
        let view = ListView {
            rows: Arc::from([]),
            version: 0,
            age: None,
            listed_at: None,
            state: ListState::Checked,
            units: Vec::new(),
            truncated: None,
            known: None,
            known_rows: HashSet::new(),
            peer_notes: Vec::new(),
            failures: HashMap::new(),
        };
        Self {
            recipe,
            awaited: Vec::new(),
            found: FoundUnits::default(),
            keep,
            planned: Planned::Not,
            shown_at: None,
            content: 0,
            saved: None,
            view: Arc::new(view),
            built: None,
            keys: None,
        }
    }

    /// The recipe's units, the awaited ones, then the found ones.
    pub(crate) fn units(&self) -> impl Iterator<Item = &UnitId> + '_ {
        self.recipe.iter().chain(&self.awaited).chain(self.found.ids())
    }

    /// [`Self::units`] as the unit keys of `key`'s connection: one shared slice, built again only
    /// after the units changed (a new recipe, an awaited unit that joined or left, a found unit
    /// that joined or left), so a card's per-frame reads copy no key.
    pub(crate) fn unit_keys(&mut self, key: &ListKey) -> Arc<[UnitKey]> {
        let unit = |id: &UnitId| UnitKey { connection: key.connection.clone(), unit: id.clone() };
        let Self { keys, recipe, awaited, found, .. } = self;
        let units = || recipe.iter().chain(&*awaited).chain(found.ids()).map(unit).collect();
        keys.get_or_insert_with(units).clone()
    }

    pub(crate) fn names(&self, unit: &UnitId) -> bool {
        self.units().any(|id| id == unit)
    }

    /// Plans `recipe` and `keep`. Found units the recipe names now are no longer found ones, and
    /// those whose finders all left with the old recipe leave; a change of the keep alone keeps
    /// them, since what a unit finds depends on its id. An awaited unit the recipe names now is
    /// the recipe's.
    pub(crate) fn plan(&mut self, recipe: Vec<UnitId>, keep: Keep) {
        if self.recipe != recipe {
            self.found.plan(&recipe);
            self.awaited.retain(|id| !recipe.contains(id));
            self.recipe = recipe;
            self.units_changed();
        }
        if self.keep != keep {
            self.keep = keep;
            self.content += 1;
        }
    }

    /// The units a plan that is not final awaits beside the recipe are `awaited` from now on
    /// (`ListStore::set_recipe`); an empty set ends the wait. The disk form does not move.
    pub(crate) fn await_units(&mut self, awaited: Vec<UnitId>) {
        if self.awaited != awaited {
            self.awaited = awaited;
            self.keys = None;
        }
    }

    /// The units the list awaits beside its recipe.
    pub(crate) fn awaited(&self) -> &[UnitId] {
        &self.awaited
    }

    /// `finder`'s delta found `unit`: it joins, or gains a finder, unless the recipe names it.
    pub(crate) fn add_found(&mut self, finder: &UnitId, unit: &UnitId) {
        if self.found.add(&self.recipe, finder, unit) {
            self.units_changed();
        }
    }

    /// A full answer of `finder` found `units`, and nothing else (`FoundUnits::replace`).
    pub(crate) fn replace_found(&mut self, finder: &UnitId, units: &[UnitId]) {
        if self.found.replace(&self.recipe, finder, units) {
            self.units_changed();
        }
    }

    /// Takes the restored (finder, unit) pairs of an earlier run (`FoundUnits::adopt`).
    pub(crate) fn adopt_found(&mut self, pairs: &[(UnitId, UnitId)]) {
        if self.found.adopt(&self.recipe, pairs) {
            self.units_changed();
        }
    }

    /// The recipe or the found units changed: the disk form moves, the shared keys are built again.
    fn units_changed(&mut self) {
        self.content += 1;
        self.keys = None;
    }

    /// The view was built at the store's change count `tick`.
    pub(crate) fn is_built_at(&self, tick: u64) -> bool {
        self.built == Some(tick)
    }

    /// The view as of `tick`: `fresh`, built for it ([`Self::build`]), replaces the old one when it
    /// says something else; `None` keeps the view built at `tick`.
    pub(crate) fn view(&mut self, tick: u64, fresh: Option<ListView>) -> &Arc<ListView> {
        if let Some(fresh) = fresh {
            self.built = Some(tick);
            if !fresh.is_same_as(&self.view) {
                let version = self.view.version + 1;
                self.view = Arc::new(ListView { version, ..fresh });
            }
        }
        &self.view
    }

    /// The view of the list of `key` from the connection's `units`, the row table `rows` and the
    /// store's `entries`, of which other lists may bring its known rows (`known`).
    pub(crate) fn build(
        &self,
        key: &ListKey,
        units: Option<&HashMap<UnitId, UnitRecord>>,
        rows: &Rows,
        entries: &HashMap<ListKey, Entry>,
    ) -> ListView {
        let records: Vec<Option<&UnitRecord>> =
            self.units().map(|id| units.and_then(|units| units.get(id))).collect();
        let notes: Vec<UnitNote> =
            self.units().zip(&records).map(|(id, record)| note(id, *record)).collect();
        let mut marks = Marks::default();
        let mut shown: Vec<Arc<PullRequestSummary>> = Vec::new();
        for (index, record) in records.iter().enumerate() {
            let is_failed = is_failure(notes[index].error.as_ref());
            for id in record.iter().flat_map(|record| &record.ids) {
                if !marks.name(id, index, is_failed) {
                    continue;
                }
                let Some(row) = rows.shown(id) else {
                    continue;
                };
                if key.state.lists(row.state) && self.keep.keeps(row) {
                    shown.push(row.clone());
                }
            }
        }
        let own_rows = shown.len();
        let known = known::of(key, &self.keep, &notes, units, rows, entries);
        let mut known_rows = HashSet::new();
        let mut peer_notes: Vec<UnitNote> = Vec::new();
        for known in known.rows {
            let mark = known.failed.map(|(id, record)| {
                let at = peer_notes.iter().position(|note| note.id == *id).unwrap_or_else(|| {
                    peer_notes.push(note(id, Some(record)));
                    peer_notes.len() - 1
                });
                notes.len() + at
            });
            if marks.add_known(known.key, mark) {
                shown.push(known.row.clone());
                known_rows.insert(known.key.clone());
            }
        }
        let known_origin = known.origin.filter(|_| !known_rows.is_empty());
        // Newest created first; rows created at once keep the order their hosts answered in, and
        // known rows theirs (`known`).
        shown.sort_by_key(|row| std::cmp::Reverse(row.created_at));
        let age = notes.iter().filter_map(|note| note.answered_at).min();
        let answering = notes.iter().filter(|note| !is_failure(note.error.as_ref()));
        let listed_at = answering.filter_map(|note| note.answered_at).min().or(age);
        ListView {
            rows: shown.into(),
            version: self.view.version,
            age,
            listed_at,
            state: state_of(&notes),
            truncated: truncated(&notes, own_rows),
            units: notes,
            known: known_origin,
            known_rows,
            peer_notes,
            failures: marks.into_failures(),
        }
    }
}

impl ListView {
    /// The note of the unit that failed the row of `key` (module doc of `failures`): one of the
    /// list's own units, or for a known row a unit of another list.
    pub fn failure(&self, key: &PullRequestKey) -> Option<&UnitNote> {
        self.units.iter().chain(&self.peer_notes).nth(*self.failures.get(key)?)
    }

    /// The row of `key` is one other lists brought (`known`), not one of the list's own answers.
    pub fn is_known(&self, key: &PullRequestKey) -> bool {
        self.known_rows.contains(key)
    }

    /// Whether `other` says the same: the same rows by identity, the same unit records.
    fn is_same_as(&self, other: &ListView) -> bool {
        let is_same_rows = self.rows.len() == other.rows.len()
            && self.rows.iter().zip(other.rows.iter()).all(|(a, b)| Arc::ptr_eq(a, b));
        let is_same_notes = |mine: &[UnitNote], theirs: &[UnitNote]| {
            mine.len() == theirs.len()
                && mine.iter().zip(theirs).all(|(a, b)| a.id == b.id && a.rev == b.rev)
        };
        is_same_rows
            && is_same_notes(&self.units, &other.units)
            && is_same_notes(&self.peer_notes, &other.peer_notes)
            && self.age == other.age
            && self.listed_at == other.listed_at
            && self.state == other.state
            && self.truncated == other.truncated
            && self.known == other.known
            && self.known_rows == other.known_rows
            && self.failures == other.failures
    }
}

#[cfg(test)]
#[path = "entry_tests.rs"]
mod tests;
