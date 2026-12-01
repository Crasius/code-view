//! The disk form: what an earlier run left, as the next run reads it back.

use std::time::Duration;

use cv_testkit::ScratchDir;
use cv_testkit::clock::ManualClock;
use review_core::listing::UnitRows;
use review_core::{Clock, PullRequestSummary, StateFilter};

use crate::cache::cold::ColdTier;
use crate::lists::fixture::{at, full, key, planned, row, shown, store, unit, unit_key};
use crate::lists::{ListState, ListStore, Origin, restore};

/// The next run: a store of its own that took in what `cold` holds at `clock`'s time.
fn next_run(cold: &ColdTier, clock: &ManualClock) -> ListStore {
    let store = ListStore::new(std::sync::Arc::new(clock.clone()));
    store.adopt(restore(cold, clock.wall()));
    store
}

/// Rows of an earlier run come back with the time their host answered them, say they are saved,
/// and turn current with this run's own answer.
#[test]
fn a_restored_unit_keeps_its_answer_time() {
    let dir = ScratchDir::new("lists-restored-time");
    let cold = ColdTier::new(&dir.app_paths());
    let (store, clock) = store();
    let open = key(StateFilter::Open);
    planned(&store, &open, &["repo:acme/app"]);
    store.merge_answer(&unit_key("repo:acme/app"), at(0), full(vec![row(1)]));
    assert_eq!(shown(&store, &open), [1]);
    store.save(&cold);
    cold.flush();

    clock.advance(Duration::from_secs(3_600));
    let restarted = next_run(&cold, &clock);
    let view = restarted.view(&open).expect("the list of the last run");
    assert_eq!((view.age, view.state), (Some(at(0)), ListState::Saved));
    assert_eq!(view.units[0].origin, Some(Origin::Restored));
    assert_eq!(shown(&restarted, &open), [1]);
    let facts = restarted.facts().into_iter().find(|facts| facts.key == unit_key("repo:acme/app"));
    assert_eq!(facts.map(|facts| facts.unit), Some(unit("repo:acme/app")), "with its repository");

    restarted.merge_answer(&unit_key("repo:acme/app"), at(3_600), full(vec![row(1)]));
    let view = restarted.view(&open).unwrap();
    assert_eq!((view.age, view.state), (Some(at(3_600)), ListState::Checked));
}

/// A list nobody looked at for a week is not brought back; one seen within the week is.
#[test]
fn an_entry_not_shown_for_a_week_is_not_restored() {
    let dir = ScratchDir::new("lists-week-old");
    let cold = ColdTier::new(&dir.app_paths());
    let (store, clock) = store();
    let (open, merged) = (key(StateFilter::Open), key(StateFilter::Merged));
    planned(&store, &open, &["open"]);
    planned(&store, &merged, &["merged"]);
    store.merge_answer(&unit_key("open"), at(0), full(vec![row(1)]));
    store.merge_answer(&unit_key("merged"), at(0), full(vec![row(2)]));
    assert!(store.view(&merged).is_some(), "shown at the start");
    clock.advance(Duration::from_hours(24));
    assert!(store.view(&open).is_some(), "shown a day later");
    store.save(&cold);
    cold.flush();

    clock.advance(Duration::from_mins(6 * 24 * 60 + 1));
    let restarted = next_run(&cold, &clock);
    assert!(restarted.view(&merged).is_none(), "last shown more than a week ago");
    assert_eq!(shown(&restarted, &open), [1]);
}

/// The overview's owners, found by the reach lookup of the last run, come back as units of its
/// recipe, so their rows show before the lookup runs again.
#[test]
fn the_unit_list_of_the_last_run_is_restored() {
    let dir = ScratchDir::new("lists-found-units");
    let cold = ColdTier::new(&dir.app_paths());
    let (store, clock) = store();
    let open = key(StateFilter::Open);
    planned(&store, &open, &["reach"]);
    let found = UnitRows { found: vec![unit("owner:acme")], ..full(Vec::new()) };
    store.merge_answer(&unit_key("reach"), at(0), found);
    store.merge_answer(&unit_key("owner:acme"), at(1), full(vec![row(4)]));
    assert_eq!(shown(&store, &open), [4]);
    store.save(&cold);
    cold.flush();

    let restarted = next_run(&cold, &clock);
    let units: Vec<String> =
        restarted.view(&open).unwrap().units.iter().map(|note| note.id.to_string()).collect();
    assert_eq!(units, ["reach", "owner:acme"]);
    assert_eq!(shown(&restarted, &open), [4]);
    let owner = restarted.facts().into_iter().find(|facts| facts.key == unit_key("owner:acme"));
    assert_eq!(owner.map(|facts| facts.unit), Some(unit("owner:acme")));
}

/// A unit is written again at once when its rows changed, and only every five minutes when only
/// its answer time moved.
#[test]
fn a_unit_is_written_when_it_changed_or_five_minutes_on() {
    let dir = ScratchDir::new("lists-write-rate");
    let cold = ColdTier::new(&dir.app_paths());
    let (store, clock) = store();
    let open = key(StateFilter::Open);
    planned(&store, &open, &["search"]);
    let answer_at = |seconds: u64, rows: Vec<PullRequestSummary>| {
        clock.advance(at(seconds).since(clock.wall()));
        store.merge_answer(&unit_key("search"), at(seconds), full(rows));
        assert!(store.view(&open).is_some(), "shown, so its entry is saved");
        store.save(&cold);
        cold.flush();
        next_run(&cold, &clock).view(&open).and_then(|view| view.age)
    };

    assert_eq!(answer_at(0, vec![row(1)]), Some(at(0)));
    assert_eq!(answer_at(60, vec![row(1)]), Some(at(0)), "only the time moved");
    assert_eq!(answer_at(300, vec![row(1)]), Some(at(300)), "five minutes since the write");
    assert_eq!(answer_at(360, vec![row(1), row(2)]), Some(at(360)), "a new row");
}
