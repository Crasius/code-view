//! The disk form: what an earlier run left, as the next run reads it back.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use cv_testkit::ScratchDir;
use cv_testkit::clock::ManualClock;
use review_core::listing::{AnswerKind, Keep, Reports, ReviewerReport, UnitRows};
use review_core::{
    Clock, PullRequestScope, PullRequestSummary, ReviewVote, Reviewer, StateFilter, UserIdentity,
};

use crate::cache::cold::ColdTier;
use crate::lists::fixture::{
    at, full, key, planned, planned_keeping, planned_reporting, pr, row, shown, store, unit,
    unit_key, updated,
};
use crate::lists::policy::{Hosts, Inputs, Now, SHOWN, decide};
use crate::lists::{
    Decision, Lease, ListKey, ListState, ListStore, Origin, Presence, Schedule, restore,
};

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

/// A full answer of `ids` found units and no rows.
fn finds(ids: &[&str]) -> UnitRows {
    UnitRows { found: ids.iter().map(|id| unit(id)).collect(), ..full(Vec::new()) }
}

/// The unit ids the list of `key` names now.
fn units_of(store: &ListStore, key: &ListKey) -> Vec<String> {
    store.units_of(key).iter().map(|unit| unit.unit.to_string()).collect()
}

/// A saved run: "Created by me" under the reach `reach:a`, which found the shared `listing`; the
/// listing holds a row by "me" and one by someone else.
fn saved_role_list(cold: &ColdTier) -> (ListKey, ManualClock) {
    let (store, clock) = store();
    let mine = ListKey { scope: PullRequestScope::CreatedByMe, ..key(StateFilter::Open) };
    planned_keeping(&store, &mine, &["reach:a"], Keep::AuthoredBy("me".into()));
    store.merge_answer(&unit_key("reach:a"), at(0), finds(&["listing"]));
    let by = |number: u64, login: &str| PullRequestSummary {
        author: UserIdentity { login: Some(login.into()), ..UserIdentity::default() },
        ..row(number)
    };
    store.merge_answer(&unit_key("listing"), at(1), full(vec![by(1, "me"), by(2, "other")]));
    assert_eq!(shown(&store, &mine), [1]);
    store.save(cold);
    cold.flush();
    (mine, clock)
}

/// Regression (second review of the Azure DevOps units): the units an earlier run's reach found
/// were adopted under any recipe, so a role list planned at the next start under another recipe
/// and "keep all" showed everybody's rows. A restored found unit joins only a list that names its
/// finder, whether the page plans the list before or after the restore lands.
#[test]
fn a_restored_found_unit_is_not_adopted_under_another_recipe() {
    let dir = ScratchDir::new("lists-found-other-recipe");
    let cold = ColdTier::new(&dir.app_paths());
    let (mine, clock) = saved_role_list(&cold);

    let restored_first = next_run(&cold, &clock);
    planned(&restored_first, &mine, &["reach:b"]);
    let planned_first = ListStore::new(std::sync::Arc::new(clock.clone()));
    planned(&planned_first, &mine, &["reach:b"]);
    planned_first.adopt(restore(&cold, clock.wall()));

    for (order, store) in
        [("restore, then plan", restored_first), ("plan, then restore", planned_first)]
    {
        assert_eq!(units_of(&store, &mine), ["reach:b"], "{order}");
        assert_eq!(shown(&store, &mine), Vec::<u64>::new(), "{order}");
    }
}

