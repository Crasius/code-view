//! Unit state through the store: answer times, errors, pending loads, membership.

use std::sync::Arc;
use std::time::Duration;

use review_core::listing::{AnswerKind, ErrorKind, Truncated, UnitRows, Window};
use review_core::{AccessProblem, ProviderError, PullRequestSummary, StateFilter};

use crate::lists::DetailBy;
use crate::lists::fixture::{at, full, key, planned, pr, row, shown, store, unit_key, updated};
use crate::lists::{ListState, Merged, Overlay, Source, Want, WrittenPart};

fn network() -> ProviderError {
    ProviderError::Network("connection reset".into())
}

fn note_of(store: &crate::lists::ListStore, id: &str) -> crate::lists::UnitNote {
    let view = store.view(&key(StateFilter::Open)).expect("planned");
    view.units.iter().find(|note| note.id.as_str() == id).expect("a unit of the list").clone()
}

/// The overview's unit failed. Another unit's answer, the pull request page and a write change a
/// row it lists: its error and its answer time stay until its own answer.
#[test]
fn only_a_units_own_answer_clears_its_error_or_moves_its_time() {
    let (store, clock) = store();
    planned(&store, &key(StateFilter::Open), &["overview", "repository"]);
    store.merge_answer(&unit_key("overview"), at(0), full(vec![row(1)]));
    clock.advance(Duration::from_secs(60));
    store.fail_unit(&unit_key("overview"), at(60), network());

    let renamed = PullRequestSummary { title: "Renamed".into(), ..updated(row(1), 1) };
    // Asked by now: a detail asked after now is refused.
    store.merge_answer(&unit_key("repository"), at(50), full(vec![renamed]));
    store.learn_row(&pr(1), updated(row(1), 2), DetailBy::Page, at(60));
    let source = store.observation(&pr(1)).map(|seen| seen.source);
    assert_eq!(source, Some(Source::Detail(DetailBy::Page)), "the detail landed");
    let written = Overlay {
        row: pr(1),
        apply: Arc::new(|row: &mut PullRequestSummary| {
            let is_changed = row.title != "Written";
            row.title = "Written".into();
            is_changed
        }),
        part: WrittenPart::Row,
        written: at(90),
        expires: at(210),
    };
    store.overlay(written, Want { by_user: false, class: 1 });
    assert_eq!(store.row(&pr(1)).unwrap().title, "Written");
    let overview = note_of(&store, "overview");
    assert_eq!(overview.error.map(|error| error.kind), Some(ErrorKind::Network));
    assert_eq!(overview.answered_at, Some(at(0)), "no answer of its own since");
    assert_eq!(
        store.view(&key(StateFilter::Open)).unwrap().state,
        ListState::PartlyFailed { failed: 1, of: 2 }
    );

    clock.advance(Duration::from_secs(60));
    store.merge_answer(&unit_key("overview"), at(110), full(vec![row(1)]));
    let overview = note_of(&store, "overview");
    assert!(overview.error.is_none(), "its own answer clears it");
    assert_eq!(overview.answered_at, Some(at(120)));
}

/// A failed unit keeps its rows and its age on screen and names the failure; a failure sent
/// before the held answer is no news.
#[test]
fn a_failed_unit_keeps_its_rows_and_its_age() {
    let (store, clock) = store();
    let open = key(StateFilter::Open);
    planned(&store, &open, &["group:a", "group:b"]);
    store.merge_answer(&unit_key("group:a"), at(0), full(vec![row(1)]));
    clock.advance(Duration::from_secs(30));
    store.merge_answer(&unit_key("group:b"), at(30), full(vec![row(2)]));
    clock.advance(Duration::from_secs(270));

    assert_eq!(store.fail_unit(&unit_key("group:a"), at(300), network()), Merged::Taken);
    let view = store.view(&open).unwrap();
    assert_eq!(shown(&store, &open), [1, 2], "the failed unit's row stays");
    assert_eq!(note_of(&store, "group:a").answered_at, Some(at(0)), "its own age stays");
    assert_eq!(view.age, Some(at(0)), "the list is as old as the failed unit's rows");
    assert_eq!(view.state, ListState::PartlyFailed { failed: 1, of: 2 });
    assert_eq!(note_of(&store, "group:b").error.map(|error| error.kind), None, "fails alone");

    clock.advance(Duration::from_secs(10));
    store.merge_answer(&unit_key("group:a"), at(310), full(vec![row(1)]));
    assert_eq!(store.fail_unit(&unit_key("group:a"), at(305), network()), Merged::Refused);
    assert!(note_of(&store, "group:a").error.is_none());
}

