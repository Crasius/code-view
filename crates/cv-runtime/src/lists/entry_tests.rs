use review_core::listing::{Rank, UnitId};

use super::note;

/// A unit the store holds no record of (evicted, not planned yet) names no API: nothing says which
/// one it would ask.
#[test]
fn an_unknown_units_note_names_no_api() {
    let id = UnitId::new("mine:open");
    let note = note(&id, None);
    assert_eq!(note.api, None);
    assert_eq!((note.label.as_str(), note.rank, note.rev), ("mine:open", Rank::Rest, 0));
    assert!(note.answered_at.is_none() && note.error.is_none() && !note.is_checking);
}