/// A list planned under another recipe that still holds the finder takes the restored units it
/// found (rule 6 as built: a pair joins wherever its finder is a unit of the entry), whether the
/// page plans the list before or after the restore lands.
#[test]
fn a_restored_found_unit_joins_another_recipe_that_holds_its_finder() {
    let dir = ScratchDir::new("lists-found-shared-finder");
    let cold = ColdTier::new(&dir.app_paths());
    let (store, clock) = store();
    let open = key(StateFilter::Open);
    planned(&store, &open, &["reach"]);
    store.merge_answer(&unit_key("reach"), at(0), finds(&["owner:a"]));
    store.merge_answer(&unit_key("owner:a"), at(1), full(vec![row(4)]));
    assert_eq!(shown(&store, &open), [4]);
    store.save(&cold);
    cold.flush();

    let restored_first = next_run(&cold, &clock);
    planned(&restored_first, &open, &["reach", "other"]);
    let planned_first = ListStore::new(std::sync::Arc::new(clock.clone()));
    planned(&planned_first, &open, &["reach", "other"]);
    planned_first.adopt(restore(&cold, clock.wall()));

    for (order, store) in
        [("restore, then plan", restored_first), ("plan, then restore", planned_first)]
    {
        assert_eq!(units_of(&store, &open), ["reach", "other", "owner:a"], "{order}");
        assert_eq!(shown(&store, &open), [4], "{order}");
    }
}

/// Regression (review of prl-found-units): a list the page planned and showed before the restore
/// landed was marked as written when the restore came, though its file still held the old recipe.
/// So the next start read the old recipe again and not the unit files of the new one. A list
/// planned under another recipe is written once after the restore, and the start after has its
/// rows.
#[test]
fn a_list_shown_before_the_restore_is_saved_under_the_recipe_it_has_now() {
    let dir = ScratchDir::new("lists-planned-before-restore");
    let cold = ColdTier::new(&dir.app_paths());
    let (store, clock) = store();
    let open = key(StateFilter::Open);
    planned(&store, &open, &["reach"]);
    store.merge_answer(&unit_key("reach"), at(0), finds(&["owner:a"]));
    store.merge_answer(&unit_key("owner:a"), at(1), full(vec![row(4)]));
    assert_eq!(shown(&store, &open), [4]);
    store.save(&cold);
    cold.flush();

    // The app's order: the page plans and shows the list, then the restore lands.
    let second = ListStore::new(std::sync::Arc::new(clock.clone()));
    planned(&second, &open, &["reach", "other"]);
    assert!(second.view(&open).is_some(), "shown before the restore");
    second.adopt(restore(&cold, clock.wall()));
    second.merge_answer(&unit_key("other"), at(60), full(vec![row(7)]));
    assert_eq!(units_of(&second, &open), ["reach", "other", "owner:a"]);
    second.save(&cold);
    cold.flush();

    let third = next_run(&cold, &clock);
    assert_eq!(units_of(&third, &open), ["reach", "other", "owner:a"]);
    let mut rows = shown(&third, &open);
    rows.sort_unstable();
    assert_eq!(rows, [4, 7], "the rows of the unit only the new recipe names, from the disk");
}

/// Regression guard (review of prl-found-units): a change of the found units is written at once,
/// not only five minutes on: a full answer that adds or drops one and a delta that adds one each
/// reach the entry file at the next save.
#[test]
fn a_change_of_the_found_units_is_saved_at_once() {
    let dir = ScratchDir::new("lists-found-saved-at-once");
    let cold = ColdTier::new(&dir.app_paths());
    let (store, clock) = store();
    let open = key(StateFilter::Open);
    planned(&store, &open, &["reach"]);
    assert!(store.view(&open).is_some(), "shown, so its entry is saved");
    let saved = || {
        store.save(&cold);
        cold.flush();
        units_of(&next_run(&cold, &clock), &open)
    };
    assert_eq!(saved(), ["reach"], "on the disk without found units");

    store.merge_answer(&unit_key("reach"), at(0), finds(&["owner:acme", "owner:gone"]));
    store.merge_answer(&unit_key("owner:acme"), at(1), full(vec![row(4)]));
    store.merge_answer(&unit_key("owner:gone"), at(1), full(vec![row(5)]));
    assert_eq!(saved(), ["reach", "owner:acme", "owner:gone"], "a full answer that adds");

    store.merge_answer(&unit_key("reach"), at(60), finds(&["owner:acme"]));
    assert_eq!(saved(), ["reach", "owner:acme"], "a full answer that drops");

    let delta = UnitRows { kind: AnswerKind::Delta, ..finds(&["owner:late"]) };
    store.merge_answer(&unit_key("reach"), at(120), delta);
    store.merge_answer(&unit_key("owner:late"), at(121), full(vec![row(6)]));
    assert_eq!(saved(), ["reach", "owner:acme", "owner:late"], "a delta that adds");
}

