//! The disk form: what an earlier run left, as the next run reads it back.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use cv_testkit::ScratchDir;
use cv_testkit::clock::ManualClock;
use review_core::listing::{AnswerKind, Keep, Listed, Reports, ReviewerReport, UnitRows};
use review_core::{
    Clock, PullRequestScope, PullRequestSummary, ReviewVote, Reviewer, RunStatus, StateFilter,
    Timestamp, UserIdentity,
};

use crate::cache::cold::ColdTier;
use crate::lists::DetailBy;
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

/// A page that plans a list before the restore lands, with a plan that is not final (GitHub before
/// it knows the login), keeps the saved recipe and its rows: the restore replaces the plan, as a
/// plan that is not final never replaces a recipe. A final plan that came first stays (above).
/// Regression (review of prl-units-tidy): the saved recipe replaced the waiting plan also when its
/// unit files were skipped (every one on the first start after a version change), so the entry
/// named units nothing held and the waiting plan's units were unreached for a frame. A saved
/// recipe without its units' records leaves the waiting plan in place.
#[test]
fn a_plan_that_is_not_final_gives_way_to_the_saved_recipe() {
    let dir = ScratchDir::new("lists-waiting-plan-before-restore");
    let cold = ColdTier::new(&dir.app_paths());
    let (store, clock) = store();
    let open = key(StateFilter::Open);
    planned(&store, &open, &["shared"]);
    store.merge_answer(&unit_key("shared"), at(0), full(vec![row(4)]));
    assert_eq!(shown(&store, &open), [4], "shown, so its entry is saved");
    store.save(&cold);
    cold.flush();
    // GitHub's shape: the early search, and the login it awaits.
    let waiting = || {
        let units = vec![unit("search"), unit("login")];
        Listed { units, keep: Keep::All, awaits: vec![unit("login").id] }
    };

    let second = ListStore::new(std::sync::Arc::new(clock.clone()));
    second.set_recipe(&open, waiting());
    second.adopt(restore(&cold, clock.wall()));
    assert_eq!(
        units_of(&second, &open),
        ["shared", "login"],
        "the awaited unit stays beside it, the early search leaves"
    );
    let held: Vec<String> = second.facts().iter().map(|facts| facts.key.unit.to_string()).collect();
    assert!(!held.iter().any(|id| id == "search"), "the early search is not due: {held:?}");
    assert_eq!(shown(&second, &open), [4], "the saved rows");
    assert!(!second.has_final_recipe(&open), "the final plan replaces it once it comes");

    let file = super::unit_file(&open.connection, &unit_key("shared").unit);
    cold.write(super::UNIT_KIND, 1, file, || Some(b"{}".to_vec()));
    cold.flush();
    let third = ListStore::new(std::sync::Arc::new(clock.clone()));
    third.set_recipe(&open, waiting());
    third.adopt(restore(&cold, clock.wall()));
    assert_eq!(
        units_of(&third, &open),
        ["search", "login"],
        "the saved recipe came without its unit"
    );
    assert!(third.has_recipe(&open), "the waiting plan's units are there to load");
}

