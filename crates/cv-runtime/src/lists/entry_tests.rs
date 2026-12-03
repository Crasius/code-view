use std::sync::Arc;
use std::time::Duration;

use cv_testkit::ScratchDir;
use cv_testkit::clock::ManualClock;
use review_core::listing::{AnswerKind, Keep, Rank, Truncated, UnitId, UnitRows};
use review_core::{
    Clock, ProviderError, PullRequestScope, PullRequestState, PullRequestSummary, StateFilter,
    UserIdentity,
};

use super::note;
use crate::cache::cold::ColdTier;
use crate::lists::fixture::{
    at, full, key, planned, planned_keeping, pr, row, shown, stamp, store, unit_key,
};
use crate::lists::{ConnectionStamp, ListKey, ListStore, Origin, UnitKey, restore};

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

// Known rows: what a repository's list shows of other lists' rows before its own answer, and what
// it says about them (review of prl-interest round b, last round).

/// The list of `name` on its repository page.
fn repository(name: &str) -> ListKey {
    ListKey {
        scope: PullRequestScope::Repository,
        repository: Some(name.into()),
        ..key(StateFilter::Open)
    }
}

/// `lists`, its shown lists saved to `dir` and read back by a new store on `clock`: the next run.
fn restarted(lists: &ListStore, clock: &ManualClock, dir: &ScratchDir) -> ListStore {
    let cold = ColdTier::new(&dir.app_paths());
    lists.save(&cold);
    cold.flush();
    let next = ListStore::new(Arc::new(clock.clone()));
    next.adopt(restore(&cold, clock.wall()));
    next
}

/// Regression (review of round b's last round, entry 1): after a restart a repository's list showed
/// a known row from an overview answer older than its own saved answer, which no longer listed it.
/// A known row comes only from a unit that answered later than the list's own newest answer.
#[test]
fn a_saved_own_answer_keeps_out_known_rows_older_than_it() {
    let dir = ScratchDir::new("lists-known-older");
    let (lists, clock) = store();
    let (overview, site) = (key(StateFilter::Open), repository("acme/app"));
    planned(&lists, &overview, &["search"]);
    planned(&lists, &site, &["repo:acme/app"]);
    lists.merge_answer(&unit_key("search"), at(0), full(vec![row(1), row(2)]));
    clock.advance(Duration::from_secs(5));
    lists.merge_answer(&unit_key("repo:acme/app"), at(5), full(vec![row(2)]));
    assert_eq!((shown(&lists, &overview), shown(&lists, &site)), (vec![1, 2], vec![2]));

    let next = restarted(&lists, &clock, &dir);
    let view = next.view(&site).expect("restored");
    assert_eq!(shown(&next, &site), [2], "the own answer dropped row 1");
    assert!(!view.is_known(&pr(1)));
    assert_eq!(view.age, Some(at(5)), "the own answer's age");

    clock.advance(Duration::from_secs(4));
    next.merge_answer(&unit_key("search"), at(9), full(vec![row(1), row(2), row(3)]));
    let view = next.view(&site).expect("restored");
    assert!(view.is_known(&pr(3)), "an answer later than the own one brings its rows");
    assert_eq!(view.age, Some(at(5)), "a known row names no age");
}

/// Regression (review of round b's fix2, entry 3): a delta of the overview's unit, later than the
/// list's own saved answer, brought back after a restart a row the own answer had dropped: a delta
/// adds ids and lists none of the old ones again, yet moved the unit's answer time. Only a unit's
/// last full answer dates the rows it holds.
#[test]
fn a_peer_delta_after_the_own_answer_brings_back_no_dropped_row() {
    let dir = ScratchDir::new("lists-known-delta");
    let (lists, clock) = store();
    let (overview, site) = (key(StateFilter::Open), repository("acme/app"));
    planned(&lists, &overview, &["search"]);
    planned(&lists, &site, &["repo:acme/app"]);
    lists.merge_answer(&unit_key("search"), at(0), full(vec![row(1), row(2)]));
    clock.advance(Duration::from_secs(5));
    lists.merge_answer(&unit_key("repo:acme/app"), at(5), full(vec![row(2)]));
    clock.advance(Duration::from_secs(4));
    let delta = UnitRows { kind: AnswerKind::Delta, ..full(vec![row(2)]) };
    lists.merge_answer(&unit_key("search"), at(9), delta);
    assert_eq!((shown(&lists, &overview), shown(&lists, &site)), (vec![1, 2], vec![2]));

    let next = restarted(&lists, &clock, &dir);
    let view = next.view(&site).expect("restored");
    assert!(
        !view.is_known(&pr(1)),
        "the overview's delta lists row 1 no newer than the own answer"
    );
    assert_eq!(shown(&next, &site), [2]);
}