/// A restored found unit leaves at its finder's first full answer that no longer names it.
#[test]
fn a_restored_found_unit_leaves_when_its_finder_no_longer_names_it() {
    let dir = ScratchDir::new("lists-found-leaves");
    let cold = ColdTier::new(&dir.app_paths());
    let (store, clock) = store();
    let open = key(StateFilter::Open);
    planned(&store, &open, &["reach"]);
    store.merge_answer(&unit_key("reach"), at(0), finds(&["owner:acme", "owner:gone"]));
    store.merge_answer(&unit_key("owner:acme"), at(1), full(vec![row(4)]));
    store.merge_answer(&unit_key("owner:gone"), at(1), full(vec![row(5)]));
    assert_eq!(shown(&store, &open), [4, 5]);
    store.save(&cold);
    cold.flush();

    let restarted = next_run(&cold, &clock);
    planned(&restarted, &open, &["reach"]);
    assert_eq!(units_of(&restarted, &open), ["reach", "owner:acme", "owner:gone"]);
    restarted.merge_answer(&unit_key("reach"), at(3_600), finds(&["owner:acme"]));
    assert_eq!(units_of(&restarted, &open), ["reach", "owner:acme"]);
    assert_eq!(shown(&restarted, &open), [4]);
}

/// An entry file of the layout before the finders were saved is skipped: that start has no saved
/// list, the next one has.
#[test]
fn an_entry_file_of_the_old_layout_is_skipped() {
    let dir = ScratchDir::new("lists-old-entry");
    let cold = ColdTier::new(&dir.app_paths());
    let (store, clock) = store();
    let open = key(StateFilter::Open);
    planned(&store, &open, &["repo:acme/app"]);
    store.merge_answer(&unit_key("repo:acme/app"), at(0), full(vec![row(1)]));
    assert_eq!(shown(&store, &open), [1]);
    store.save(&cold);
    let old = serde_json::json!({
        "connection": { "id": open.connection.id, "digest": open.connection.digest },
        "scope": open.scope, "state": open.state, "repository": open.repository,
        "keep": Keep::All, "recipe": ["repo:acme/app"], "found": [],
        "shown_at": at(0).unix_millis(),
    });
    let payload = serde_json::to_vec(&old).ok();
    cold.write(super::ENTRY_KIND, 1, super::entry_file(&open), move || payload);
    cold.flush();

    let restarted = next_run(&cold, &clock);
    assert!(restarted.view(&open).is_none(), "the old entry file is not read");

    planned(&restarted, &open, &["repo:acme/app"]);
    restarted.merge_answer(&unit_key("repo:acme/app"), at(60), full(vec![row(1)]));
    assert_eq!(shown(&restarted, &open), [1]);
    restarted.save(&cold);
    cold.flush();
    let third = next_run(&cold, &clock);
    assert_eq!(shown(&third, &open), [1], "the start after it has its saved list");
}

/// What the units of `key` report in `store`, by unit id.
fn reports_of(store: &ListStore, key: &ListKey) -> Vec<(String, Reports)> {
    let ids = units_of(store, key);
    let facts = store.facts();
    let reports = |id: &String| {
        let facts = facts.iter().find(|facts| facts.key.unit.as_str() == id.as_str());
        facts.map_or(Reports::NOTHING, |facts| facts.unit.reports)
    };
    ids.iter().map(|id| (id.clone(), reports(id))).collect()
}

