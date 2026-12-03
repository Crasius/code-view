//! What a view says about its units: one note per unit, the list's state and its cut.

use review_core::listing::{ErrorKind, Rank, Truncated, UnitId};

use super::super::units::{Origin, UnitRecord};
use super::{ListState, UnitNote};

/// The note of unit `id`; a unit the store does not hold (evicted, not planned yet) is loading.
pub(super) fn note(id: &UnitId, record: Option<&UnitRecord>) -> UnitNote {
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

/// The list state of a list with these units (module doc of `entry`).
pub(super) fn state_of(notes: &[UnitNote]) -> ListState {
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

/// The cut of a view whose own units list `shown` rows: the count is the list's own rows, never
/// the known rows beside them (`known`), which a page counts in no header either. A unit's own
/// count can differ from them: uncut units beside it add other rows, and a cut delta keeps the
/// unit's earlier rows. Several cut units may list the same rows (a role unit beside the page unit
/// that lists everyone's), so neither their counts nor their totals add up. The host's total stays
/// only when exactly one unit is cut and names one.
pub(super) fn truncated(notes: &[UnitNote], shown: usize) -> Option<Truncated> {
    let mut cut = notes.iter().filter_map(|note| note.truncated);
    let first = cut.next()?;
    let total = if cut.next().is_none() { first.total } else { None };
    Some(Truncated { shown, total })
}
