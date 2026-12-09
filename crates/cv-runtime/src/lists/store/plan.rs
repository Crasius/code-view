//! How [`ListStore`](super::ListStore) plans its lists: which list a page plans now
//! ([`needs_plan`]), and how a provider's plans are stored ([`set_all`]), final ones as the recipe,
//! waiting ones beside a held recipe ([`await_beside`]).

use review_core::listing::{ListUnit, Listed, UnitId};

use crate::lists::entry::{Entry, ListKey, Planned};
use crate::lists::state::State;

/// The list of `key` has a recipe: [`ListStore::set_recipe`](super::ListStore::set_recipe) set
/// one, or the saved units brought it, no change of its connection and no eviction dropped it
/// since, and every unit it names has a record. An entry restored without its unit files (skipped
/// as another layout version, or damaged, or a unit that never answered, since only answered units
/// are saved) has none until it is planned again: its units would have no record, so nothing would
/// ever load them. The cost grows with the list's own units only.
pub(super) fn holds_recipe(state: &State, key: &ListKey) -> bool {
    let held = state.units.get(&key.connection);
    state
        .entries
        .get(key)
        .is_some_and(|entry| entry.units().all(|id| held.is_some_and(|held| held.contains_key(id))))
}

/// The list of `key` is planned now: its connection is current, and it has no recipe
/// ([`holds_recipe`]), or this run has not planned it ([`Planned::Not`]: restored, or its
/// connection was saved), or its last plan waited and a unit that plan awaits answered or failed
/// since. A final plan is not planned again, also when another holder of the key asks: a key's
/// final plan is one plan (its ask comes from the key, and a repository page's also from the one
/// "Reviewed by" filter of every repository page, whose change plans those lists again:
/// [`ListStore::replan_repository_pages`](super::ListStore::replan_repository_pages)). A waiting
/// one is not planned while nothing it awaits landed: the provider's plan changes with an answer
/// it awaits (GitHub's `login` unit; its client may also learn the user from another read, and the
/// unit then answers from memory at its next load, which plans the list again).
pub(super) fn needs_plan(state: &State, key: &ListKey) -> bool {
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

/// Stores `plans`, asked of the provider at the change count `asked`
/// ([`ListStore::set_recipes`](super::ListStore::set_recipes)), with one prune at the end when a
/// plan replaced a held entry's recipe. A plan that creates a list's entry prunes nothing: the
/// new entry names every unit it added, and no other entry changed, so nothing can have become
/// unnamed (the cards of a role or state shown first plan their new keys without a prune).
pub(super) fn set_all(state: &mut State, plans: Vec<(ListKey, Listed)>, asked: u64) {
    let mut is_replaced = false;
    for (key, listed) in plans {
        is_replaced |= plan(state, &key, listed, asked);
    }
    if is_replaced {
        state.prune();
    }
}

/// Plans `listed`, asked at the change count `asked`, for `key`; true when it replaced the recipe
/// (or the awaited units) of an entry the store held, so a unit may have left and the caller
/// prunes once its plans are in.
fn plan(state: &mut State, key: &ListKey, listed: Listed, asked: u64) -> bool {
    if !state.is_current(&key.connection) {
        return false;
    }
    let is_final = listed.is_final();
    let Listed { units, keep, awaits } = listed;
    if !is_final && holds_recipe(state, key) {
        await_beside(state, key, (units, awaits), asked);
        return false;
    }
    let tick = state.touch();
    let (awaited, recipe): (Vec<UnitId>, Vec<UnitId>) =
        units.iter().map(|unit| unit.id.clone()).partition(|id| awaits.contains(id));
    state.add_units(&key.connection, units, tick);
    let existed = state.entries.contains_key(key);
    let entry =
        state.entries.entry(key.clone()).or_insert_with(|| Entry::new(Vec::new(), keep.clone()));
    entry.plan(recipe, keep);
    entry.await_units(awaited);
    entry.planned = if is_final { Planned::Final } else { Planned::Waiting { awaits, at: asked } };
    existed
}

/// A plan that is not final over the held recipe of `key`: the units it awaits that the list lacks
/// join beside the recipe, so their answer comes and the provider's next plan is final; the
/// recipe's own units and keep stay, and so does its saved form. GitHub's `login` unit beside a
/// restored shared recipe: without it nothing would ask the login, and the list would never have a
/// final plan. A list that names them already moves nothing. The wait is stored under `asked`, the
/// change count before the provider was asked, so an awaited unit that landed since plans the list
/// again.
fn await_beside(
    state: &mut State,
    key: &ListKey,
    (units, awaits): (Vec<ListUnit>, Vec<UnitId>),
    asked: u64,
) {
    let Some(entry) = state.entries.get(key) else {
        return;
    };
    let missing: Vec<ListUnit> = units
        .into_iter()
        .filter(|unit| awaits.contains(&unit.id) && !entry.names(&unit.id))
        .collect();
    let mut awaited = entry.awaited().to_vec();
    if !missing.is_empty() {
        awaited.extend(missing.iter().map(|unit| unit.id.clone()));
        let tick = state.touch();
        state.add_units(&key.connection, missing, tick);
    }
    if let Some(entry) = state.entries.get_mut(key) {
        entry.await_units(awaited);
        entry.planned = Planned::Waiting { awaits, at: asked };
    }
}