/// Each value of what a unit reports is saved with the unit and comes back.
#[test]
fn what_a_unit_reports_survives_a_restart() {
    let dir = ScratchDir::new("lists-reports-round-trip");
    let cold = ColdTier::new(&dir.app_paths());
    let (store, clock) = store();
    let open = key(StateFilter::Open);
    let units = [
        ("nothing", Reports::NOTHING),
        ("asked", Reports { reviewers: ReviewerReport::Asked, ..Reports::NOTHING }),
        ("requested", Reports { reviewers: ReviewerReport::Requested, ..Reports::NOTHING }),
        ("votes", Reports { reviewers: ReviewerReport::WithVotes, ..Reports::NOTHING }),
        ("checks", Reports { checks: true, ..Reports::NOTHING }),
        ("lines", Reports { line_counts: true, ..Reports::NOTHING }),
        ("full", Reports { checks: true, line_counts: true, reviewers: ReviewerReport::WithVotes }),
    ];
    planned_reporting(&store, &open, &units);
    for (number, (id, _)) in (1..).zip(units) {
        store.merge_answer(&unit_key(id), at(0), full(vec![row(number)]));
    }
    let expected: Vec<(String, Reports)> =
        units.iter().map(|(id, reports)| ((*id).to_owned(), *reports)).collect();
    assert_eq!(reports_of(&store, &open), expected);
    assert!(store.view(&open).is_some(), "shown, so its entry is saved");
    store.save(&cold);
    cold.flush();

    assert_eq!(reports_of(&next_run(&cold, &clock), &open), expected);
}

/// A saved unit that reports nothing takes what this run's recipe says it reports, whether the
/// page plans the list before or after the restore lands, before its first answer merges: that
/// answer's empty reviewer list then names no reviewer.
#[test]
fn this_runs_recipe_replaces_what_a_saved_unit_reports() {
    let dir = ScratchDir::new("lists-reports-new-recipe");
    let cold = ColdTier::new(&dir.app_paths());
    let (store, clock) = store();
    let open = key(StateFilter::Open);
    planned(&store, &open, &["org"]);
    let ann = UserIdentity { id: "ann".into(), ..UserIdentity::default() };
    let reviewer =
        Reviewer { identity: ann, vote: ReviewVote::None, is_required: false, is_group: false };
    let asked = PullRequestSummary { reviewers: vec![reviewer], ..row(1) };
    store.merge_answer(&unit_key("org"), at(0), full(vec![asked]));
    assert_eq!(shown(&store, &open), [1]);
    store.save(&cold);
    cold.flush();

    let votes = Reports { reviewers: ReviewerReport::WithVotes, ..Reports::NOTHING };
    let restored_first = next_run(&cold, &clock);
    planned_reporting(&restored_first, &open, &[("org", votes)]);
    let planned_first = ListStore::new(std::sync::Arc::new(clock.clone()));
    planned_reporting(&planned_first, &open, &[("org", votes)]);
    planned_first.adopt(restore(&cold, clock.wall()));

    for (order, store) in
        [("restore, then plan", restored_first), ("plan, then restore", planned_first)]
    {
        assert_eq!(reports_of(&store, &open), [("org".to_owned(), votes)], "{order}");
        let restored = store.row(&pr(1)).unwrap().reviewers.len();
        assert_eq!(restored, 1, "{order}: the saved row names its reviewer");
        store.merge_answer(&unit_key("org"), at(60), full(vec![row(1)]));
        let reviewers = store.row(&pr(1)).unwrap().reviewers.len();
        assert_eq!(reviewers, 0, "{order}: the reviewer was removed");
    }
}