/// Regression (review of prl-units-tidy, entry 4): the `login` unit a waiting plan awaits was
/// written into the entry's recipe, and a run that ended before the login answered left an entry
/// file naming a unit no file holds. A start that adopted it before any plan held a recipe with a
/// unit without a record, so the waiting plan replaced it: the saved rows went and the role's own
/// search was due. The awaited unit is never saved, so the restored recipe stays usable.
#[test]
fn an_awaited_unit_is_not_saved_so_a_restore_adopted_first_keeps_its_rows() {
    let dir = ScratchDir::new("lists-awaited-unit-not-saved");
    let cold = ColdTier::new(&dir.app_paths());
    let (store, clock) = store();
    let mine = ListKey { scope: PullRequestScope::CreatedByMe, ..key(StateFilter::Open) };
    let keep = Keep::AuthoredBy(row(1).author.login.expect("a login"));
    planned_keeping(&store, &mine, &["mine:involved"], keep);
    store.merge_answer(&unit_key("mine:involved"), at(0), full(vec![row(1)]));
    assert_eq!(shown(&store, &mine), [1], "shown, so its entry is saved");
    store.save(&cold);
    let waiting = || {
        let units = vec![unit("mine:created"), unit("login")];
        Listed { units, keep: Keep::All, awaits: vec![unit("login").id] }
    };
    store.set_recipe(&mine, waiting());
    assert_eq!(units_of(&store, &mine), ["mine:involved", "login"], "the login, never answered");
    store.save(&cold);
    cold.flush();

    let second = next_run(&cold, &clock);
    second.set_recipe(&mine, waiting());
    assert_eq!(units_of(&second, &mine), ["mine:involved", "login"], "the restored recipe stays");
    assert_eq!(shown(&second, &mine), [1], "with its saved row");
    let units: Vec<String> =
        second.facts().iter().map(|facts| facts.key.unit.to_string()).collect();
    assert!(!units.iter().any(|id| id == "mine:created"), "the early search is not due: {units:?}");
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
        (
            "full",
            Reports {
                checks: true,
                line_counts: true,
                reviewers: ReviewerReport::WithVotes,
                author_name: true,
            },
        ),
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
/// without the unit's rows. A file of this layout with the flag comes back. A file of version 2,
/// whose unit may carry a planned `Named` and the activity window's key, is skipped once too.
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
            "truncated": null, "page_size": null, "rows": [[row(1), null]],
        })
    };
    let file = super::unit_file(&open.connection, &unit_key("org").unit);
    let this = super::UNIT_VERSION;

    for (layout, version, reports, rows) in [
        ("this version with the flag", this, Some(Reports::NOTHING), vec![1]),
        ("the old version without the flag", 1, None, Vec::new()),
        ("the old version with the flag", 1, Some(Reports::NOTHING), Vec::new()),
        ("version 2, which could hold a planned `Named`", 2, Some(Reports::NOTHING), Vec::new()),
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

/// Regression (review of the second fix round of prl-row-reports, and of the built lane, entry 4):
/// an answer marked only the answering unit for saving, so a REST unit's file kept the copy of a
/// shared row it answered, while the full unit's file held the copy the full answer of the same
/// ask time brought after it, in the same wall millisecond: the recipe order decided which stood.
/// The full answer marks every unit that lists the row, so both files hold the full row's
/// reviewers in both orders of the recipe, before any answer of this run.
#[test]
fn a_stale_rest_copy_on_disk_keeps_the_full_rows_reviewers() {
    let votes = Reports {
        checks: true,
        line_counts: true,
        reviewers: ReviewerReport::WithVotes,
        author_name: true,
    };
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
        // The full answer of the same ask time arrives in the same wall millisecond.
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
    let full = Reports {
        checks: true,
        line_counts: true,
        reviewers: ReviewerReport::WithVotes,
        author_name: true,
    };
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
    let full_reports = Reports {
        checks: true,
        line_counts: true,
        reviewers: ReviewerReport::WithVotes,
        author_name: true,
    };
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
    let lease = Lease { key: open, class: SHOWN, repositories: Vec::new() };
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

/// GitHub's three kinds of unit for one row: the full search, the slim owner search and the REST
/// repository listing.
fn github_units() -> [(&'static str, Reports); 3] {
    let full = Reports {
        checks: true,
        line_counts: true,
        reviewers: ReviewerReport::WithVotes,
        author_name: true,
    };
    let slim = Reports { reviewers: ReviewerReport::Unreported, ..full };
    let rest = Reports { reviewers: ReviewerReport::Requested, ..Reports::NOTHING };
    [("search", full), ("owner", slim), ("rest", rest)]
}

/// Both orders of `units` in a recipe, and so in the files a restart adopts.
fn both_orders(units: &[(&'static str, Reports)]) -> [Vec<(&'static str, Reports)>; 2] {
    [units.to_vec(), units.iter().rev().copied().collect()]
}

/// Pull request 1 at `minutes`, naming `reviewers`.
fn naming(minutes: u64, reviewers: &[Reviewer]) -> PullRequestSummary {
    PullRequestSummary { reviewers: reviewers.to_vec(), ..updated(row(1), minutes) }
}

/// The update time of pull request 1 at `minutes`.
fn minute(minutes: u64) -> Option<Timestamp> {
    updated(row(1), minutes).updated_at
}

/// One copy of pull request 1: a unit's answer, or the page's detail.
#[derive(Clone)]
enum Step {
    Answer(&'static str, PullRequestSummary),
    Detail(PullRequestSummary),
}

/// The full search's answer at `minutes`, naming `reviewers`.
fn full_at(minutes: u64, reviewers: &[Reviewer]) -> Step {
    Step::Answer("search", naming(minutes, reviewers))
}

/// The slim owner search's answer at `minutes`: no reviewers.
fn slim_at(minutes: u64) -> Step {
    Step::Answer("owner", naming(minutes, &[]))
}

/// The REST listing's answer at `minutes`, naming the pending `requests`.
fn rest_at(minutes: u64, requests: &[Reviewer]) -> Step {
    Step::Answer("rest", naming(minutes, requests))
}

/// The page's detail at `minutes`, without reviewers.
fn detail_at(minutes: u64) -> Step {
    Step::Detail(naming(minutes, &[]))
}

/// Takes `step` in, asked at `asked` seconds, after the clock reached that time.
fn play(store: &ListStore, clock: &ManualClock, step: &Step, asked: u64) {
    clock.advance(at(asked).since(clock.wall()));
    match step {
        Step::Answer(unit, row) => {
            store.merge_answer(&unit_key(unit), at(asked), full(vec![row.clone()]));
        }
        Step::Detail(row) => store.learn_row(&pr(1), row.clone(), DetailBy::Page, at(asked)),
    }
}

/// The row of pull request 1 and the time its reviewers were named for.
fn named_row(store: &ListStore) -> (PullRequestSummary, Option<Timestamp>) {
    let row = store.row(&pr(1)).expect("the row");
    (PullRequestSummary::clone(&row), store.named_for(&pr(1)))
}

/// The ask times of a sequence's steps: 10, 20, 30, ... seconds.
fn asks() -> impl Iterator<Item = u64> {
    (1..).map(|step| step * 10)
}

/// The reviewer sequences of the brief, named: GitHub's full (ann approved, cy commented), slim,
/// REST and detail copies at minutes 1 and 2.
fn reviewer_sequences() -> Vec<(&'static str, Vec<Step>)> {
    let ann = || reviewer("ann", ReviewVote::Approved);
    let asked = |login: &str| reviewer(login, ReviewVote::None);
    let first = || full_at(1, &[ann(), asked("cy")]);
    let both = || full_at(2, &[ann(), asked("bob")]);
    let bob = || rest_at(2, &[asked("bob")]);
    vec![
        ("detail", vec![first(), detail_at(2), bob(), both(), bob()]),
        ("slim", vec![first(), slim_at(2), bob(), both(), bob()]),
        ("rest-first", vec![first(), bob(), detail_at(2), slim_at(2), both(), bob()]),
        (
            "slim-brought",
            vec![
                slim_at(1),
                rest_at(1, &[asked("dee")]),
                slim_at(1),
                full_at(1, &[ann()]),
                rest_at(1, &[asked("dee")]),
            ],
        ),
        (
            "empty",
            vec![
                full_at(1, &[]),
                rest_at(1, &[asked("bot")]),
                full_at(1, &[]),
                rest_at(2, &[asked("bot")]),
                full_at(2, &[]),
            ],
        ),
        ("rest-only", vec![rest_at(1, &[ann()]), detail_at(2), bob(), rest_at(2, &[])]),
        (
            "kept",
            vec![first(), rest_at(1, &[]), slim_at(1), detail_at(1), first(), rest_at(1, &[])],
        ),
        (
            "named-moved",
            vec![first(), detail_at(2), full_at(2, &[ann(), asked("cy")]), rest_at(2, &[])],
        ),
    ]
}

/// A restart between any two answers of the reviewer sequences, in both adoption orders, gives
/// after the adoption and after every later answer the row and the time its reviewers were named
/// for that the live run gives; a file is written after every step. With the time derived from the
/// saved row's update time, the detail sequence keeps ann and cy past REST at minute 2.
#[test]
fn a_restart_between_any_two_answers_gives_the_live_row() {
    let open = key(StateFilter::Open);
    for (name, steps) in reviewer_sequences() {
        let (live, clock) = store();
        planned_reporting(&live, &open, &github_units());
        let mut expected = Vec::new();
        for (step, asked) in steps.iter().zip(asks()) {
            play(&live, &clock, step, asked);
            expected.push(named_row(&live));
        }
        for (order, units) in both_orders(&github_units()).iter().enumerate() {
            for cut in 1..steps.len() {
                let dir = ScratchDir::new(&format!("lists-named-{name}-{order}-{cut}"));
                let cold = ColdTier::new(&dir.app_paths());
                let (store, clock) = store();
                planned_reporting(&store, &open, units);
                assert!(store.view(&open).is_some(), "shown, so its entry is saved");
                for (step, asked) in steps[..cut].iter().zip(asks()) {
                    play(&store, &clock, step, asked);
                    store.save(&cold);
                    cold.flush();
                }
                let restarted = next_run(&cold, &clock);
                planned_reporting(&restarted, &open, units);
                let case = format!("{name}, order {order}, restarted after step {cut}");
                assert_eq!(named_row(&restarted), expected[cut - 1], "{case}: adopted");
                for (index, (step, asked)) in steps.iter().zip(asks()).enumerate().skip(cut) {
                    play(&restarted, &clock, step, asked);
                    assert_eq!(
                        named_row(&restarted),
                        expected[index],
                        "{case}: step {}",
                        index + 1
                    );
                }
            }
        }
    }
}

/// Each saved row carries the time its reviewers were named for, in a unit of every report kind:
/// the row's own time, an older one (a detail moved the row's), one a slim unit's file holds for a
/// full source, and none.
#[test]
fn a_saved_row_keeps_the_time_its_reviewers_were_named_for() {
    let dir = ScratchDir::new("lists-named-round-trip");
    let cold = ColdTier::new(&dir.app_paths());
    let (store, clock) = store();
    let open = key(StateFilter::Open);
    let [search, owner, rest] = github_units();
    let units = [
        search,
        owner,
        rest,
        ("asked", Reports { reviewers: ReviewerReport::Asked, ..Reports::NOTHING }),
        ("votes", Reports { reviewers: ReviewerReport::WithVotes, ..Reports::NOTHING }),
        ("nothing", Reports::NOTHING),
    ];
    planned_reporting(&store, &open, &units);
    assert!(store.view(&open).is_some(), "shown, so its entry is saved");
    let numbered = |number: u64, minutes: Option<u64>| PullRequestSummary {
        reviewers: vec![reviewer("ann", ReviewVote::Approved)],
        ..minutes.map_or(row(number), |minutes| updated(row(number), minutes))
    };
    let slim = |row: PullRequestSummary| PullRequestSummary { reviewers: Vec::new(), ..row };
    let answers = [
        ("search", vec![numbered(1, Some(1)), numbered(2, None), numbered(6, Some(1))]),
        ("owner", vec![slim(numbered(5, Some(1))), slim(numbered(6, Some(1)))]),
        ("rest", vec![numbered(4, Some(1))]),
        ("asked", vec![numbered(3, Some(1))]),
        ("votes", vec![numbered(7, None)]),
        ("nothing", vec![numbered(8, Some(1))]),
    ];
    for (asked, (unit, rows)) in (10..).zip(answers) {
        store.merge_answer(&unit_key(unit), at(asked), full(rows));
    }
    clock.advance(Duration::from_secs(30));
    store.learn_row(&pr(1), naming(2, &[]), DetailBy::Page, at(30));
    let named = |store: &ListStore| (1..=8).map(|n| store.named_for(&pr(n))).collect::<Vec<_>>();
    let expected = [minute(1), None, minute(1), None, None, minute(1), None, None];
    assert_eq!(named(&store), expected, "live");
    store.save(&cold);
    cold.flush();

    let restarted = next_run(&cold, &clock);
    assert_eq!(named(&restarted), expected, "after the restart");
    assert_eq!(restarted.row(&pr(1)).unwrap().updated_at, minute(2), "the detail's time");
}

/// A unit file of this version whose rows are not `[row, named_for]` pairs is malformed: it is
/// skipped, its list has no recipe until the page plans it again, and a file of pairs comes back.
#[test]
fn a_unit_file_whose_rows_carry_no_pair_is_skipped() {
    let dir = ScratchDir::new("lists-named-no-pair");
    let cold = ColdTier::new(&dir.app_paths());
    let (store, clock) = store();
    let open = key(StateFilter::Open);
    planned(&store, &open, &["org"]);
    store.merge_answer(&unit_key("org"), at(0), full(vec![row(1)]));
    assert!(store.view(&open).is_some(), "shown, so its entry is saved");
    store.save(&cold);
    cold.flush();
    let file = super::unit_file(&open.connection, &unit_key("org").unit);
    let saved = |rows: serde_json::Value| {
        serde_json::json!({
            "connection": { "id": open.connection.id, "digest": open.connection.digest },
            "unit": { "id": "org", "label": "org", "rank": "Rest", "api": "rest",
                "kind": "Repository", "repository": null, "batch": 1, "reports": Reports::NOTHING },
            "asked_at": at(0).unix_millis(), "answered_at": at(0).unix_millis(), "full_at": null,
            "truncated": null, "page_size": null, "rows": rows,
        })
    };

    for (layout, rows, rows_shown) in [
        ("a plain row", serde_json::json!([row(1)]), Vec::new()),
        ("a row alone in its pair", serde_json::json!([[row(1)]]), Vec::new()),
        ("a text for the time", serde_json::json!([[row(1), "soon"]]), Vec::new()),
        ("a third element", serde_json::json!([[row(1), null, null]]), Vec::new()),
        ("a pair", serde_json::json!([[row(1), null]]), vec![1]),
    ] {
        let payload = serde_json::to_vec(&saved(rows)).ok();
        cold.write(super::UNIT_KIND, super::UNIT_VERSION, file.clone(), move || payload);
        cold.flush();
        let restarted = next_run(&cold, &clock);
        assert_eq!(restarted.has_recipe(&open), !rows_shown.is_empty(), "{layout}");
        assert_eq!(shown(&restarted, &open), rows_shown, "{layout}");
    }
}

/// A run that played `steps` with `units` and saved after each step.
struct SavedRun {
    _dir: ScratchDir,
    cold: ColdTier,
    store: ListStore,
    clock: ManualClock,
}

/// Plays `steps` on a new store with `units` in its recipe, saving after each step.
fn saved_after(name: &str, units: &[(&str, Reports)], steps: &[Step]) -> SavedRun {
    let dir = ScratchDir::new(name);
    let cold = ColdTier::new(&dir.app_paths());
    let (store, clock) = store();
    let open = key(StateFilter::Open);
    planned_reporting(&store, &open, units);
    assert!(store.view(&open).is_some(), "shown, so its entry is saved");
    for (step, asked) in steps.iter().zip(asks()) {
        play(&store, &clock, step, asked);
        store.save(&cold);
        cold.flush();
    }
    SavedRun { _dir: dir, cold, store, clock }
}

/// A saved copy is the table's merged copy of its time and stands whole at adoption: an older
/// file's request does not come back under a newer slim file's empty list a full source had named,
/// and checks a commit proof had cleared do not come back from an older file, in both adoption
/// orders.
#[test]
fn a_saved_copy_stands_whole() {
    let dee = reviewer("dee", ReviewVote::None);
    let checked = |head: Option<&str>, checks, minutes| PullRequestSummary {
        head_sha: head.map(str::to_owned),
        checks,
        ..naming(minutes, &[])
    };
    for (order, units) in both_orders(&github_units()).iter().enumerate() {
        let steps = [rest_at(1, std::slice::from_ref(&dee)), full_at(2, &[]), slim_at(2)];
        let run = saved_after(&format!("lists-whole-{order}"), units, &steps);
        // The full search no longer lists the row: its file goes without it.
        run.clock.advance(Duration::from_secs(10));
        run.store.merge_answer(&unit_key("search"), at(40), full(Vec::new()));
        run.store.save(&run.cold);
        run.cold.flush();
        assert_eq!(run.store.named_for(&pr(1)), minute(2), "order {order}: live");
        let (row, named_for) = named_row(&next_run(&run.cold, &run.clock));
        assert_eq!((row.reviewers, named_for), (Vec::new(), minute(2)), "order {order}");

        let steps = [
            Step::Answer("search", checked(None, Some(RunStatus::Succeeded), 1)),
            Step::Answer("rest", checked(Some("a"), None, 1)),
            Step::Answer("rest", checked(Some("b"), None, 2)),
        ];
        let run = saved_after(&format!("lists-whole-checks-{order}"), units, &steps);
        assert_eq!(run.store.row(&pr(1)).unwrap().checks, None, "order {order}: another commit");
        let restarted = next_run(&run.cold, &run.clock);
        let checks = restarted.row(&pr(1)).unwrap().checks;
        assert_eq!(checks, None, "order {order}: not brought back from the older file");
    }
}

/// A full answer that names the same reviewers for a moved update time (after a detail or a slim
/// answer moved the row's) tells the lists no change, and its unit is saved with the new time:
/// after a restart a REST answer at that time keeps the reviewers, as the live run does.
#[test]
fn a_full_answer_that_only_moves_the_named_time_is_saved() {
    let open = key(StateFilter::Open);
    let ann_and_cy = [reviewer("ann", ReviewVote::Approved), reviewer("cy", ReviewVote::None)];
    for (name, between) in [("detail", detail_at(2)), ("slim", slim_at(2))] {
        let steps = [full_at(1, &ann_and_cy), between];
        let SavedRun { _dir, cold, store, clock } =
            saved_after(&format!("lists-named-moved-{name}"), &github_units(), &steps);
        let before = store.row(&pr(1)).unwrap();
        play(&store, &clock, &full_at(2, &ann_and_cy), 30);
        let after = store.row(&pr(1)).unwrap();
        assert!(std::sync::Arc::ptr_eq(&before, &after), "{name}: the lists see no change");
        assert_eq!(store.named_for(&pr(1)), minute(2), "{name}");
        store.save(&cold);
        cold.flush();

        let restarted = next_run(&cold, &clock);
        planned_reporting(&restarted, &open, &github_units());
        play(&restarted, &clock, &rest_at(2, &[]), 40);
        let reviewers = restarted.row(&pr(1)).unwrap().reviewers.clone();
        assert_eq!(reviewers, ann_and_cy, "{name}: the REST answer at minute 2 keeps them");
    }
}

/// Regression (review of the built lane, entry 3): a full answer that only moved the time the
/// reviewers were named for was saved in the full unit's file alone. Once the full unit stopped
/// listing the row, the slim unit's older file was the only copy: after a restart the REST answer
/// at the row's update time dropped the reviewers the live run kept. Every unit that lists the row
/// is saved with the moved time.
#[test]
fn a_row_that_left_its_full_unit_keeps_the_live_reviewers_across_a_restart() {
    let open = key(StateFilter::Open);
    let ann_and_cy = [reviewer("ann", ReviewVote::Approved), reviewer("cy", ReviewVote::None)];
    for (order, units) in both_orders(&github_units()).iter().enumerate() {
        let steps = [full_at(1, &ann_and_cy), slim_at(2), full_at(2, &ann_and_cy)];
        let run = saved_after(&format!("lists-left-full-{order}"), units, &steps);
        // The full search answers without the row (pushed past its row limit).
        run.clock.advance(at(40).since(run.clock.wall()));
        run.store.merge_answer(&unit_key("search"), at(40), full(Vec::new()));
        run.store.save(&run.cold);
        run.cold.flush();
        let live = named_row(&run.store);
        assert_eq!(live.1, minute(2), "order {order}: live");

        let restarted = next_run(&run.cold, &run.clock);
        planned_reporting(&restarted, &open, units);
        assert_eq!(named_row(&restarted), live, "order {order}: adopted");
        play(&run.store, &run.clock, &rest_at(2, &[]), 50);
        play(&restarted, &run.clock, &rest_at(2, &[]), 50);
        assert_eq!(named_row(&restarted), named_row(&run.store), "order {order}: REST at minute 2");
        let reviewers = restarted.row(&pr(1)).unwrap().reviewers.clone();
        assert_eq!(reviewers, ann_and_cy, "order {order}: the REST answer keeps them");
    }
}

/// The copies of pull request 1 the unit files of `cold` hold, each with its unit.
fn saved_copies(
    cold: &ColdTier,
    clock: &ManualClock,
) -> Vec<(String, PullRequestSummary, Option<Timestamp>)> {
    let restored = restore(cold, clock.wall());
    let saved = restored.units.iter().flat_map(|(form, _)| {
        let rows = form.rows.iter().filter(|saved| saved.row().number == 1);
        rows.map(|saved| (form.unit.id.to_string(), saved.row().clone(), saved.named_for()))
    });
    saved.collect()
}

/// Regression (review of the built lane, entries 1, 3 and 4): an answer that changed a shared row
/// marked only the answering unit for saving, so the files of one save could disagree on the row
/// and the order of adoption decided between them. Over the reviewer sequences, after each step
/// and a save, every unit file that lists the row holds the table's copy and its time.
#[test]
fn every_unit_file_that_lists_a_row_holds_the_tables_copy() {
    let open = key(StateFilter::Open);
    for (name, steps) in reviewer_sequences() {
        let dir = ScratchDir::new(&format!("lists-files-agree-{name}"));
        let cold = ColdTier::new(&dir.app_paths());
        let (store, clock) = store();
        planned_reporting(&store, &open, &github_units());
        assert!(store.view(&open).is_some(), "shown, so its entry is saved");
        for (index, (step, asked)) in steps.iter().zip(asks()).enumerate() {
            play(&store, &clock, step, asked);
            store.save(&cold);
            cold.flush();
            let (row, named_for) = named_row(&store);
            for (unit, saved, saved_named_for) in saved_copies(&cold, &clock) {
                let case = format!("{name}, step {}, the file of {unit}", index + 1);
                assert_eq!((&saved, saved_named_for), (&row, named_for), "{case}");
            }
        }
    }
}

/// Regression (review of the lane's fifth round, should-fix 1; closing review, entry 5): adoption
/// marked every restored unit saved, also one whose file held another copy than the table took (a
/// save that broke off between two files). The stale file was never written again while the row
/// stayed unchanged. The first save after the restart writes it with the table's copy, in each way
/// adoption meets it: adopted first and replaced by a later file's copy, adopted after the table's
/// copy and refused by the guard, and differing from the table only in the time its reviewers were
/// named for.
#[test]
fn a_file_of_an_older_age_is_written_again_after_a_restart() {
    let open = key(StateFilter::Open);
    let [search, owner, rest] = github_units();
    let ann_and_cy = [reviewer("ann", ReviewVote::Approved), reviewer("cy", ReviewVote::None)];
    let cy = [reviewer("cy", ReviewVote::None)];
    // The units, the steps up to the stale file's copy, the stale file's unit, the steps after.
    let cases = [
        ("replaced", [search, rest], vec![rest_at(1, &cy)], "rest", vec![full_at(2, &ann_and_cy)]),
        (
            "refused",
            [search, rest],
            vec![full_at(1, &ann_and_cy), rest_at(1, &cy)],
            "rest",
            vec![detail_at(2)],
        ),
        (
            "named time",
            [search, owner],
            vec![full_at(1, &ann_and_cy), slim_at(2)],
            "owner",
            vec![full_at(2, &ann_and_cy)],
        ),
    ];
    for (case, units, before, stale, after) in cases {
        let file = super::unit_file(&open.connection, &unit_key(stale).unit);
        let run = saved_after(&format!("lists-two-ages-{case}"), &units, &before);
        let older = run.cold.read(super::UNIT_KIND, super::UNIT_VERSION, &file);
        assert!(older.is_some(), "{case}: the file of {stale} before the last steps");
        for (step, asked) in after.iter().zip(asks().skip(before.len())) {
            play(&run.store, &run.clock, step, asked);
            run.store.save(&run.cold);
            run.cold.flush();
        }
        // The save broke off before the stale file: it holds the copy before the last steps.
        run.cold.write(super::UNIT_KIND, super::UNIT_VERSION, file, move || older);
        run.cold.flush();

        let restarted = next_run(&run.cold, &run.clock);
        let table = named_row(&restarted);
        assert_eq!(table, named_row(&run.store), "{case}: the live copy stands");
        restarted.save(&run.cold);
        run.cold.flush();
        let copies = saved_copies(&run.cold, &run.clock);
        assert_eq!(copies.len(), 2, "{case}: {copies:?}");
        for (unit, saved, named_for) in copies {
            assert_eq!((saved, named_for), table.clone(), "{case}: the file of {unit}");
        }
    }
}

/// Regression (review of the built lane, entry 1): after the wall clock was set back between two
/// units' answers, the file of the unit asked before the step kept its older copy with the larger
/// ask time, and a restart showed the copy the live run had overruled. Both files hold the copy
/// the live run shows, at a restart before and after the clock caught up.
#[test]
fn a_restart_after_a_clock_set_back_shows_the_row_the_live_run_showed() {
    let dir = ScratchDir::new("lists-clock-set-back");
    let cold = ColdTier::new(&dir.app_paths());
    let (store, clock) = store();
    let votes = Reports { reviewers: ReviewerReport::WithVotes, ..Reports::NOTHING };
    let open = key(StateFilter::Open);
    planned_reporting(&store, &open, &[("org", votes), ("repo", votes)]);
    assert!(store.view(&open).is_some(), "shown, so its entry is saved");
    // Rows without an update time, as Azure DevOps lists them.
    let named = |login: &str| PullRequestSummary {
        reviewers: vec![reviewer(login, ReviewVote::None)],
        ..row(1)
    };
    clock.advance(Duration::from_secs(1_001));
    store.merge_answer(&unit_key("org"), at(1_000), full(vec![named("ann")]));
    store.save(&cold);
    cold.flush();
    clock.jump_wall(-500_000);
    store.merge_answer(&unit_key("repo"), at(500), full(vec![named("bob")]));
    let live = store.row(&pr(1)).expect("the live row").reviewers.clone();
    assert_eq!(live, named("bob").reviewers, "the later answer of the set-back clock");
    store.save(&cold);
    cold.flush();

    for (when, ahead) in [("before the clock caught up", 9), ("after it caught up", 599)] {
        clock.advance(Duration::from_secs(ahead));
        let restarted = next_run(&cold, &clock);
        let reviewers = restarted.row(&pr(1)).expect("the saved row").reviewers.clone();
        assert_eq!(reviewers, live, "{when}");
    }
}

/// An idle list writes no file: once the full, REST and slim answers of one pull request at one
/// update time have come in (GitHub's search names the author by profile name, the REST listing by
/// login and with the commits), the same answers again change no saved copy, so no unit file is
/// written (each still holds the mark the test put in its place).
#[test]
fn an_idle_list_writes_no_file() {
    let dir = ScratchDir::new("lists-idle-writes");
    let cold = ColdTier::new(&dir.app_paths());
    let (store, clock) = store();
    let open = key(StateFilter::Open);
    planned_reporting(&store, &open, &github_units());
    assert!(store.view(&open).is_some(), "shown, so its entry is saved");
    let author = UserIdentity {
        id: "1".into(),
        display_name: "Ann Lee".into(),
        login: Some("ann".into()),
        avatar_url: None,
    };
    let searched = PullRequestSummary {
        author: author.clone(),
        checks: Some(RunStatus::Succeeded),
        ..reviewed_by_ann_and_cy()
    };
    let listed = PullRequestSummary {
        author: UserIdentity { display_name: "ann".into(), ..author },
        reviewers: vec![reviewer("cy", ReviewVote::None)],
        head_sha: Some("a".into()),
        target_sha: Some("b".into()),
        ..updated(row(1), 1)
    };
    let slim = PullRequestSummary { reviewers: Vec::new(), ..searched.clone() };
    let answers = [("search", searched), ("rest", listed), ("owner", slim)]
        .map(|(unit, row)| Step::Answer(unit, row));
    let files: Vec<String> = github_units()
        .iter()
        .map(|(unit, _)| super::unit_file(&open.connection, &unit_key(unit).unit))
        .collect();
    for (step, asked) in answers.iter().zip(asks()) {
        play(&store, &clock, step, asked);
        store.save(&cold);
        cold.flush();
    }
    for file in &files {
        cold.write(super::UNIT_KIND, super::UNIT_VERSION, file.clone(), || Some(b"{}".to_vec()));
    }
    cold.flush();

    for (step, asked) in answers.iter().cycle().take(9).zip(asks().skip(3)) {
        play(&store, &clock, step, asked);
        store.save(&cold);
        cold.flush();
    }
    for file in &files {
        let held = cold.read(super::UNIT_KIND, super::UNIT_VERSION, file);
        assert_eq!(held.as_deref(), Some(b"{}".as_slice()), "{file}: not written again");
    }
}

/// Regression (closing review of the row reports, entry 4): only the half of the save rule that
/// writes every unit listing a changed row was pinned. An answer that changes a row writes the
/// files of the units that list it and no other: a fourth unit that lists another pull request
/// keeps the mark the test put in its file.
#[test]
fn an_answer_writes_only_the_units_that_list_the_changed_row() {
    let dir = ScratchDir::new("lists-marked-units");
    let cold = ColdTier::new(&dir.app_paths());
    let (store, clock) = store();
    let open = key(StateFilter::Open);
    let mut units = github_units().to_vec();
    units.push(("other", Reports::NOTHING));
    planned_reporting(&store, &open, &units);
    assert!(store.view(&open).is_some(), "shown, so its entry is saved");
    let other = Step::Answer("other", updated(row(2), 1));
    let answers = [full_at(1, &[]), slim_at(1), rest_at(1, &[]), other];
    for (step, asked) in answers.iter().zip(asks()) {
        play(&store, &clock, step, asked);
        store.save(&cold);
        cold.flush();
    }
    let file = |unit: &str| super::unit_file(&open.connection, &unit_key(unit).unit);
    for (unit, _) in &units {
        cold.write(super::UNIT_KIND, super::UNIT_VERSION, file(unit), || Some(b"{}".to_vec()));
    }
    cold.flush();

    // Within five minutes of the writes, so no file is due for its answer time alone.
    let retitled = PullRequestSummary { title: "Retitled".into(), ..naming(1, &[]) };
    play(&store, &clock, &Step::Answer("search", retitled), 50);
    store.save(&cold);
    cold.flush();
    let held = cold.read(super::UNIT_KIND, super::UNIT_VERSION, &file("other"));
    assert_eq!(held.as_deref(), Some(b"{}".as_slice()), "the unit of another row: not written");
    let copies = saved_copies(&cold, &clock);
    let mut written: Vec<&str> = copies.iter().map(|(unit, ..)| unit.as_str()).collect();
    written.sort_unstable();
    assert_eq!(written, ["owner", "rest", "search"], "the units that list the row");
    for (unit, saved, _) in &copies {
        assert_eq!(saved.title, "Retitled", "the file of {unit}");
    }
}

/// Regression (closing review of the row reports, entry 5): no test saved a restarted store whose
/// files agree. After each reviewer sequence, the first save after a restart whose unit files all
/// hold the table's copy writes no unit file: each keeps the mark the test put in its place once
/// the restore had read it.
#[test]
fn a_restart_with_agreeing_files_writes_nothing() {
    let open = key(StateFilter::Open);
    for (name, steps) in reviewer_sequences() {
        let run = saved_after(&format!("lists-agreeing-{name}"), &github_units(), &steps);
        let restarted = next_run(&run.cold, &run.clock);
        let files: Vec<String> = github_units()
            .iter()
            .map(|(unit, _)| super::unit_file(&open.connection, &unit_key(unit).unit))
            .filter(|file| run.cold.read(super::UNIT_KIND, super::UNIT_VERSION, file).is_some())
            .collect();
        assert!(!files.is_empty(), "{name}: the files of the run");
        for file in &files {
            let mark = || Some(b"{}".to_vec());
            run.cold.write(super::UNIT_KIND, super::UNIT_VERSION, file.clone(), mark);
        }
        run.cold.flush();

        restarted.save(&run.cold);
        run.cold.flush();
        for file in &files {
            let held = run.cold.read(super::UNIT_KIND, super::UNIT_VERSION, file);
            assert_eq!(held.as_deref(), Some(b"{}".as_slice()), "{name}: {file} not written");
        }
    }
}
