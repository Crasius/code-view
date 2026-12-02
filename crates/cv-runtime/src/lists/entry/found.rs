//! The units answers found for one entry, each with the units of the entry that found it (its
//! finders), in the order they were found. The rules are in the module doc of `entry.rs`: a full
//! answer of a finder replaces what it found, a delta only adds, and a found unit stays while the
//! recipe reaches it through its finders. A pair for an id the recipe names is not kept, so a
//! recipe must not name an id one of its units finds: when the recipe drops that id, its unit
//! leaves with its rows until its finder names it again.

use std::collections::HashSet;

use review_core::listing::UnitId;

/// A unit answers found, and the units of its entry whose answers name it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FoundUnit {
    id: UnitId,
    /// In the order they found it; never empty while the entry holds the unit.
    finders: Vec<UnitId>,
}

/// An entry's found units. None of them is in the recipe, and each is reached from it through its
/// finders. Every change returns whether it changed anything, so the entry knows when to save.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct FoundUnits(Vec<FoundUnit>);

impl FoundUnits {
    /// The found units' ids, in the order they were found.
    pub(crate) fn ids(&self) -> impl Iterator<Item = &UnitId> + '_ {
        self.0.iter().map(|found| &found.id)
    }

    /// The (finder, unit) pairs, in the order the units were found: the disk form.
    pub(crate) fn pairs(&self) -> Vec<(UnitId, UnitId)> {
        let pairs = self.0.iter().flat_map(|found| {
            found.finders.iter().map(|finder| (finder.clone(), found.id.clone()))
        });
        pairs.collect()
    }

    /// The entry planned another `recipe`: units it names are no longer found ones, and those
    /// whose finders all left with the old recipe leave.
    pub(crate) fn plan(&mut self, recipe: &[UnitId]) {
        self.0.retain(|found| !recipe.contains(&found.id));
        self.keep_reached(recipe);
    }

    /// `finder` found `unit`: it joins, or gains a finder, unless `recipe` names it.
    pub(crate) fn add(&mut self, recipe: &[UnitId], finder: &UnitId, unit: &UnitId) -> bool {
        if unit == finder || recipe.contains(unit) {
            return false;
        }
        match self.0.iter_mut().find(|found| found.id == *unit) {
            Some(found) if found.finders.contains(finder) => return false,
            Some(found) => found.finders.push(finder.clone()),
            None => self.0.push(FoundUnit { id: unit.clone(), finders: vec![finder.clone()] }),
        }
        true
    }

    /// A full answer of `finder` found `units` and nothing else: what it found before and not now
    /// loses it as a finder, and leaves once no unit the recipe reaches finds it.
    pub(crate) fn replace(&mut self, recipe: &[UnitId], finder: &UnitId, units: &[UnitId]) -> bool {
        let mut is_changed = false;
        for found in &mut self.0 {
            if !units.contains(&found.id) && found.finders.contains(finder) {
                found.finders.retain(|known| known != finder);
                is_changed = true;
            }
        }
        for unit in units {
            is_changed |= self.add(recipe, finder, unit);
        }
        self.keep_reached(recipe) || is_changed
    }

    /// Takes the restored (finder, unit) pairs of an earlier run: each joins when the entry names
    /// its finder, through `recipe` or another pair.
    pub(crate) fn adopt(&mut self, recipe: &[UnitId], pairs: &[(UnitId, UnitId)]) -> bool {
        let mut is_changed = false;
        for (finder, unit) in pairs {
            is_changed |= self.add(recipe, finder, unit);
        }
        self.keep_reached(recipe) || is_changed
    }

    /// Keeps the found units `recipe` reaches through their finders, and of their finders those it
    /// reaches; the others leave, the units found only through them too.
    fn keep_reached(&mut self, recipe: &[UnitId]) -> bool {
        let mut reached: HashSet<UnitId> = recipe.iter().cloned().collect();
        let mut is_growing = true;
        while is_growing {
            is_growing = false;
            for found in &self.0 {
                let is_new = !reached.contains(&found.id)
                    && found.finders.iter().any(|finder| reached.contains(finder));
                if is_new {
                    reached.insert(found.id.clone());
                    is_growing = true;
                }
            }
        }
        let before = self.0.len();
        self.0.retain(|found| reached.contains(&found.id));
        let mut is_changed = self.0.len() != before;
        for found in &mut self.0 {
            let finders = found.finders.len();
            found.finders.retain(|finder| reached.contains(finder));
            is_changed |= found.finders.len() != finders;
        }
        is_changed
    }
}