/// A unit file of the layout before units said what they report is skipped once, the flag or
/// not, and so is a unit file of this layout without it (malformed): that start shows the list
/// without the unit's rows. A file of this layout with the flag comes back.
#[test]
fn a_unit_file_of_the_old_version_is_skipped() {
    let dir = ScratchDir::new("lists-reports-old-unit");
    let cold = ColdTier::new(&dir.app_paths());
    let (store, clock) = store();
    let open = key(StateFilter::Open);
    planned(&store, &open, &["org"]);
    store.merge_answer(&unit_key("org"), at(0), full(vec![row(1)]));
    assert_eq!(shown(&store, &open), [1]);
    store.save(&cold);
    cold.flush();
    let saved = |reports: Option<Reports>| {
        let mut unit = serde_json::json!({ "id": "org", "label": "org", "rank": "Rest",
            "api": "rest", "kind": "Repository", "repository": null, "batch": 1 });
        if let Some(reports) = reports {
            unit["reports"] = serde_json::json!(reports);
        }
        serde_json::json!({
            "connection": { "id": open.connection.id, "digest": open.connection.digest },
            "unit": unit,
            "asked_at": at(0).unix_millis(), "answered_at": at(0).unix_millis(), "full_at": null,
            "truncated": null, "window": null, "page_size": null, "rows": [row(1)],
        })
    };
    let file = super::unit_file(&open.connection, &unit_key("org").unit);
    let this = super::UNIT_VERSION;

    for (layout, version, reports, rows) in [
        ("this version with the flag", this, Some(Reports::NOTHING), vec![1]),
        ("the old version without the flag", 1, None, Vec::new()),
        ("the old version with the flag", 1, Some(Reports::NOTHING), Vec::new()),
        ("this version without the flag", this, None, Vec::new()),
    ] {
        let payload = serde_json::to_vec(&saved(reports)).ok();
        cold.write(super::UNIT_KIND, version, file.clone(), move || payload);
        cold.flush();
        assert_eq!(shown(&next_run(&cold, &clock), &open), rows, "{layout}");
    }
}

/// The reviewer `login` with `vote`.
fn reviewer(login: &str, vote: ReviewVote) -> Reviewer {
    Reviewer {
        identity: UserIdentity {
            id: login.into(),
            login: Some(login.into()),
            ..Default::default()
        },
        vote,
        is_required: false,
        is_group: false,
    }
}

/// Pull request 1 at minute 1 with ann's approval and cy, who commented without a vote.
fn reviewed_by_ann_and_cy() -> PullRequestSummary {
    let reviewers = vec![reviewer("ann", ReviewVote::Approved), reviewer("cy", ReviewVote::None)];
    PullRequestSummary { reviewers, ..updated(row(1), 1) }
}

/// Regression guard (review of the second fix round of prl-row-reports): an answer bumps only the
/// answering unit's content, so a REST unit's file keeps the copy of a shared row it answered,
/// while the full unit's file holds the copy the full answer of the same batch brought after it.
/// At a restart that adopts the full unit first, the REST copy takes over by the merge guard's
/// equal ask time; at the full row's update time it keeps the full row's reviewers, in both orders
/// of the recipe, before any answer of this run.
#[test]
fn a_stale_rest_copy_on_disk_keeps_the_full_rows_reviewers() {
    let votes = Reports { checks: true, line_counts: true, reviewers: ReviewerReport::WithVotes };
    let rest = Reports { reviewers: ReviewerReport::Requested, ..Reports::NOTHING };
    let orders: [(&str, [(&str, Reports); 2]); 2] = [
        ("search adopted first", [("search", votes), ("rest", rest)]),
        ("rest adopted first", [("rest", rest), ("search", votes)]),
    ];
    for (order, units) in orders {
        let dir = ScratchDir::new(&format!("lists-stale-rest-copy-{}", units[0].0));
        let cold = ColdTier::new(&dir.app_paths());
        let (store, clock) = store();
        // Every ask lies in the past: a held ask after now would give way to any copy.
        clock.advance(Duration::from_secs(60));
        let open = key(StateFilter::Open);
        planned_reporting(&store, &open, &units);
        assert!(store.view(&open).is_some(), "shown, so its entry is saved");
        let requested = vec![reviewer("dee", ReviewVote::None)];
        let dee = PullRequestSummary { reviewers: requested, ..updated(row(1), 1) };
        store.merge_answer(&unit_key("rest"), at(10), full(vec![dee]));
        store.save(&cold);
        cold.flush();
        store.merge_answer(&unit_key("search"), at(10), full(vec![reviewed_by_ann_and_cy()]));
        store.save(&cold);
        cold.flush();

        let restarted = next_run(&cold, &clock);
        let reviewers = restarted.row(&pr(1)).expect("the saved row").reviewers.clone();
        assert_eq!(reviewers, reviewed_by_ann_and_cy().reviewers, "{order}");
    }
}

