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
//! - The list's age is the oldest answer among its units: every row is at least that fresh. Its
//!   state names what the owner can act on first: sign-in needed, needs SSO, not found, failed,
//!   partly failed, waiting, loading, checking, saved, checked.

mod found;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use review_core::http::Api;
use review_core::listing::{ErrorKind, Keep, Rank, Truncated, UnitId, Window};
use review_core::{AccessProblem, PullRequestScope, PullRequestSummary, StateFilter, WallTime};

use self::found::FoundUnits;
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
    /// The oldest answer among the units that answered; `None` while none did.
    pub age: Option<WallTime>,
    pub state: ListState,
    /// One note per unit of the recipe, in recipe order.
    pub units: Vec<UnitNote>,
    /// Set when a unit stopped at its row limit (`truncated` below): one such unit speaks for the
    /// list as it said; several report the rows the view shows, without a total.
    pub truncated: Option<Truncated>,
    /// The narrowest activity window an answer applied.
    pub window: Option<Window>,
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
    pub window: Option<Window>,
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

pub(crate) struct Entry {
    pub(crate) recipe: Vec<UnitId>,
    /// Units answers found, with their finders (module doc).
    pub(crate) found: FoundUnits,
    pub(crate) keep: Keep,
    /// The activity window the page asks its units for; `None` leaves it to the provider. Not
    /// saved: the page sets it again with the recipe.
    pub(crate) window: Option<Window>,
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
            state: ListState::Checked,
            units: Vec::new(),
            truncated: None,
            window: None,
        };
        Self {
            recipe,
            found: FoundUnits::default(),
            keep,
            window: None,
            shown_at: None,
            content: 0,
            saved: None,
            view: Arc::new(view),
            built: None,
            keys: None,
        }
    }

    /// The recipe's units, then the found ones.
    pub(crate) fn units(&self) -> impl Iterator<Item = &UnitId> + '_ {
        self.recipe.iter().chain(self.found.ids())
    }

    /// [`Self::units`] as the unit keys of `key`'s connection: one shared slice, built again only
    /// after the units changed (a new recipe, a found unit that joined or left), so a card's
    /// per-frame reads copy no key.
    pub(crate) fn unit_keys(&mut self, key: &ListKey) -> Arc<[UnitKey]> {
        let unit = |id: &UnitId| UnitKey { connection: key.connection.clone(), unit: id.clone() };
        let Self { keys, recipe, found, .. } = self;
        keys.get_or_insert_with(|| recipe.iter().chain(found.ids()).map(unit).collect()).clone()
    }

    pub(crate) fn names(&self, unit: &UnitId) -> bool {
        self.units().any(|id| id == unit)
    }

    /// Plans `recipe` and `keep`. Found units the recipe names now are no longer found ones, and
    /// those whose finders all left with the old recipe leave; a change of the keep alone keeps
    /// them, since what a unit finds depends on its id.
    pub(crate) fn plan(&mut self, recipe: Vec<UnitId>, keep: Keep) {
        if self.recipe != recipe {
            self.found.plan(&recipe);
            self.recipe = recipe;
            self.units_changed();
        }
        if self.keep != keep {
            self.keep = keep;
            self.content += 1;
        }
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

    /// The view, rebuilt when the store changed (`tick`) since it was built.
    pub(crate) fn view(
        &mut self,
        key: &ListKey,
        tick: u64,
        units: Option<&HashMap<UnitId, UnitRecord>>,
        rows: &Rows,
    ) -> &Arc<ListView> {
        if self.built == Some(tick) {
            return &self.view;
        }
        self.built = Some(tick);
        let fresh = self.build(key, units, rows);
        if !fresh.is_same_as(&self.view) {
            let version = self.view.version + 1;
            self.view = Arc::new(ListView { version, ..fresh });
        }
        &self.view
    }

    fn build(
        &self,
        key: &ListKey,
        units: Option<&HashMap<UnitId, UnitRecord>>,
        rows: &Rows,
    ) -> ListView {
        let records: Vec<(&UnitId, Option<&UnitRecord>)> =
            self.units().map(|id| (id, units.and_then(|units| units.get(id)))).collect();
        let mut seen: HashSet<&PullRequestKey> = HashSet::new();
        let mut shown: Vec<Arc<PullRequestSummary>> = Vec::new();
        for record in records.iter().filter_map(|(_, record)| *record) {
            for id in record.ids.iter().filter(|id| seen.insert(*id)) {
                let Some(row) = rows.shown(id) else {
                    continue;
                };
                if key.state.lists(row.state) && self.keep.keeps(row) {
                    shown.push(row.clone());
                }
            }
        }
        // Newest created first; rows created at once keep the order their hosts answered in.
        shown.sort_by_key(|row| std::cmp::Reverse(row.created_at));
        let units: Vec<UnitNote> = records.iter().map(|(id, record)| note(id, *record)).collect();
        let truncated = truncated(&units, shown.len());
        ListView {
            rows: shown.into(),
            version: self.view.version,
            age: units.iter().filter_map(|note| note.answered_at).min(),
            state: state_of(&units),
            truncated,
            window: units.iter().filter_map(|note| note.window).min(),
            units,
        }
    }
}