/// F5 at 20 while a fetch sent at 10 runs: that fetch's answer does not serve it; a fetch sent at
/// 20 or later does. A second request joins the first, keeping the user's and the urgent class.
#[test]
fn pending_is_cleared_only_by_a_fetch_started_after_it() {
    let (store, clock) = store();
    let open = key(StateFilter::Open);
    planned(&store, &open, &["search"]);
    let pending =
        || store.facts().into_iter().find(|facts| facts.key == unit_key("search")).unwrap().pending;
    clock.advance(Duration::from_secs(20));
    store.want(std::slice::from_ref(&open), Want { by_user: true, class: 0 }, at(20));
    store.want(std::slice::from_ref(&open), Want { by_user: false, class: 2 }, at(15));
    let asked = pending().expect("asked");
    assert_eq!((asked.want, asked.not_before), (Want { by_user: true, class: 0 }, at(20)));
    assert_eq!(store.view(&open).unwrap().state, ListState::Loading { answered: 0, of: 1 });

    store.merge_answer(&unit_key("search"), at(10), full(vec![row(1)]));
    assert!(pending().is_some(), "a fetch sent before the request");
    assert_eq!(store.view(&open).unwrap().state, ListState::Checking);

    store.merge_answer(&unit_key("search"), at(20), full(vec![row(1)]));
    assert_eq!(pending(), None);
    assert_eq!(store.view(&open).unwrap().state, ListState::Checked);
}

/// A delta adds what is new in front and updates what it names; a full answer replaces the ids.
#[test]
fn a_delta_adds_and_a_full_answer_replaces_the_ids() {
    let (store, _clock) = store();
    let all = key(StateFilter::All);
    planned(&store, &all, &["owner"]);
    let unit = unit_key("owner");
    let truncated = Some(Truncated { shown: 2, total: Some(40) });
    let window = Some(Window { days: 30 });
    let sso = AccessProblem {
        status: 403,
        title: "Blocked by single sign-on".into(),
        fix: String::new(),
        actions: Vec::new(),
    };
    let first = full(vec![row(1), row(2)]);
    store.merge_answer(&unit, at(0), UnitRows { truncated, window, access: Some(sso), ..first });

    let renamed = PullRequestSummary { title: "Renamed".into(), ..row(2) };
    let delta = UnitRows { kind: AnswerKind::Delta, ..full(vec![row(3), renamed]) };
    store.merge_answer(&unit, at(10), delta);
    // The rows share their creation time: they keep the unit's order, the new one in front.
    assert_eq!(shown(&store, &all), [3, 1, 2], "the delta's new row joins, none leaves");
    assert_eq!(store.row(&pr(2)).unwrap().title, "Renamed");
    let note = store.view(&all).unwrap().units[0].clone();
    assert_eq!((note.truncated, note.window), (truncated, window), "a delta reports neither");
    assert!(note.access.is_some(), "nor the access problem");

    store.merge_answer(&unit, at(20), full(vec![row(3)]));
    assert_eq!(shown(&store, &all), [3], "rows a full answer leaves out left the unit");
    assert_eq!(store.row(&pr(1)), None, "a row no unit names is dropped");
    let note = store.view(&all).unwrap().units[0].clone();
    assert_eq!((note.truncated, note.window, note.access), (None, None, None), "a full answer");
}