/// Regression (second review of prl-row-reports, entries 2, 6 and 7): which source brought a row's
/// reviewers was rebuilt at a restore by the order the units were adopted in and their ask times,
/// so after a restart a REST answer could drop the commenter a full answer brought, and the next
/// full answer brought them back. At one update time the REST copy keeps the held reviewers, in
/// every adoption order and whichever unit was asked last.
#[test]
fn a_full_rows_reviewers_survive_a_restart() {
    let full = Reports { checks: true, line_counts: true, reviewers: ReviewerReport::WithVotes };
    let rest = Reports { reviewers: ReviewerReport::Requested, ..Reports::NOTHING };
    let orders: [(&str, [(&str, Reports); 2]); 2] = [
        ("search adopted first", [("search", full), ("rest", rest)]),
        ("rest adopted first", [("rest", rest), ("search", full)]),
    ];
    for (order, units) in orders {
        for (last, first) in [("rest", "search"), ("search", "rest")] {
            let dir = ScratchDir::new(&format!("lists-reviewers-restart-{}-{last}", units[0].0));
            let cold = ColdTier::new(&dir.app_paths());
            let (store, clock) = store();
            // Every ask lies in the past: a held ask after now would give way to any copy.
            clock.advance(Duration::from_secs(60));
            let open = key(StateFilter::Open);
            planned_reporting(&store, &open, &units);
            store.merge_answer(&unit_key(first), at(10), full_of(first));
            store.merge_answer(&unit_key(last), at(20), full_of(last));
            assert_eq!(store.row(&pr(1)).unwrap().reviewers.len(), 2, "{order}, {last} last");
            assert!(store.view(&open).is_some(), "shown, so its entry is saved");
            store.save(&cold);
            cold.flush();

            let restarted = next_run(&cold, &clock);
            let before = restarted.row(&pr(1)).unwrap();
            restarted.merge_answer(&unit_key("rest"), at(30), full_of("rest"));
            let after = restarted.row(&pr(1)).unwrap();
            assert_eq!(after.reviewers, reviewed_by_ann_and_cy().reviewers, "{order}, {last} last");
            assert!(std::sync::Arc::ptr_eq(&before, &after), "{order}, {last} last: unchanged");
        }
    }
}

/// The answer of `unit` for pull request 1: the full search names ann and cy, the REST listing
/// names nobody (no request is pending).
fn full_of(unit: &str) -> UnitRows {
    if unit == "search" {
        full(vec![reviewed_by_ann_and_cy()])
    } else {
        full(vec![updated(row(1), 1)])
    }
}

