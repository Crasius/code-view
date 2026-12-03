//! What the policy reads about each unit ([`UnitFacts`], `ListStore::facts`).

use std::collections::HashMap;

use review_core::WallTime;
use review_core::listing::{ListUnit, Rank, UnitId};

use super::super::entry::{ConnectionStamp, UnitKey};
use super::super::state::State;
use super::super::units::{Origin, Pending, UnitError};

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
    pub page_size: Option<usize>,
}

/// The facts of every unit `state` holds (`ListStore::facts`).
pub(super) fn of(state: &State) -> Vec<UnitFacts> {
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
    let mut facts = Vec::new();
    for (stamp, units) in &state.units {
        for (id, record) in units {
            let (class, named) = leased
                .remove(&(stamp, id))
                .map_or((None, Vec::new()), |(class, named)| (Some(class), named));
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
                page_size: record.page_size,
            });
        }
    }
    facts
}

/// `unit` as the policy reads it under leases that name the repositories `named`: a `Favorite` or
/// `Rest` unit of a named repository counts as `Named` (`ListStore::facts`). The one source of
/// `Named`: providers plan a repository's unit `Favorite` whatever ask names it.
fn as_leased(unit: &ListUnit, named: &[&str]) -> ListUnit {
    let is_named = unit.repository.as_deref().is_some_and(|repository| named.contains(&repository));
    match unit.rank {
        Rank::Favorite | Rank::Rest if is_named => ListUnit { rank: Rank::Named, ..unit.clone() },
        _ => unit.clone(),
    }
}