impl ListView {
    /// Whether `other` says the same: the same rows by identity, the same unit records.
    fn is_same_as(&self, other: &ListView) -> bool {
        let is_same_rows = self.rows.len() == other.rows.len()
            && self.rows.iter().zip(other.rows.iter()).all(|(a, b)| Arc::ptr_eq(a, b));
        let is_same_units = self.units.len() == other.units.len()
            && self.units.iter().zip(&other.units).all(|(a, b)| a.id == b.id && a.rev == b.rev);
        is_same_rows
            && is_same_units
            && self.age == other.age
            && self.state == other.state
            && self.truncated == other.truncated
            && self.window == other.window
    }
}

/// The note of unit `id`; a unit the store does not hold (evicted, not planned yet) is loading.
fn note(id: &UnitId, record: Option<&UnitRecord>) -> UnitNote {
    let Some(record) = record else {
        return UnitNote {
            id: id.clone(),
            label: id.to_string(),
            rank: Rank::Rest,
            api: None,
            answered_at: None,
            origin: None,
            error: None,
            access: None,
            truncated: None,
            window: None,
            is_checking: false,
            rev: 0,
        };
    };
    UnitNote {
        id: id.clone(),
        label: record.unit.label.clone(),
        rank: record.unit.rank,
        api: Some(record.unit.api),
        answered_at: record.answered_at,
        origin: record.origin,
        error: record.error.clone(),
        access: record.access.clone(),
        truncated: record.truncated,
        window: record.window,
        is_checking: record.pending.is_some_and(|pending| pending.want.by_user),
        rev: record.rev,
    }
}

/// The list state of a list with these units (module doc).
fn state_of(notes: &[UnitNote]) -> ListState {
    let kind = |kind: ErrorKind| {
        notes.iter().any(|note| note.error.as_ref().is_some_and(|error| error.kind == kind))
    };
    let of = notes.len();
    let failed = notes
        .iter()
        .filter(|note| {
            note.error.as_ref().is_some_and(|error| {
                matches!(
                    error.kind,
                    ErrorKind::Network
                        | ErrorKind::Server
                        | ErrorKind::Unsupported
                        | ErrorKind::Decode
                )
            })
        })
        .count();
    let until = notes.iter().filter_map(|note| note.error.as_ref()?.until()).max();
    let loading = notes.iter().filter(|note| note.origin.is_none() && note.error.is_none()).count();
    if kind(ErrorKind::Access) {
        ListState::SignIn
    } else if notes.iter().any(|note| note.access.is_some()) {
        ListState::NeedsSso
    } else if kind(ErrorKind::NotFound) {
        ListState::NotFound
    } else if failed > 0 && failed == of {
        ListState::Failed
    } else if failed > 0 {
        ListState::PartlyFailed { failed, of }
    } else if let Some(until) = until {
        ListState::Waiting { until }
    } else if loading > 0 {
        ListState::Loading { answered: of - loading, of }
    } else if notes.iter().any(|note| note.is_checking) {
        ListState::Checking
    } else if notes.iter().any(|note| note.origin == Some(Origin::Restored)) {
        ListState::Saved
    } else {
        ListState::Checked
    }
}

/// The cut of a view that shows `shown` rows: the count is always the rows the view shows. A
/// unit's own count can differ from them: uncut units beside it add other rows, and a cut delta
/// keeps the unit's earlier rows. Several cut units may list the same rows (a role unit beside the
/// page unit that lists everyone's), so neither their counts nor their totals add up. The host's
/// total stays only when exactly one unit is cut and names one.
fn truncated(notes: &[UnitNote], shown: usize) -> Option<Truncated> {
    let mut cut = notes.iter().filter_map(|note| note.truncated);
    let first = cut.next()?;
    let total = if cut.next().is_none() { first.total } else { None };
    Some(Truncated { shown, total })
}

#[cfg(test)]
#[path = "entry_tests.rs"]
mod tests;
