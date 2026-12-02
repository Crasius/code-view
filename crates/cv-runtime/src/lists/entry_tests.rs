use review_core::StateFilter;
use review_core::listing::{AnswerKind, Rank, Truncated, UnitId, UnitRows};

use super::note;
use crate::lists::fixture::{at, full, key, planned, row, store, unit_key};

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

/// A full answer of pull requests `numbers` that stopped at its row limit.
fn cut(numbers: impl Iterator<Item = u64>, total: Option<u64>) -> UnitRows {
    let rows: Vec<_> = numbers.map(row).collect();
    let truncated = Some(Truncated { shown: rows.len(), total });
    UnitRows { truncated, ..full(rows) }
}

/// Regression (finding 4): the view's cut added up the units' shown rows, so three units that
/// list the same 100 rows (Azure DevOps "All" outside Open: the page and the two roles) said
/// "Showing the newest 300 pull requests" over 100 rows. Several cut units report the rows the
/// view shows, with no total: a sum of totals over units that overlap is wrong the same way.
#[test]
fn units_cut_over_the_same_rows_report_the_rows_the_view_shows() {
    let (lists, _clock) = store();
    let list = key(StateFilter::Open);
    planned(&lists, &list, &["page", "created", "review"]);
    for id in ["page", "created", "review"] {
        lists.merge_answer(&unit_key(id), at(0), cut(1..=100, Some(400)));
    }
    let view = lists.view(&list).expect("planned");
    assert_eq!(view.rows.len(), 100);
    assert_eq!(view.truncated, Some(Truncated { shown: 100, total: None }));

    // Overlapping in part: 100 + 100 + 100 rows, 50 of them shared by two units.
    let (lists, _clock) = store();
    planned(&lists, &list, &["page", "created", "review"]);
    lists.merge_answer(&unit_key("page"), at(0), cut(1..=100, None));
    lists.merge_answer(&unit_key("created"), at(0), cut(51..=150, None));
    lists.merge_answer(&unit_key("review"), at(0), cut(151..=250, None));
    let view = lists.view(&list).expect("planned");
    assert_eq!((view.rows.len(), view.truncated.map(|cut| cut.shown)), (250, Some(250)));
}

/// One cut unit keeps the host's total it named; the count is the rows the view shows.
#[test]
fn one_cut_unit_keeps_its_total() {
    let (lists, _clock) = store();
    let list = key(StateFilter::Open);
    planned(&lists, &list, &["page", "created"]);
    lists.merge_answer(&unit_key("page"), at(0), cut(1..=100, Some(400)));
    lists.merge_answer(&unit_key("created"), at(0), full(vec![row(7)]));
    let view = lists.view(&list).expect("planned");
    assert_eq!(view.truncated, Some(Truncated { shown: 100, total: Some(400) }));
}

/// Regression: one cut unit reported its own count, so a cut unit of 100 rows beside an uncut
/// unit with 20 other rows said "the newest 100" over 120 rows.
#[test]
fn one_cut_unit_beside_other_rows_reports_the_rows_the_view_shows() {
    let (lists, _clock) = store();
    let list = key(StateFilter::Open);
    planned(&lists, &list, &["page", "created"]);
    lists.merge_answer(&unit_key("page"), at(0), cut(1..=100, Some(400)));
    lists.merge_answer(&unit_key("created"), at(0), full((101..=120).map(row).collect()));
    let view = lists.view(&list).expect("planned");
    assert_eq!(view.rows.len(), 120);
    assert_eq!(view.truncated, Some(Truncated { shown: 120, total: Some(400) }));
}

/// Regression: a delta keeps the unit's rows and takes the delta's cut, so a unit of 800 rows
/// that a paused walk answered with 300 rows said "the newest 300" over 800 rows.
#[test]
fn a_cut_delta_over_more_rows_reports_the_rows_the_view_shows() {
    let (lists, _clock) = store();
    let list = key(StateFilter::Open);
    planned(&lists, &list, &["page"]);
    lists.merge_answer(&unit_key("page"), at(0), full((1..=800).map(row).collect()));
    let delta = UnitRows { kind: AnswerKind::Delta, ..cut(501..=800, None) };
    lists.merge_answer(&unit_key("page"), at(10), delta);
    let view = lists.view(&list).expect("planned");
    assert_eq!(view.rows.len(), 800);
    assert_eq!(view.truncated, Some(Truncated { shown: 800, total: None }));
}
