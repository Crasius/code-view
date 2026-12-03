//! Which rows of a view say they were not updated, and which unit's failure each names.
//!
//! - A row of the list's own units failed when every unit of the list that names it failed (a
//!   host's rate limit aside); the mark names the first of them in recipe order.
//! - A known row failed when every unit that brings it failed (`known`); the mark names the first
//!   of them by id, a unit of another list, whose note the view carries beside its own. A retry on
//!   its row asks the card's own list, not that unit: once the own list answers in this run the
//!   known rows leave (`known`), and the mark with them; while the own list fails too, the card's
//!   chip says so and the mark stays.

use std::collections::HashMap;
use std::collections::hash_map::Entry as Slot;

use review_core::listing::ErrorKind;

use super::super::units::UnitError;
use super::UnitNote;
use crate::route::PullRequestKey;

/// The unit's last load failed for a reason other than a host's rate limit.
pub(super) fn is_failure(error: Option<&UnitError>) -> bool {
    error.is_some_and(|error| error.kind != ErrorKind::RateLimited)
}

impl UnitNote {
    /// The unit's last load failed for a reason other than a host's rate limit.
    pub(super) fn is_failed(&self) -> bool {
        is_failure(self.error.as_ref())
    }
}

/// Per row the view lists: the index of the note that marks it failed, if one does (module doc).
#[derive(Default)]
pub(super) struct Marks<'a>(HashMap<&'a PullRequestKey, Option<usize>>);

impl<'a> Marks<'a> {
    /// The unit of the note at `index`, failed or not, names the row of `key`: the row stays
    /// marked by the first unit that named it while every unit that names it failed. True for a row
    /// no unit named before.
    pub(super) fn name(&mut self, key: &'a PullRequestKey, index: usize, is_failed: bool) -> bool {
        match self.0.entry(key) {
            Slot::Vacant(slot) => {
                slot.insert(is_failed.then_some(index));
                true
            }
            Slot::Occupied(mut slot) => {
                if !is_failed {
                    slot.insert(None);
                }
                false
            }
        }
    }

    /// A known row of `key`, marked by the note at `mark`: true when no own unit named it.
    pub(super) fn add_known(&mut self, key: &'a PullRequestKey, mark: Option<usize>) -> bool {
        match self.0.entry(key) {
            Slot::Vacant(slot) => {
                slot.insert(mark);
                true
            }
            Slot::Occupied(_) => false,
        }
    }

    /// The marked rows, as the view keeps them.
    pub(super) fn into_failures(self) -> HashMap<PullRequestKey, usize> {
        self.0.into_iter().filter_map(|(key, mark)| Some((key.clone(), mark?))).collect()
    }
}