/// A full answer of pull requests `numbers` that stopped at its row limit.
fn cut_of(numbers: &[u64], total: Option<u64>) -> UnitRows {
    let rows: Vec<_> = numbers.iter().copied().map(row).collect();
    UnitRows { truncated: Some(Truncated { shown: rows.len(), total }), ..full(rows) }
}

/// Regression (review of round b's last round, entries 2, 9 and 13): beside known rows a cut list's
/// footer counted them, "Showing the 3 most recently updated pull requests of 250" under a header
/// that counted 2. The cut counts the list's own rows.
#[test]
fn a_cut_counts_only_the_lists_own_rows_beside_known_ones() {
    let dir = ScratchDir::new("lists-cut-own-rows");
    let (lists, clock) = store();
    let (overview, site) = (key(StateFilter::Open), repository("acme/app"));
    planned(&lists, &overview, &["search"]);
    planned(&lists, &site, &["repo:acme/app"]);
    lists.merge_answer(&unit_key("search"), at(0), full(vec![row(1)]));
    lists.merge_answer(&unit_key("repo:acme/app"), at(0), cut_of(&[1, 2], Some(250)));
    assert_eq!(shown(&lists, &overview), [1]);
    assert_eq!(shown(&lists, &site).len(), 2);

    let next = restarted(&lists, &clock, &dir);
    clock.advance(Duration::from_secs(10));
    next.merge_answer(&unit_key("search"), at(10), full(vec![row(1), row(3)]));
    let view = next.view(&site).expect("restored");
    assert_eq!((view.rows.len(), view.is_known(&pr(3))), (3, true), "own rows 1 and 2, known 3");
    assert_eq!(view.truncated, Some(Truncated { shown: 2, total: Some(250) }));
}

/// Regression (review of round b's last round, entry 3): a known row of a healthy unit said "was
/// not updated" with the failure of the list's own unit. A known row is marked only when every
/// unit that brings it failed, and the mark names that unit, as every list that shows it does.
#[test]
fn a_known_row_fails_only_when_the_units_that_bring_it_failed() {
    let (lists, _clock) = store();
    let (overview, site) = (key(StateFilter::Open), repository("acme/app"));
    planned(&lists, &overview, &["a"]);
    planned(&lists, &site, &["repo:acme/app"]);
    lists.merge_answer(&unit_key("a"), at(0), full(vec![row(1)]));
    let failed = |key: &ListKey| {
        let view = lists.view(key).expect("planned");
        view.failure(&pr(1)).map(|note| note.id.to_string())
    };

    lists.fail_unit(&unit_key("repo:acme/app"), at(1), ProviderError::Network("reset".into()));
    assert!(lists.view(&site).expect("planned").is_known(&pr(1)));
    assert_eq!(failed(&site), None, "the unit that brings it answered");
    lists.fail_unit(&unit_key("a"), at(2), ProviderError::Network("reset".into()));
    assert_eq!(failed(&site).as_deref(), Some("a"), "the unit that brings it failed");
    assert_eq!(failed(&site), failed(&overview), "one mark on every list that shows it");
}

/// Review of round b's fix2, entry 4: a known row two units bring is marked only once both failed.
/// Each fails alone once, so whichever of the two a map visits first, one of the cases has the
/// healthy one behind the failed one; both failed, the mark names the first by id.
#[test]
fn a_known_row_with_one_healthy_bringer_is_not_failed() {
    let (lists, _clock) = store();
    let (overview, site) = (key(StateFilter::Open), repository("acme/app"));
    planned(&lists, &overview, &["a", "b"]);
    planned(&lists, &site, &["repo:acme/app"]);
    for id in ["a", "b"] {
        lists.merge_answer(&unit_key(id), at(0), full(vec![row(1)]));
    }
    let fail = |id: &str, asked| {
        lists.fail_unit(&unit_key(id), at(asked), ProviderError::Network("reset".into()));
    };
    let failed = || {
        let view = lists.view(&site).expect("planned");
        view.failure(&pr(1)).map(|note| note.id.to_string())
    };
    fail("repo:acme/app", 1);

    fail("b", 2);
    assert_eq!(failed(), None, "a still brings it");
    lists.merge_answer(&unit_key("b"), at(3), full(vec![row(1)]));
    fail("a", 4);
    assert_eq!(failed(), None, "b still brings it");
    fail("b", 5);
    assert_eq!(failed().as_deref(), Some("a"), "both failed: the first by id");
}