/// Regression (final review of prl-row-reports, entry 7): at a restart the reviewers depended on
/// which unit was adopted first and what other units held. The saved copies merge as their
/// answers did: whether the REST unit's file holds an older copy than the full unit's (minute 0)
/// or a newer one (minute 2), both adoption orders give the row the live run showed.
#[test]
fn a_restart_gives_the_reviewers_the_live_answers_gave() {
    let full_reports =
        Reports { checks: true, line_counts: true, reviewers: ReviewerReport::WithVotes };
    let rest = Reports { reviewers: ReviewerReport::Requested, ..Reports::NOTHING };
    let dee = |minutes| {
        let requested = vec![reviewer("dee", ReviewVote::None)];
        PullRequestSummary { reviewers: requested, ..updated(row(1), minutes) }
    };
    let orders: [(&str, [(&str, Reports); 2]); 2] = [
        ("search adopted first", [("search", full_reports), ("rest", rest)]),
        ("rest adopted first", [("rest", rest), ("search", full_reports)]),
    ];
    // (the REST copy's age, the answers in the order they landed, the reviewers they leave)
    let cases = [
        (
            "older",
            [("rest", dee(0)), ("search", reviewed_by_ann_and_cy())],
            ["ann", "cy"].as_slice(),
        ),
        ("newer", [("search", reviewed_by_ann_and_cy()), ("rest", dee(2))], ["dee"].as_slice()),
    ];
    for (order, units) in orders {
        for (age, answers, expected) in &cases {
            let dir = ScratchDir::new(&format!("lists-restart-order-{}-{age}", units[0].0));
            let cold = ColdTier::new(&dir.app_paths());
            let (store, clock) = store();
            // Every ask lies in the past: a held ask after now would give way to any copy.
            clock.advance(Duration::from_secs(60));
            let open = key(StateFilter::Open);
            planned_reporting(&store, &open, &units);
            assert!(store.view(&open).is_some(), "shown, so its entry is saved");
            for ((unit, answer), asked) in answers.iter().zip([10, 20]) {
                store.merge_answer(&unit_key(unit), at(asked), full(vec![answer.clone()]));
                store.save(&cold);
                cold.flush();
            }
            let live = store.row(&pr(1)).expect("the live row");
            let named: Vec<&str> =
                live.reviewers.iter().map(|it| it.identity.id.as_str()).collect();
            assert_eq!(named, *expected, "{order}, REST copy {age}: the live run");

            let restarted = next_run(&cold, &clock);
            let after = restarted.row(&pr(1)).expect("the saved row");
            assert_eq!(
                after.reviewers, live.reviewers,
                "{order}, REST copy {age}: after the restart"
            );
        }
    }
}

/// Regression (final review of prl-row-reports, entry 6): an entry restored without its unit
/// files (skipped as the old layout) counted as planned, so a kept list that no card plans again
/// never got its units' records and stayed loading. It has no recipe until it is planned again,
/// and then its unit is there to load.
#[test]
fn an_entry_restored_without_its_unit_files_is_planned_again() {
    let dir = ScratchDir::new("lists-entry-without-units");
    let cold = ColdTier::new(&dir.app_paths());
    let (store, clock) = store();
    let open = key(StateFilter::Open);
    planned(&store, &open, &["org"]);
    store.merge_answer(&unit_key("org"), at(0), full(vec![row(1)]));
    assert!(store.view(&open).is_some(), "shown, so its entry is saved");
    store.save(&cold);
    cold.flush();
    let file = super::unit_file(&open.connection, &unit_key("org").unit);
    cold.write(super::UNIT_KIND, 1, file, || Some(b"{}".to_vec()));
    cold.flush();

    let restarted = next_run(&cold, &clock);
    assert!(!restarted.has_recipe(&open), "its unit has no record");
    assert!(restarted.facts().is_empty(), "nothing would load it");
    planned(&restarted, &open, &["org"]);
    assert!(restarted.has_recipe(&open));
    let lease = Lease { key: open.clone(), class: SHOWN, repositories: Vec::new() };
    restarted.set_leases("page", vec![lease]);
    let now = Now { wall: clock.wall(), mono: Duration::ZERO };
    let units = restarted.facts();
    let leased_at = units.iter().map(|facts| (facts.key.clone(), clock.wall())).collect();
    let decided = decide(&Inputs {
        units: &units,
        leased_at: &leased_at,
        in_flight: &HashSet::new(),
        requests: &HashMap::new(),
        hosts: &Hosts::default(),
        presence: Presence { visible: true, focused: true, last_input: Duration::ZERO },
        now,
        last_paced: None,
        schedule: &Schedule::unseen(),
        seed: 1,
    });
    let org = decided.iter().find(|decided| decided.key == unit_key("org")).expect("its unit");
    assert!(matches!(org.decision, Decision::Load { .. }), "its unit is due: {org:?}");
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