/// Regression (review of round b's last round, entries 5 and 15): a preview named the age of the
/// lists that brought its rows, in a tooltip and, beside an own saved answer, in the chip. The
/// view's age is the age of the list's own answers.
#[test]
fn a_preview_names_no_age_of_the_lists_that_brought_its_rows() {
    let (lists, _clock) = store();
    let (overview, site) = (key(StateFilter::Open), repository("acme/app"));
    planned(&lists, &overview, &["search"]);
    planned(&lists, &site, &["repo:acme/app"]);
    lists.merge_answer(&unit_key("search"), at(0), full(vec![row(1)]));
    let view = lists.view(&site).expect("planned");
    assert_eq!((view.known, view.age), (Some(Origin::Answered), None));
}

/// Regression (review of round b's last round, entries 6 and 16): known rows created at once came
/// out of a map in its order, which changed from rebuild to rebuild, so two rows swapped places
/// and the view's version moved while nothing changed. They keep one order, by number.
#[test]
fn known_rows_of_one_creation_time_keep_their_order() {
    let (lists, clock) = store();
    let (overview, site) = (key(StateFilter::Open), repository("acme/app"));
    let elsewhere = key(StateFilter::Merged);
    planned(&lists, &overview, &["search"]);
    planned(&lists, &site, &["repo:acme/app"]);
    planned(&lists, &elsewhere, &["other"]);
    lists.merge_answer(&unit_key("search"), at(0), full((1..=6).map(row).collect()));
    assert_eq!(shown(&lists, &site), [6, 5, 4, 3, 2, 1], "by number, the newest first");
    let version = lists.version(&site);
    for round in 1..=20 {
        clock.advance(Duration::from_secs(1));
        lists.merge_answer(&unit_key("other"), at(round), full(Vec::new()));
        assert_eq!(shown(&lists, &site), [6, 5, 4, 3, 2, 1], "round {round}");
        assert_eq!(lists.version(&site), version, "round {round}: nothing changed");
    }
}

/// Review of round b's last round, entry 17 (part 1): a repository's list shows known rows of its
/// own state only, never the merged rows another state's list brought.
#[test]
fn a_repositorys_list_shows_known_rows_of_its_own_state_only() {
    let (lists, _clock) = store();
    let (open, merged) = (key(StateFilter::Open), key(StateFilter::Merged));
    let site = repository("acme/app");
    let merged_site = ListKey { state: StateFilter::Merged, ..site.clone() };
    planned(&lists, &open, &["search"]);
    planned(&lists, &merged, &["search-merged"]);
    planned(&lists, &site, &["repo:acme/app"]);
    planned(&lists, &merged_site, &["repo:acme/app:merged"]);
    lists.merge_answer(&unit_key("search"), at(0), full(vec![row(1), row(2)]));
    let gone = PullRequestSummary { state: PullRequestState::Merged, ..row(7) };
    lists.merge_answer(&unit_key("search-merged"), at(0), full(vec![gone]));
    let mut open_rows = shown(&lists, &site);
    open_rows.sort_unstable();
    assert_eq!(open_rows, [1, 2], "the open rows only");
    assert_eq!(shown(&lists, &merged_site), [7], "the merged list's known row");
}

/// Review of round b's last round, entry 17 (part 2): only a list of the role list's own
/// connection vouches for a row; a list of another connection with the same unit id does not.
#[test]
fn a_role_list_of_another_connection_vouches_for_nothing() {
    let (lists, _clock) = store();
    let mine = ListKey { scope: PullRequestScope::CreatedByMe, ..repository("acme/app") };
    let overview = key(StateFilter::Open);
    let other = ConnectionStamp::new("gl", "0a0a");
    let elsewhere = ListKey {
        connection: other.clone(),
        scope: PullRequestScope::CreatedByMe,
        ..overview.clone()
    };
    assert_ne!(other, stamp(), "another connection");
    planned(&lists, &mine, &["mine:acme/app"]);
    planned(&lists, &overview, &["mine:involved"]);
    planned_keeping(&lists, &elsewhere, &["mine:involved"], Keep::AuthoredBy("me".into()));
    let me = UserIdentity { login: Some("Me".into()), ..UserIdentity::default() };
    let written = PullRequestSummary { author: me, ..row(4) };
    lists.merge_answer(&unit_key("mine:involved"), at(0), full(vec![written.clone()]));
    let theirs = UnitKey { connection: other, unit: UnitId::new("mine:involved") };
    lists.merge_answer(&theirs, at(0), full(vec![written]));
    assert_eq!(shown(&lists, &mine), Vec::<u64>::new(), "no list of its connection and role");
}
