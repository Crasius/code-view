//! Entries and views: what pages read, and what the store keeps in memory.

use std::sync::Arc;
use std::time::Duration;

use review_core::http::Api;
use review_core::listing::{
    AnswerKind, ErrorKind, Keep, ListUnit, Listed, ListedStatus, Rank, Reports, ReviewerReport,
    UnitId, UnitRows,
};
use review_core::{
    AccessProblem, Clock, Label, ProviderError, PullRequestScope, PullRequestState,
    PullRequestSummary, ReviewVote, Reviewer, StateFilter, UserIdentity,
};

use crate::cache::cold::ColdTier;
use crate::lists::DetailBy;
use crate::lists::fixture::{
    at, full, key, planned, planned_keeping, planned_reporting, pr, row, shown, stamp, store, unit,
    unit_key, updated,
};
use crate::lists::{
    ConnectionStamp, Lease, ListKey, ListState, ListStore, Merged, Observation, Origin, Overlay,
    Source, UnitKey, Via, Want, WrittenPart, columns, restore,
};

fn repository(name: &str) -> ListKey {
    ListKey {
        scope: PullRequestScope::Repository,
        repository: Some(name.into()),
        ..key(StateFilter::Open)
    }
}

fn lease(key: &ListKey) -> Lease {
    Lease { key: key.clone(), class: 1, repositories: Vec::new() }
}

fn state(store: &crate::lists::ListStore, key: &ListKey) -> ListState {
    store.view(key).expect("planned").state
}

/// The repository page and the favorites lane show one key: one view, one `Arc`, one version,
/// whichever of them was open when the answer landed. A change elsewhere moves neither.
#[test]
fn two_holders_of_one_key_read_the_same_view() {
    let (store, _clock) = store();
    let lane = store.clone();
    let page = store;
    let site = repository("acme/site");
    planned(&page, &site, &["repo:acme/site"]);
    planned(&page, &key(StateFilter::Open), &["search"]);
    let before = page.changes();
    lane.merge_answer(&unit_key("repo:acme/site"), at(0), full(vec![row(1)]));
    assert_ne!(page.changes(), before);

    let (shown_page, shown_lane) = (page.view(&site).unwrap(), lane.view(&site).unwrap());
    assert!(Arc::ptr_eq(&shown_page, &shown_lane));
    let version = page.version(&site);
    assert_eq!(lane.version(&site), version);

    page.merge_answer(&unit_key("search"), at(5), full(vec![row(9)]));
    assert_eq!(lane.version(&site), version, "another list's answer");
    assert!(Arc::ptr_eq(&lane.view(&site).unwrap(), &shown_page), "rebuilt, still the same");
}

/// An answer asked for before the one held is refused, and no view ever shows it: rows, age and
/// version stay.
#[test]
fn a_view_never_shows_an_answer_the_merge_refused() {
    let (store, clock) = store();
    let open = key(StateFilter::Open);
    planned(&store, &open, &["search"]);
    let titled = |title: &str| PullRequestSummary { title: title.into(), ..row(1) };
    store.merge_answer(&unit_key("search"), at(12), full(vec![titled("asked at 12")]));
    let held = store.view(&open).unwrap();

    clock.advance(Duration::from_secs(30));
    let refused = full(vec![titled("asked at 10"), row(2)]);
    assert_eq!(store.merge_answer(&unit_key("search"), at(10), refused), Merged::Refused);
    let view = store.view(&open).unwrap();
    assert!(Arc::ptr_eq(&view, &held), "nothing changed");
    assert_eq!(view.rows[0].title, "asked at 12");
    assert_eq!(view.age, Some(at(0)), "the held answer's time");
}

/// Regression (review of prl-switch, finding 9): with the wall clock set back, the ask a unit held
/// lay ahead of every new fetch, so the store refused each answer and failure and the policy asked
/// again at every tick. A held ask, failure or want dated ahead of the clock is no newer fetch:
/// the answer and the failure are taken, and they serve the want.
#[test]
fn an_answer_after_the_clock_was_set_back_is_taken() {
    let (store, clock) = store();
    let open = key(StateFilter::Open);
    planned(&store, &open, &["search", "group:a", "group:b"]);
    clock.advance(Duration::from_secs(3_600));
    for id in ["search", "group:a", "group:b"] {
        store.merge_answer(&unit_key(id), at(3_600), full(vec![row(1)]));
    }
    let network = || ProviderError::Network("reset".into());
    store.fail_unit(&unit_key("group:a"), at(3_600), network());
    store.want(std::slice::from_ref(&open), Want { by_user: false, class: 1 }, at(3_600));
    clock.jump_wall(-3_600_000);

    let answer = store.merge_answer(&unit_key("search"), at(0), full(vec![row(1)]));
    let failure = store.fail_unit(&unit_key("group:b"), at(0), network());
    let cleared = store.merge_answer(&unit_key("group:a"), at(0), full(vec![row(1)]));
    assert_eq!([answer, failure, cleared], [Merged::Taken; 3]);
    let facts = store.facts();
    let of = |id: &str| facts.iter().find(|facts| facts.key == unit_key(id)).expect("a unit");
    assert_eq!([of("search").asked_at, of("group:a").asked_at], [Some(at(0)); 2]);
    let ids = ["search", "group:a", "group:b"];
    assert!(ids.iter().all(|id| of(id).pending.is_none()), "the fetches served the want");
    assert!(of("group:a").error.is_none(), "the failure held from ahead of the clock gives way");
    assert_eq!(of("group:b").error.as_ref().map(|error| error.asked), Some(at(0)));
}

/// Regression (review of prl-policy-fix): with the wall clock set back, a unit took its answer but
/// a row without an update time (every Azure DevOps listing) kept its old copy until the clock
/// passed the held ask. A held observation dated after now gives way.
#[test]
fn a_row_without_an_update_time_takes_the_answer_after_the_clock_was_set_back() {
    let (store, clock) = store();
    let open = key(StateFilter::Open);
    planned(&store, &open, &["search"]);
    let titled = |title: &str| PullRequestSummary { title: title.into(), ..row(1) };
    clock.advance(Duration::from_secs(3_600));
    store.merge_answer(&unit_key("search"), at(3_600), full(vec![titled("before")]));
    clock.jump_wall(-3_600_000);

    let taken = store.merge_answer(&unit_key("search"), at(0), full(vec![titled("after")]));
    assert_eq!(taken, Merged::Taken);
    let view = store.view(&open).expect("planned");
    assert_eq!(view.rows[0].title, "after", "the row follows its unit's answer");
}

/// Finding 12 of the review of prl-switch: saving a connection's sign-in again drops the sign-in
/// failures of that connection alone, asks those units and the flying ones for a load that is not
/// the owner's, and leaves every other failure as it was.
#[test]
fn a_saved_sign_in_forgets_only_that_connections_refusals() {
    let (store, clock) = store();
    let other = ConnectionStamp::new("gl", "00aa");
    let other_key = ListKey { connection: other.clone(), ..key(StateFilter::Open) };
    let other_unit = UnitKey { connection: other, unit: UnitId::new("refused") };
    planned(&store, &key(StateFilter::Open), &["refused", "missing", "flying"]);
    planned(&store, &other_key, &["refused"]);
    let status = |status| ProviderError::Status { status, path: "/x".into(), body: String::new() };
    let failed = [
        store.fail_unit(&unit_key("refused"), at(0), status(401)),
        store.fail_unit(&unit_key("missing"), at(0), status(404)),
        store.fail_unit(&other_unit, at(0), status(403)),
    ];
    assert_eq!(failed, [Merged::Taken; 3]);
    clock.advance(Duration::from_secs(5));
    let before = store.changes();

    store.forget_refusals(&stamp(), &[unit_key("flying")], Want { by_user: false, class: 2 });

    assert_eq!(store.changes(), before + 1, "one change");
    let facts = store.facts();
    let of = |key: &UnitKey| facts.iter().find(|facts| facts.key == *key).expect("a unit");
    for id in ["refused", "flying"] {
        let asked = of(&unit_key(id));
        assert!(asked.error.is_none() && asked.failures == 0, "{id}");
        let pending = asked.pending.expect("asked for a load");
        assert_eq!((pending.want.by_user, pending.not_before), (false, at(5)), "{id}");
    }
    let missing = of(&unit_key("missing"));
    assert_eq!(missing.error.as_ref().map(|error| error.kind), Some(ErrorKind::NotFound));
    assert!(missing.pending.is_none(), "a missing listing still waits for the owner");
    let elsewhere = of(&other_unit);
    assert_eq!(elsewhere.error.as_ref().map(|error| error.kind), Some(ErrorKind::Access));
    assert!(elsewhere.pending.is_none(), "another connection's refusal stays");
}

/// The pull request page saw a merge: every open list of the connection drops the row at once and
/// nothing is asked of a host; the list of every state keeps it, merged.
#[test]
fn a_merge_seen_elsewhere_leaves_every_open_list() {
    let (store, clock) = store();
    let (overview, site, all) =
        (key(StateFilter::Open), repository("acme/app"), key(StateFilter::All));
    planned(&store, &overview, &["search"]);
    planned(&store, &site, &["repo:acme/app"]);
    planned(&store, &all, &["search"]);
    store.merge_answer(&unit_key("search"), at(0), full(vec![row(1), row(2)]));
    store.merge_answer(&unit_key("repo:acme/app"), at(0), full(vec![row(1)]));

    let merged = PullRequestSummary { state: PullRequestState::Merged, ..row(1) };
    clock.advance(Duration::from_secs(10));
    store.learn_row(&pr(1), merged, DetailBy::Page, at(10));
    assert_eq!(shown(&store, &overview), [2]);
    assert_eq!(shown(&store, &site), Vec::<u64>::new());
    assert_eq!(shown(&store, &all), [1, 2]);
    assert!(store.facts().iter().all(|facts| facts.pending.is_none()), "no load asked for");
}

/// Every row of a list is at least as fresh as its oldest unit's answer; a unit that has not
/// answered yet makes the list load.
#[test]
fn the_list_age_is_its_oldest_unit() {
    let (store, clock) = store();
    let open = key(StateFilter::Open);
    planned(&store, &open, &["mine", "owner:a", "owner:b"]);
    store.merge_answer(&unit_key("owner:a"), at(0), full(vec![row(1)]));
    clock.advance(Duration::from_secs(60));
    store.merge_answer(&unit_key("mine"), at(60), full(vec![row(2)]));

    let view = store.view(&open).unwrap();
    assert_eq!(view.age, Some(at(0)));
    assert_eq!(view.state, ListState::Loading { answered: 2, of: 3 });
    clock.advance(Duration::from_secs(60));
    store.merge_answer(&unit_key("owner:b"), at(120), full(Vec::new()));
    store.merge_answer(&unit_key("owner:a"), at(120), full(vec![row(1)]));
    let view = store.view(&open).unwrap();
    assert_eq!((view.age, view.state), (Some(at(60)), ListState::Checked));
}

/// The rows' listing time follows the units that answer: a unit whose last load failed holds it
/// back no longer, while the list's age keeps that unit's old answer. With every unit failed the
/// two are one again.
#[test]
fn a_failing_unit_holds_the_listing_time_back_no_longer_while_the_age_keeps_it() {
    let (store, clock) = store();
    let open = key(StateFilter::Open);
    planned(&store, &open, &["a", "b"]);
    let missing = || ProviderError::Status { status: 404, path: "/x".into(), body: String::new() };
    clock.advance(Duration::from_secs(10));
    store.merge_answer(&unit_key("a"), at(10), full(vec![row(1)]));
    store.merge_answer(&unit_key("b"), at(10), full(vec![row(2)]));
    clock.advance(Duration::from_secs(10));
    store.fail_unit(&unit_key("b"), at(20), missing());
    clock.advance(Duration::from_secs(10));
    store.merge_answer(&unit_key("a"), at(30), full(vec![row(1)]));

    let view = store.view(&open).unwrap();
    assert_eq!((view.listed_at, view.age), (Some(at(30)), Some(at(10))));
    clock.advance(Duration::from_secs(10));
    store.fail_unit(&unit_key("a"), at(40), missing());
    let view = store.view(&open).unwrap();
    assert_eq!(view.listed_at, view.age, "every unit failed");
}

/// A unit a host's rate limit holds counts as paused, not failed: its answer still holds the
/// listing time, so its pause asks no status batch that would queue behind it.
#[test]
fn a_rate_limited_unit_holds_the_listing_time_at_its_answer() {
    let (store, clock) = store();
    let open = key(StateFilter::Open);
    planned(&store, &open, &["a", "b"]);
    clock.advance(Duration::from_secs(10));
    store.merge_answer(&unit_key("a"), at(10), full(vec![row(1)]));
    store.merge_answer(&unit_key("b"), at(10), full(vec![row(2)]));
    clock.advance(Duration::from_secs(10));
    let limited = ProviderError::RateLimited { host: "github.com".into(), retry_after_secs: 300 };
    store.fail_unit(&unit_key("b"), at(20), limited);
    clock.advance(Duration::from_secs(10));
    store.merge_answer(&unit_key("a"), at(30), full(vec![row(1)]));

    let view = store.view(&open).unwrap();
    assert_eq!((view.listed_at, view.age), (Some(at(10)), Some(at(10))));
}

/// "Created by me" shares the units of "All" and keeps the rows its author wrote; switching the
/// role needs no answer of its own.
#[test]
fn a_role_list_keeps_only_its_rows_of_shared_units() {
    let (store, _clock) = store();
    let all = key(StateFilter::Open);
    let mine = ListKey { scope: PullRequestScope::CreatedByMe, ..all.clone() };
    let review = ListKey { scope: PullRequestScope::ReviewRequested, ..all.clone() };
    planned(&store, &all, &["mine:involved", "owner:acme"]);
    planned_keeping(&store, &mine, &["mine:involved", "owner:acme"], Keep::AuthoredBy("me".into()));
    planned_keeping(&store, &review, &["mine:involved"], Keep::ReviewRequestedOf("me".into()));
    let me = UserIdentity { login: Some("Me".into()), ..UserIdentity::default() };
    let asks_me = Reviewer {
        identity: me.clone(),
        vote: ReviewVote::None,
        is_required: false,
        is_group: false,
    };
    let written = PullRequestSummary { author: me, ..row(1) };
    let asked = PullRequestSummary { reviewers: vec![asks_me], ..row(2) };
    store.merge_answer(&unit_key("mine:involved"), at(0), full(vec![written, asked]));
    store.merge_answer(&unit_key("owner:acme"), at(0), full(vec![row(3)]));

    assert_eq!(shown(&store, &all), [1, 2, 3]);
    assert_eq!(shown(&store, &mine), [1]);
    assert_eq!(shown(&store, &review), [2]);
    assert_eq!(state(&store, &mine), ListState::Checked, "current without a load of its own");
}

/// The reach lookup names the owners; they join the overview's recipe, are kept as units of their
/// own and list their rows there. A list that does not name the reach lookup stays as it is.
#[test]
fn units_found_by_an_answer_join_the_recipe() {
    let (store, _clock) = store();
    let (overview, site) = (key(StateFilter::Open), repository("acme/app"));
    planned(&store, &overview, &["reach"]);
    planned(&store, &site, &["repo:acme/app"]);
    let found =
        UnitRows { found: vec![unit("owner:acme"), unit("owner:octo")], ..full(Vec::new()) };
    store.merge_answer(&unit_key("reach"), at(0), found);

    let units: Vec<String> =
        store.view(&overview).unwrap().units.iter().map(|note| note.id.to_string()).collect();
    assert_eq!(units, ["reach", "owner:acme", "owner:octo"]);
    assert_eq!(state(&store, &overview), ListState::Loading { answered: 1, of: 3 });
    assert_eq!(store.view(&site).unwrap().units.len(), 1);
    assert!(store.facts().iter().any(|facts| facts.key == unit_key("owner:octo")));

    store.merge_answer(&unit_key("owner:acme"), at(5), full(vec![row(4)]));
    assert_eq!(shown(&store, &overview), [4]);
}

/// Rows of units no lease reaches stay within the budget, the least recently shown going first;
/// a leased unit stays whatever it weighs.
#[test]
fn a_unit_without_a_lease_is_dropped_past_the_budget_and_a_leased_one_never() {
    let (store, clock) = store();
    let (a, c, d) = (repository("a"), repository("c"), repository("d"));
    planned(&store, &a, &["repo:a"]);
    planned(&store, &c, &["repo:c"]);
    planned(&store, &d, &["repo:d"]);
    store.set_leases("page", vec![lease(&a), lease(&c), lease(&d)]);
    let weighing =
        |number, chars: usize| PullRequestSummary { title: "x".repeat(chars), ..row(number) };
    store.merge_answer(&unit_key("repo:a"), at(0), full(vec![weighing(1, 3_000_000)]));
    store.merge_answer(&unit_key("repo:c"), at(0), full(vec![weighing(2, 1_500_000)]));
    store.merge_answer(&unit_key("repo:d"), at(0), full(vec![weighing(3, 1_500_000)]));
    clock.advance(Duration::from_secs(10));
    assert!(store.view(&d).is_some(), "d was shown last");

    store.set_leases("page", vec![lease(&a)]);
    let answered = |id: &str| {
        let facts = store.facts().into_iter().find(|facts| facts.key == unit_key(id));
        facts.expect("a unit of its list stays").answered_at
    };
    assert_eq!(answered("repo:a"), Some(at(0)), "leased, though over the budget alone");
    assert_eq!(answered("repo:d"), Some(at(0)), "within the budget once c went");
    assert_eq!(answered("repo:c"), None, "unleased and shown least recently: its rows went");
    assert_eq!(store.row(&pr(2)), None, "and the rows only it named");
    assert_eq!(shown(&store, &a), [1]);
    let view = store.view(&c).expect("its list stays");
    assert_eq!((view.rows.len(), view.state), (0, ListState::Loading { answered: 0, of: 1 }));

    let landed = store.merge_answer(&unit_key("repo:c"), at(5), full(vec![row(2)]));
    assert_eq!(landed, Merged::Taken, "an answer under way still lands");
    assert_eq!(shown(&store, &c), [2]);
}

/// Regression (review of prl-found-units): a found unit a full answer had just dropped still
/// counted against the budget of the unleased rows until the prune at the end of the same
/// eviction, so another list kept but not shown lost its rows for nothing. A unit no entry names
/// weighs nothing.
#[test]
fn a_found_unit_that_left_does_not_count_against_the_unleased_budget() {
    let (store, clock) = store();
    let (overview, kept) = (key(StateFilter::Open), repository("b"));
    planned(&store, &overview, &["reach"]);
    planned(&store, &kept, &["repo:b"]);
    store.set_leases("page", vec![lease(&overview)]);
    let weighing =
        |number, chars: usize| PullRequestSummary { title: "x".repeat(chars), ..row(number) };
    store.merge_answer(&unit_key("repo:b"), at(0), full(vec![weighing(2, 1_500_000)]));
    clock.advance(Duration::from_secs(10));
    store.merge_answer(&unit_key("reach"), at(10), finds(&["owner:big"]));
    store.merge_answer(&unit_key("owner:big"), at(10), full(vec![weighing(1, 1_000_000)]));

    store.merge_answer(&unit_key("reach"), at(20), finds(&[]));
    assert!(!holds(&store, "owner:big"));
    let facts = store.facts().into_iter().find(|facts| facts.key == unit_key("repo:b"));
    assert_eq!(facts.and_then(|facts| facts.answered_at), Some(at(0)), "within the budget alone");
    assert_eq!(shown(&store, &kept), [2]);
}

/// A delta weighs its unit by every row the unit names, the ones it kept included: the budget
/// still sees the full weight.
#[test]
fn a_delta_keeps_the_weight_of_the_rows_its_unit_kept() {
    let (store, clock) = store();
    let (c, d) = (repository("c"), repository("d"));
    planned(&store, &c, &["repo:c"]);
    planned(&store, &d, &["repo:d"]);
    store.set_leases("page", vec![lease(&c), lease(&d)]);
    let weighing =
        |number, chars: usize| PullRequestSummary { title: "x".repeat(chars), ..row(number) };
    store.merge_answer(&unit_key("repo:c"), at(0), full(vec![weighing(2, 1_500_000)]));
    let delta = UnitRows { kind: AnswerKind::Delta, ..full(vec![row(5)]) };
    store.merge_answer(&unit_key("repo:c"), at(1), delta);
    store.merge_answer(&unit_key("repo:d"), at(0), full(vec![weighing(3, 1_500_000)]));
    clock.advance(Duration::from_secs(10));
    assert!(store.view(&d).is_some(), "d was shown last");

    store.set_leases("page", Vec::new());
    let answered = |id: &str| {
        store.facts().into_iter().find(|facts| facts.key == unit_key(id)).unwrap().answered_at
    };
    assert_eq!(answered("repo:c"), None, "c weighs its kept row: together over the budget");
    assert_eq!(answered("repo:d"), Some(at(0)));
}

/// The list's state names what the owner can act on first.
#[test]
fn the_list_state_names_the_first_thing_to_act_on() {
    let (store, _clock) = store();
    let open = key(StateFilter::Open);
    planned(&store, &open, &["a", "b", "c"]);
    for id in ["a", "b", "c"] {
        store.merge_answer(&unit_key(id), at(0), full(vec![row(1)]));
    }
    assert_eq!(state(&store, &open), ListState::Checked);
    let limited = ProviderError::RateLimited { host: "github.com".into(), retry_after_secs: 30 };
    store.fail_unit(&unit_key("a"), at(1), limited);
    assert_eq!(state(&store, &open), ListState::Waiting { until: at(30) });
    store.fail_unit(&unit_key("b"), at(1), ProviderError::Network("reset".into()));
    assert_eq!(state(&store, &open), ListState::PartlyFailed { failed: 1, of: 3 });
    let status = |status| ProviderError::Status { status, path: "/x".into(), body: String::new() };
    store.fail_unit(&unit_key("c"), at(1), status(404));
    assert_eq!(state(&store, &open), ListState::NotFound);
    let blocked = AccessProblem {
        status: 403,
        credential: review_core::Credential::Token,
        title: "Blocked by single sign-on".into(),
        fix: String::new(),
        actions: Vec::new(),
    };
    store.merge_answer(
        &unit_key("b"),
        at(2),
        UnitRows { access: Some(blocked), ..full(Vec::new()) },
    );
    assert_eq!(state(&store, &open), ListState::NeedsSso);
    store.fail_unit(&unit_key("a"), at(3), status(401));
    assert_eq!(state(&store, &open), ListState::SignIn);

    let alone = repository("acme/app");
    planned(&store, &alone, &["repo:acme/app"]);
    store.fail_unit(&unit_key("repo:acme/app"), at(4), status(502));
    assert_eq!(state(&store, &alone), ListState::Failed);
}

/// The title bar's search finds each pull request once, by title in any case, author, repository,
/// label or number.
#[test]
fn search_finds_one_row_per_pull_request() {
    let (store, _clock) = store();
    planned(&store, &key(StateFilter::Open), &["search", "repo:acme/app"]);
    let fix = PullRequestSummary { title: "Fix the Parser".into(), ..row(1) };
    let mut labelled = PullRequestSummary { repository_key: "acme/web".into(), ..row(4) };
    labelled.author.display_name = "Grace Hopper".into();
    labelled.labels = vec![Label { name: "Urgent".into(), color: None, description: None }];
    store.merge_answer(&unit_key("search"), at(0), full(vec![fix.clone(), row(2), labelled]));
    store.merge_answer(&unit_key("repo:acme/app"), at(0), full(vec![fix, row(3)]));

    let numbers = |text: &str| {
        store.search(text, 10).into_iter().map(|(key, _)| key.number).collect::<Vec<_>>()
    };
    assert_eq!(numbers("parser"), [1]);
    assert_eq!(numbers("#3"), [3]);
    assert_eq!(numbers("!3"), [3]);
    assert_eq!(numbers("change"), [2, 3, 4]);
    assert_eq!(numbers("hopper"), [4], "by author");
    assert_eq!(numbers("acme/web"), [4], "by repository");
    assert_eq!(numbers("urgent"), [4], "by label");
    assert_eq!(store.search("change", 1).len(), 1);
}

/// Pull request `number` of `acme/app` titled `title`, created `number` seconds after the sample.
fn created(number: u64, title: &str) -> PullRequestSummary {
    let row = row(number);
    PullRequestSummary {
        title: title.into(),
        created_at: row.created_at + Duration::from_secs(number),
        ..row
    }
}

/// Regression (prl-feeds re-check, entry 9): the search cut to its limit by creation time before
/// the title bar ranked, so the pull request whose number was typed fell out behind newer rows
/// that matched the text. The number leads and is never cut.
#[test]
fn search_ranks_the_typed_number_first_before_it_cuts() {
    let (store, _clock) = store();
    planned(&store, &key(StateFilter::Open), &["search"]);
    let mut rows = vec![created(12, "Older work"), created(2000, "12 parts")];
    rows.extend((1000..1201).map(|number| created(number, &format!("Release {number}.12"))));
    store.merge_answer(&unit_key("search"), at(0), full(rows));

    let found: Vec<u64> = store.search("12", 200).iter().map(|(key, _)| key.number).collect();
    assert_eq!(found.len(), 200);
    assert_eq!(found[..2], [12, 2000], "the number, then a title that starts with the text");
    assert_eq!(found[2..5], [1200, 1199, 1198], "then the newest");
}

/// The rows the search keeps are the first `limit` of the whole order, in that order.
#[test]
fn search_keeps_the_newest_up_to_its_limit() {
    let (store, _clock) = store();
    planned(&store, &key(StateFilter::Open), &["search"]);
    let rows = (1..=500).rev().map(|number| created(number, "Change")).collect();
    store.merge_answer(&unit_key("search"), at(0), full(rows));
    let found: Vec<u64> = store.search("", 200).iter().map(|(key, _)| key.number).collect();
    let newest: Vec<u64> = (301..=500).rev().collect();
    assert_eq!(found, newest);
}

/// Regression (prl-feeds fix round 3, finding 2): a detail of a pull request no unit names was
/// inserted, and the next answer of any unit dropped it again, so the title bar's search found the
/// open pull request only between a detail and the next list answer. A detail changes only rows a
/// unit holds; the page keeps its own detail.
#[test]
fn a_detail_of_a_pull_request_no_unit_names_is_not_stored() {
    let (store, clock) = store();
    planned(&store, &key(StateFilter::Open), &["search"]);
    store.merge_answer(&unit_key("search"), at(0), full(vec![row(1)]));

    // Asked before now, so the ask time does not refuse it: the unknown row does.
    clock.advance(Duration::from_secs(60));
    let changes = store.changes();
    store.learn_row(&pr(2), row(2), DetailBy::Page, at(50));
    assert_eq!(store.changes(), changes, "nothing changed");
    let found = |store: &ListStore| {
        let numbers: Vec<u64> = store.search("#2", 10).iter().map(|(key, _)| key.number).collect();
        (store.row(&pr(2)).is_some(), numbers)
    };
    let before = found(&store);
    store.merge_answer(&unit_key("search"), at(60), full(vec![row(1)]));
    assert_eq!(found(&store), before, "the answer of an unrelated unit changes nothing");
    assert_eq!(before, (false, Vec::new()), "nothing stored");
}

/// Regression (prl-feeds re-check, entry 8): what the page read changed the row in memory but no
/// unit's saved form, so a restart brought a merged pull request back open. The units that list
/// it are written again; their ask and answer times stay.
#[test]
fn a_row_the_page_read_is_saved_with_the_units_that_list_it() {
    let dir = cv_testkit::ScratchDir::new("lists-learned-saved");
    let cold = ColdTier::new(&dir.app_paths());
    let (store, clock) = store();
    let open = key(StateFilter::Open);
    planned(&store, &open, &["search"]);
    store.merge_answer(&unit_key("search"), at(0), full(vec![updated(row(1), 1)]));
    assert_eq!(shown(&store, &open), [1], "shown, so its entry is saved");
    store.save(&cold);
    cold.flush();

    clock.advance(Duration::from_secs(10));
    let merged = PullRequestSummary { state: PullRequestState::Merged, ..updated(row(1), 2) };
    store.learn_row(&pr(1), merged, DetailBy::Page, at(10));
    store.save(&cold);
    cold.flush();

    let restarted = ListStore::new(Arc::new(clock.clone()));
    restarted.adopt(restore(&cold, clock.wall()));
    let state = restarted.row(&pr(1)).map(|row| row.state);
    assert_eq!(state, Some(PullRequestState::Merged), "the page's read was saved");
    let facts = restarted.facts().into_iter().find(|facts| facts.key == unit_key("search"));
    let times = facts.map(|facts| (facts.asked_at, facts.answered_at));
    assert_eq!(times, Some((Some(at(0)), Some(at(0)))), "the unit's times stay");
}

/// A connection that left (removed, or its token changed) takes its lists, units and rows along.
#[test]
fn a_connection_that_left_takes_its_lists_and_rows() {
    let (store, _clock) = store();
    let open = key(StateFilter::Open);
    planned(&store, &open, &["search"]);
    store.merge_answer(&unit_key("search"), at(0), full(vec![row(1)]));
    store.set_connections(&[stamp()]);
    assert_eq!(shown(&store, &open), [1]);

    store.set_connections(&[ConnectionStamp::new("gh", "new token")]);
    assert!(store.view(&open).is_none());
    assert_eq!(store.row(&pr(1)), None);
    assert_eq!(store.merge_answer(&unit_key("search"), at(1), full(vec![row(1)])), Merged::Unknown);

    planned(&store, &open, &["search"]);
    assert!(store.view(&open).is_none(), "a recipe computed for the old token is dropped");
    assert!(store.facts().is_empty(), "and adds no unit");
}

/// A recipe that renames a unit or moves its rank reaches every view that shows the unit.
#[test]
fn a_new_label_reaches_the_views() {
    let (store, _clock) = store();
    let open = key(StateFilter::Open);
    planned(&store, &open, &["repo:acme/app"]);
    store.merge_answer(&unit_key("repo:acme/app"), at(0), full(vec![row(1)]));
    let version = store.version(&open);

    let renamed = ListUnit { label: "acme/app".into(), rank: Rank::Named, ..unit("repo:acme/app") };
    store.set_recipe(&open, Listed { units: vec![renamed], keep: Keep::All, awaits: Vec::new() });
    let note = store.view(&open).unwrap().units[0].clone();
    assert_eq!((note.label.as_str(), note.rank), ("acme/app", Rank::Named));
    assert_ne!(store.version(&open), version);
}

/// A plan that waits for the `login` unit's answer, as GitHub's does before it knows the login.
fn waiting(id: &str) -> Listed {
    Listed { units: vec![unit(id), unit("login")], keep: Keep::All, awaits: vec![unit("login").id] }
}

/// The unit ids of the recipe the store holds for `key`.
fn recipe_of(store: &ListStore, key: &ListKey) -> Vec<String> {
    let view = store.view(key).expect("planned");
    view.units.iter().map(|note| note.id.to_string()).collect()
}

/// A plan that is not final (the provider waits for the login) plans a list without a recipe and
/// sets nothing over one: the store does not move. A final plan replaces it, and the list counts
/// as planned finally from then on.
#[test]
fn a_plan_that_is_not_final_sets_no_recipe_over_one() {
    let (store, _clock) = store();
    let open = key(StateFilter::Open);
    store.set_recipe(&open, waiting("search"));
    assert!(store.has_recipe(&open) && !store.has_final_recipe(&open), "planned, not finally");
    store.merge_answer(&unit_key("search"), at(0), full(vec![row(1)]));
    let (version, changes) = (store.version(&open), store.changes());

    store.set_recipe(&open, waiting("search:other"));
    assert_eq!(recipe_of(&store, &open), ["search", "login"], "the recipe stays");
    assert_eq!((store.version(&open), store.changes()), (version, changes), "nothing moved");

    planned(&store, &open, &["shared"]);
    assert_eq!(recipe_of(&store, &open), ["shared"], "the final plan");
    assert!(store.has_final_recipe(&open));
}

/// Regression (review of prl-units-tidy): a held recipe without the unit a waiting plan awaits (a
/// start in "Created by me" restores the shared recipe, which names no `login` unit) kept the plan
/// waiting for the whole run: nothing asked the login, and every frame planned the list again. The
/// awaited unit joins the held recipe, whose own units and keep stay; a second waiting plan moves
/// nothing, and the final plan drops it.
#[test]
fn a_held_recipe_takes_the_unit_a_waiting_plan_awaits() {
    let (store, _clock) = store();
    let open = key(StateFilter::Open);
    let keep = Keep::AuthoredBy(row(1).author.login.expect("a login"));
    let shared = Listed { units: vec![unit("shared")], keep, awaits: Vec::new() };
    store.set_recipe(&open, shared.clone());
    store.merge_answer(&unit_key("shared"), at(0), full(vec![row(1)]));

    store.set_recipe(&open, waiting("search"));
    assert_eq!(recipe_of(&store, &open), ["shared", "login"], "the login joins");
    assert!(store.facts().iter().any(|facts| facts.unit.id.as_str() == "login"), "to load");
    assert_eq!(shown(&store, &open), [1], "the held recipe's rows stay");
    let (version, changes) = (store.version(&open), store.changes());
    store.set_recipe(&open, waiting("search"));
    assert_eq!((store.version(&open), store.changes()), (version, changes), "nothing moved");

    store.set_recipe(&open, shared);
    assert_eq!(recipe_of(&store, &open), ["shared"], "the final plan");
    assert!(store.has_final_recipe(&open));
}

/// The final plan of `units` kept by `keep`.
fn final_plan(units: &[&str], keep: Keep) -> Listed {
    Listed { units: units.iter().map(|id| unit(id)).collect(), keep, awaits: Vec::new() }
}

/// Row `number` by `login`.
fn by(number: u64, login: &str) -> PullRequestSummary {
    PullRequestSummary {
        author: UserIdentity { login: Some(login.into()), ..UserIdentity::default() },
        ..row(number)
    }
}

/// The units and the entries with their recipes a save of `store` would write now.
fn written(store: &ListStore) -> (Vec<String>, Vec<Vec<String>>) {
    let (units, entries) = store.snapshot().written();
    let ids = |ids: Vec<UnitId>| ids.iter().map(ToString::to_string).collect::<Vec<_>>();
    (ids(units), entries.into_iter().map(|(_, recipe)| ids(recipe)).collect())
}

/// Regression (review of prl-units-tidy, entry 3): the unit a waiting plan awaits joined the held
/// recipe, so every start in "Created by me" wrote each list's entry with the `login` unit and
/// again without it once the login answered. The awaited unit waits beside the recipe in memory
/// only: the wait saves nothing, and a final plan equal to the held recipe ends it without a save.
#[test]
fn a_wait_beside_a_held_recipe_saves_nothing() {
    let (store, _clock) = store();
    let open = key(StateFilter::Open);
    let keep = Keep::AuthoredBy(by(1, "me").author.login.expect("a login"));
    store.set_recipe(&open, final_plan(&["shared"], keep.clone()));
    store.merge_answer(&unit_key("shared"), at(0), full(vec![by(1, "me")]));
    assert_eq!(shown(&store, &open), [1], "shown, so its entry is saved");
    assert_eq!(written(&store), (vec!["shared".to_owned()], vec![vec!["shared".to_owned()]]));

    store.set_recipe(&open, waiting("search"));
    assert_eq!(recipe_of(&store, &open), ["shared", "login"], "the login waits beside it");
    assert_eq!(shown(&store, &open), [1]);
    assert_eq!(written(&store), (Vec::new(), Vec::new()), "the wait alone saves nothing");

    store.merge_answer(&unit_key("login"), at(1), full(Vec::new()));
    store.set_recipe(&open, final_plan(&["shared"], keep));
    assert_eq!(recipe_of(&store, &open), ["shared"], "the final plan ends the wait");
    assert_eq!(written(&store), (Vec::new(), Vec::new()), "and rewrites no entry");
}

/// A waiting list is planned again only once a unit its plan awaits answered or failed since that
/// plan: the frames between plan nothing. A final plan is not planned again; a list of a stamp the
/// store no longer holds never is.
#[test]
fn a_waiting_list_is_planned_again_once_what_it_awaits_landed() {
    let (store, _clock) = store();
    let open = key(StateFilter::Open);
    assert!(store.needs_plan(&open), "no recipe");
    store.set_recipe(&open, waiting("search"));
    assert!(!store.needs_plan(&open), "nothing it awaits landed");
    store.merge_answer(&unit_key("search"), at(0), full(vec![row(1)]));
    assert!(!store.needs_plan(&open), "an answer of a unit it does not await");

    store.fail_unit(&unit_key("login"), at(1), ProviderError::Network("offline".into()));
    assert!(store.needs_plan(&open), "the login failed since the plan");
    store.set_recipe(&open, waiting("search"));
    assert!(!store.needs_plan(&open), "planned once for it");
    store.merge_answer(&unit_key("login"), at(2), full(Vec::new()));
    assert_eq!(
        store.unplanned([&open]).keys,
        std::slice::from_ref(&open),
        "the login answered since the plan"
    );

    store.set_recipe(&open, final_plan(&["shared"], Keep::All));
    assert!(!store.needs_plan(&open), "final");
    store.set_connections(&[ConnectionStamp::new("gh", "new token")]);
    assert!(store.unplanned([&open]).keys.is_empty(), "a key of a stamp the store no longer holds");
}

/// A changed "Reviewed by" plans every repository page's list again, once, and no other list: a
/// plan that drops the person's search drops its unit.
#[test]
fn a_changed_reviewer_plans_the_repository_pages_again() {
    let (store, _clock) = store();
    let (open, page) = (key(StateFilter::Open), repository("acme/app"));
    store.set_recipe(&open, final_plan(&["shared"], Keep::All));
    store.set_recipe(&page, final_plan(&["repo", "reviewed-by:ada"], Keep::All));
    assert!(!store.needs_plan(&open) && !store.needs_plan(&page), "both final");

    store.replan_repository_pages();
    assert!(store.needs_plan(&page), "the repository page");
    assert!(!store.needs_plan(&open), "not the overview");
    store.set_recipe(&page, final_plan(&["repo"], Keep::All));
    assert_eq!(recipe_of(&store, &page), ["repo"]);
    assert!(store.facts().iter().all(|facts| facts.unit.id.as_str() != "reviewed-by:ada"));
    assert!(!store.needs_plan(&page), "planned once");
}

/// Regression (found by the page tests' case of two cards on one waiting list): two holders may
/// name one list in a frame, the overview filter's card and the Favorites lane on a starred
/// repository, and the store named its key once per holder, so the page asked the provider for the
/// same plan twice. Each list to plan is named once, in the order first asked.
#[test]
fn a_list_two_holders_name_is_planned_once() {
    let (store, _clock) = store();
    let (open, merged) = (key(StateFilter::Open), key(StateFilter::Merged));
    let unplanned = store.unplanned([&open, &merged, &open]);
    assert_eq!(unplanned.keys, [open.clone(), merged.clone()]);

    store.set_recipe(&open, final_plan(&["shared"], Keep::All));
    assert_eq!(
        store.unplanned([&open, &merged, &merged, &open]).keys,
        [merged],
        "final: not named"
    );
}

/// Regression (review of prl-units-tidy-fix3): the units land on the engine's tasks while a page
/// asks the provider outside the lock, and the waiting plan was stored under the change count at
/// the store, so a login that answered between the ask and the store was dated before the plan:
/// the list kept its early search until the login landed again. The plan is stored under the
/// count read before the ask.
#[test]
fn a_login_that_lands_while_the_provider_plans_plans_the_list_again() {
    let (store, _clock) = store();
    let open = key(StateFilter::Open);
    store.set_recipe(&open, waiting("search"));
    store.fail_unit(&unit_key("login"), at(0), ProviderError::Network("offline".into()));
    let unplanned = store.unplanned([&open]);
    assert_eq!(unplanned.keys, std::slice::from_ref(&open), "the login failed since the plan");

    // The provider plans without the login; its answer lands before the plan is stored.
    let listed = waiting("search");
    store.merge_answer(&unit_key("login"), at(1), full(Vec::new()));
    store.set_recipes(vec![(open.clone(), listed)], unplanned.asked);
    assert!(store.needs_plan(&open), "the login answered after the provider was asked");
}

/// Regression (review of prl-units-tidy, entry 1): a token of another account saved on the same
/// connection keeps the stamp, and a final recipe was never planned again, so "Created by me" kept
/// the old account's rows for the whole run. A saved connection plans its lists once more: the
/// waiting plan awaits the login beside the held recipe, whose rows stay, and the final plan of
/// the new account replaces the keep.
#[test]
fn a_saved_connection_plans_its_lists_again() {
    let (store, _clock) = store();
    let mine = ListKey { scope: PullRequestScope::CreatedByMe, ..key(StateFilter::Open) };
    store.set_recipe(&mine, final_plan(&["shared"], Keep::AuthoredBy("ann".into())));
    store.merge_answer(&unit_key("shared"), at(0), full(vec![by(1, "ann"), by(2, "bob")]));
    assert_eq!(shown(&store, &mine), [1]);
    assert!(!store.needs_plan(&mine), "final");

    store.replan(&stamp(), Want { by_user: false, class: 2 });
    assert!(store.needs_plan(&mine), "planned again once");
    store.set_recipe(&mine, waiting("search"));
    assert_eq!(recipe_of(&store, &mine), ["shared", "login"], "the recipe stays, the login waits");
    assert_eq!(shown(&store, &mine), [1], "and its rows");
    assert!(!store.needs_plan(&mine));

    store.merge_answer(&unit_key("login"), at(1), full(Vec::new()));
    assert!(store.needs_plan(&mine));
    store.set_recipe(&mine, final_plan(&["shared"], Keep::AuthoredBy("bob".into())));
    assert_eq!(recipe_of(&store, &mine), ["shared"]);
    assert_eq!(shown(&store, &mine), [2], "the new account's rows");
}

/// Regression (review of prl-units-tidy-fix3): another list of the connection still awaited the
/// login, so its record survived with a fresh answer of the old account; the saved connection's
/// waiting plan joined it beside the final list's recipe, no refusal marked it, and nothing asked
/// it: the list kept the old account's keep until the login fell due on its own. The units its
/// lists await are asked for a load with the save's want, and their next answer plans them again.
#[test]
fn a_saved_connection_asks_the_login_another_list_awaits() {
    let (store, _clock) = store();
    let mine = ListKey { scope: PullRequestScope::CreatedByMe, ..key(StateFilter::Open) };
    let open = key(StateFilter::Open);
    store.set_recipe(&mine, final_plan(&["shared"], Keep::AuthoredBy("ann".into())));
    store.merge_answer(&unit_key("shared"), at(0), full(vec![by(1, "ann"), by(2, "bob")]));
    store.set_recipe(&open, waiting("search"));
    store.merge_answer(&unit_key("login"), at(1), full(Vec::new()));

    let want = Want { by_user: false, class: 2 };
    store.replan(&stamp(), want);
    store.set_recipe(&mine, waiting("search"));
    assert_eq!(recipe_of(&store, &mine), ["shared", "login"], "the login waits beside it");
    let pending = store.facts().into_iter().find(|facts| facts.key == unit_key("login"));
    let pending = pending.and_then(|facts| facts.pending);
    assert_eq!(pending.map(|pending| pending.want), Some(want), "the login is asked again");
    assert!(!store.needs_plan(&mine), "nothing landed since the plan");

    store.merge_answer(&unit_key("login"), at(2), full(Vec::new()));
    assert!(store.needs_plan(&mine), "the new client's login answered");
}

/// The final plans of one frame land in one call with one prune at its end, and leave the store as
/// the plans one by one do: the same views and the same unit records.
#[test]
fn a_batch_of_final_plans_prunes_once() {
    let keys: Vec<ListKey> = ["acme/app", "acme/lib", "acme/site"]
        .into_iter()
        .map(|name| ListKey { scope: PullRequestScope::CreatedByMe, ..repository(name) })
        .collect();
    let plans = |keys: &[ListKey]| -> Vec<(ListKey, Listed)> {
        let keep = Keep::AuthoredBy("ann".into());
        let shared = |key: &ListKey| format!("repo:{}", key.repository.as_deref().unwrap_or(""));
        let plan = |key: &ListKey| final_plan(&[shared(key).as_str()], keep.clone());
        keys.iter().map(|key| (key.clone(), plan(key))).collect()
    };
    let started = || {
        let (store, _clock) = store();
        for key in &keys {
            let own = format!("{}:created", key.repository.as_deref().unwrap_or(""));
            store.set_recipe(key, waiting(&own));
            store.merge_answer(&unit_key(&own), at(0), full(vec![by(1, "ann")]));
        }
        store.merge_answer(&unit_key("login"), at(1), full(Vec::new()));
        store
    };
    let (batched, one_by_one) = (started(), started());
    let before = batched.prunes();
    batched.set_recipes(plans(&keys), batched.changes());
    assert_eq!(batched.prunes() - before, 1, "one prune for the batch");
    let before = one_by_one.prunes();
    for (key, listed) in plans(&keys) {
        one_by_one.set_recipe(&key, listed);
    }
    assert_eq!(one_by_one.prunes() - before, keys.len());

    let view = |store: &ListStore, key: &ListKey| (recipe_of(store, key), shown(store, key));
    for key in &keys {
        assert_eq!(view(&batched, key), view(&one_by_one, key), "{key:?}");
    }
    let records = |store: &ListStore| {
        let mut facts: Vec<String> =
            store.facts().iter().map(|facts| format!("{:?}", (&facts.key, &facts.unit))).collect();
        facts.sort();
        facts
    };
    assert_eq!(records(&batched), records(&one_by_one));
    assert!(!records(&batched).iter().any(|facts| facts.contains("login")), "the login left");
}

/// Regression (closing review of prl-units-tidy, entry 2): every plan pruned the whole store, also
/// one that created its list's entry, so the 80 new keys of a role or state picked first ran 80
/// prunes in one frame. A plan for a key without an entry prunes nothing; a plan that replaces a
/// held recipe still prunes once and drops the unit no list names any more.
#[test]
fn a_plan_that_creates_its_entry_prunes_nothing() {
    let (store, _clock) = store();
    let open = key(StateFilter::Open);
    let before = store.prunes();
    store.set_recipe(&open, final_plan(&["first"], Keep::All));
    assert_eq!(store.prunes(), before, "a new entry: no prune");
    assert!(store.has_final_recipe(&open), "planned");

    store.set_recipe(&open, final_plan(&["second"], Keep::All));
    assert_eq!(store.prunes(), before + 1, "a replaced recipe prunes once");
    let held: Vec<UnitKey> = store.facts().into_iter().map(|facts| facts.key).collect();
    assert_eq!(held, [unit_key("second")], "the unit no list names left");
}

/// A write asks every unit that lists its row for a load sent after it, so an answer that shows
/// the write lands before the overlay expires; a fetch sent before the write does not serve it.
#[test]
fn a_write_asks_the_units_that_list_its_row_again() {
    let (store, clock) = store();
    let open = key(StateFilter::Open);
    planned(&store, &open, &["search", "repo:acme/app", "repo:acme/site"]);
    store.merge_answer(&unit_key("search"), at(0), full(vec![row(1)]));
    store.merge_answer(&unit_key("repo:acme/app"), at(0), full(vec![row(1), row(2)]));
    store.merge_answer(&unit_key("repo:acme/site"), at(0), full(Vec::new()));
    clock.advance(Duration::from_secs(15));
    let written = Overlay {
        row: pr(1),
        apply: Arc::new(|row: &mut PullRequestSummary| {
            let is_changed = row.state != PullRequestState::Merged;
            row.state = PullRequestState::Merged;
            is_changed
        }),
        part: WrittenPart::Row,
        written: at(15),
        expires: at(135),
    };
    let want = Want { by_user: false, class: 1 };
    store.overlay(written, want);
    let pending = |id: &str| {
        store.facts().into_iter().find(|facts| facts.key == unit_key(id)).unwrap().pending
    };
    let asked = pending("search").expect("it lists the row");
    assert_eq!((asked.want, asked.not_before), (want, at(15)));
    assert!(pending("repo:acme/app").is_some());
    assert_eq!(pending("repo:acme/site"), None, "it does not list the row");

    store.merge_answer(&unit_key("search"), at(10), full(vec![row(1)]));
    assert!(pending("search").is_some(), "a fetch sent before the write");
    store.merge_answer(&unit_key("search"), at(16), full(vec![row(1)]));
    assert_eq!(pending("search"), None);
}

/// Two units list one pull request: the view shows it once, and every row newest created first,
/// whichever unit answered first.
#[test]
fn rows_of_several_units_show_once_newest_first() {
    let (store, _clock) = store();
    let open = key(StateFilter::Open);
    planned(&store, &open, &["repo:a", "repo:b"]);
    let created = |number, minutes: u64| {
        let row = row(number);
        PullRequestSummary { created_at: row.created_at + Duration::from_secs(60 * minutes), ..row }
    };
    store.merge_answer(&unit_key("repo:a"), at(0), full(vec![created(1, 10), created(2, 30)]));
    store.merge_answer(&unit_key("repo:b"), at(0), full(vec![created(3, 20), created(2, 30)]));

    assert_eq!(shown(&store, &open), [2, 3, 1]);
}

/// Regression: rows created in the same second showed lowest number first, whatever order the host
/// answered in, so a host's newest pull requests sank below the fold. They keep the host's order.
#[test]
fn rows_created_at_once_keep_the_hosts_order() {
    let (store, _clock) = store();
    let open = key(StateFilter::Open);
    planned(&store, &open, &["repo:a"]);
    store.merge_answer(&unit_key("repo:a"), at(0), full(vec![row(3), row(1), row(2)]));

    assert_eq!(shown(&store, &open), [3, 1, 2]);
}

/// Regression (switch plan S11): an answer that showed a write retired its overlay, so a later
/// answer of another unit that still lagged (rows without an update time follow the later ask)
/// put a merged row back into the open list inside the settle window. No answer inside the window
/// retires an overlay: past its expiry only an answer that can show what it wrote ends it
/// (`rows/overlays.rs`).
#[test]
fn a_confirmed_write_outlasts_a_lagging_answer() {
    let (store, clock) = store();
    let (open, all) = (key(StateFilter::Open), key(StateFilter::All));
    planned(&store, &open, &["overview", "repository"]);
    planned(&store, &all, &["overview", "repository"]);
    store.merge_answer(&unit_key("overview"), at(0), full(vec![row(1), row(2)]));
    store.merge_answer(&unit_key("repository"), at(0), full(vec![row(1), row(2)]));
    clock.advance(Duration::from_secs(15));
    let merge = Overlay {
        row: pr(1),
        apply: Arc::new(|row: &mut PullRequestSummary| {
            let is_changed = row.state != PullRequestState::Merged;
            row.state = PullRequestState::Merged;
            is_changed
        }),
        part: WrittenPart::Row,
        written: at(15),
        expires: at(135),
    };
    store.overlay(merge, Want { by_user: false, class: 1 });
    assert_eq!(shown(&store, &open), [2]);

    clock.advance(Duration::from_secs(5));
    let confirmed = PullRequestSummary { state: PullRequestState::Merged, ..row(1) };
    store.merge_answer(&unit_key("repository"), at(20), full(vec![confirmed, row(2)]));
    clock.advance(Duration::from_secs(10));
    store.merge_answer(&unit_key("overview"), at(30), full(vec![row(1), row(2)]));
    assert_eq!(shown(&store, &open), [2], "the write holds inside its window");
    assert_eq!(shown(&store, &all), [1, 2]);

    clock.advance(Duration::from_secs(105));
    assert_eq!(shown(&store, &open), [2], "expired, it waits for an answer asked after");
    store.merge_answer(&unit_key("overview"), at(135), full(vec![row(1), row(2)]));
    assert_eq!(shown(&store, &open), [1, 2], "an answer asked at the expiry: the host's word");
}

/// The merge overlay of row 1 written at 15 s.
fn merge_of_row_1() -> Overlay {
    Overlay {
        row: pr(1),
        apply: Arc::new(|row: &mut PullRequestSummary| {
            let is_changed = row.state != PullRequestState::Merged;
            row.state = PullRequestState::Merged;
            is_changed
        }),
        part: WrittenPart::Row,
        written: at(15),
        expires: at(135),
    }
}

/// Regression (review of prl-switch, finding 8): an overlay was dropped on the clock alone, so the
/// row fell back to the answer asked right after the write, which may still lag. At its expiry it
/// keeps applying and asks the units that list its row once more; the first answer asked at or
/// after the expiry ends it.
#[test]
fn an_overlay_outlasts_its_expiry_until_an_answer_asked_after_it() {
    let (store, clock) = store();
    let open = key(StateFilter::Open);
    planned(&store, &open, &["overview"]);
    store.merge_answer(&unit_key("overview"), at(0), full(vec![row(1), row(2)]));
    clock.advance(Duration::from_secs(15));
    store.overlay(merge_of_row_1(), Want { by_user: false, class: 1 });
    clock.advance(Duration::from_secs(1));
    // The lagging host: asked after the write, it still lists row 1 open.
    store.merge_answer(&unit_key("overview"), at(16), full(vec![row(1), row(2)]));

    clock.advance(Duration::from_secs(120));
    assert_eq!(shown(&store, &open), [2], "past the expiry the write still shows");
    let facts = store.facts();
    let pending =
        facts.iter().find(|facts| facts.key == unit_key("overview")).and_then(|f| f.pending);
    assert_eq!(pending.map(|pending| pending.not_before), Some(at(135)), "asked once more");

    store.merge_answer(&unit_key("overview"), at(136), full(vec![row(2)]));
    assert_eq!(shown(&store, &open), [2]);
    clock.advance(Duration::from_secs(164));
    store.merge_answer(&unit_key("overview"), at(300), full(vec![row(1), row(2)]));
    assert_eq!(shown(&store, &open), [1, 2], "the overlay is gone: the host's word shows");
}

/// An overlay whose units keep failing ends at our bound past its expiry.
#[test]
fn an_overlay_ends_at_its_bound_without_an_answer() {
    let (store, clock) = store();
    let open = key(StateFilter::Open);
    planned(&store, &open, &["overview"]);
    store.merge_answer(&unit_key("overview"), at(0), full(vec![row(1), row(2)]));
    clock.advance(Duration::from_secs(15));
    store.overlay(merge_of_row_1(), Want { by_user: false, class: 1 });
    clock.advance(Duration::from_secs(120));
    assert_eq!(shown(&store, &open), [2]);
    clock.advance(crate::lists::rows::OVERLAY_BOUND);
    assert_eq!(shown(&store, &open), [1, 2], "past the bound the host's word shows");
}

/// Regression (prl-feeds fix round 3 review, finding 1): a detail was refused for a row no unit
/// listed any more but a write's overlay still kept, so the open copy came back in the search once
/// the overlay ended. The row table holds that row, and a detail changes every row it holds; the
/// row leaves with the overlay (review of prl-row-status round b2, entry 4), so the open copy
/// does not come back either.
#[test]
fn a_detail_reaches_a_row_only_an_overlay_keeps() {
    let (store, clock) = store();
    planned(&store, &key(StateFilter::Open), &["overview"]);
    store.merge_answer(&unit_key("overview"), at(0), full(vec![row(1)]));
    clock.advance(Duration::from_secs(15));
    store.overlay(merge_of_row_1(), Want { by_user: false, class: 1 });
    clock.advance(Duration::from_secs(1));
    // Asked right after the write, before the overlay's expiry: the merged row left the open list.
    store.merge_answer(&unit_key("overview"), at(16), full(Vec::new()));
    let merged = PullRequestSummary { state: PullRequestState::Merged, ..row(1) };
    clock.advance(Duration::from_secs(1));
    store.learn_row(&pr(1), merged, DetailBy::Page, at(17));
    let observed = store.observation(&pr(1)).map(|seen| seen.asked);
    assert_eq!(observed, Some(at(17)), "the detail took the row over");

    clock.advance(Duration::from_secs(120) + crate::lists::rows::OVERLAY_BOUND);
    let found: Vec<(u64, PullRequestState)> =
        store.search("#1", 10).iter().map(|(key, row)| (key.number, row.state)).collect();
    assert!(found.is_empty(), "the row left with its overlay, the open copy did not come back");
}

/// Regression (switch plan S12): a unit note did not name its unit's API, so a card could not tell
/// that a unit an answer found later is held by a paused gate.
#[test]
fn a_found_units_note_names_its_api() {
    let (store, _clock) = store();
    let overview = key(StateFilter::Open);
    planned(&store, &overview, &["reach"]);
    let owner = ListUnit { api: Api::GraphQl, ..unit("owner:acme") };
    let found = UnitRows { found: vec![owner], ..full(Vec::new()) };
    store.merge_answer(&unit_key("reach"), at(0), found);

    let notes = store.view(&overview).unwrap().units.clone();
    let apis: Vec<(String, Option<Api>)> =
        notes.iter().map(|note| (note.id.to_string(), note.api)).collect();
    let expected =
        [("reach".to_owned(), Some(Api::Rest)), ("owner:acme".to_owned(), Some(Api::GraphQl))];
    assert_eq!(apis, expected);
}

/// Regression (review of prl-switch-fix): a kept page's catch-up read its views as showing them,
/// so a list the user had not seen for a week stayed "shown" and came back after a restart. A kept
/// read leaves the time the list was last shown.
#[test]
fn a_kept_read_does_not_count_as_showing() {
    let dir = cv_testkit::ScratchDir::new("lists-kept-read");
    let cold = crate::cache::cold::ColdTier::new(&dir.app_paths());
    let (store, clock) = store();
    let (open, merged) = (key(StateFilter::Open), key(StateFilter::Merged));
    planned(&store, &open, &["open"]);
    planned(&store, &merged, &["merged"]);
    store.merge_answer(&unit_key("open"), at(0), full(vec![row(1)]));
    store.merge_answer(&unit_key("merged"), at(0), full(vec![row(2)]));
    assert!(store.view(&merged).is_some(), "shown at the start");
    clock.advance(Duration::from_hours(24));
    assert!(store.view(&open).is_some(), "shown a day later");
    assert!(store.view_kept(&merged).is_some(), "read by a kept page");
    store.save(&cold);
    cold.flush();

    clock.advance(Duration::from_mins(6 * 24 * 60 + 1));
    let restarted = crate::lists::ListStore::new(Arc::new(clock.clone()));
    restarted.adopt(crate::lists::restore(&cold, review_core::Clock::wall(&clock)));
    assert!(restarted.view(&merged).is_none(), "last shown more than a week ago");
    assert_eq!(shown(&restarted, &open), [1]);
}

/// A full answer of `ids` found units and no rows.
fn finds(ids: &[&str]) -> UnitRows {
    UnitRows { found: ids.iter().map(|id| unit(id)).collect(), ..full(Vec::new()) }
}

/// The unit ids the list of `key` names now, the found ones included.
fn units_of(store: &ListStore, key: &ListKey) -> Vec<String> {
    store.units_of(key).iter().map(|unit| unit.unit.to_string()).collect()
}

/// Whether the store holds a record of unit `id`.
fn holds(store: &ListStore, id: &str) -> bool {
    store.facts().iter().any(|facts| facts.key == unit_key(id))
}

/// A row of `number` written by `login`.
fn written_by(number: u64, login: &str) -> PullRequestSummary {
    let author = UserIdentity { login: Some(login.into()), ..UserIdentity::default() };
    PullRequestSummary { author, ..row(number) }
}

/// Regression (second review of the Azure DevOps units): the units an answer found only ever
/// grew, so an owner the reach no longer named kept its unit and its rows for good. A full answer
/// replaces what its unit found: the owner it leaves out leaves the list with its rows.
#[test]
fn a_full_answer_replaces_what_its_unit_found() {
    let (store, _clock) = store();
    let overview = key(StateFilter::Open);
    planned(&store, &overview, &["reach"]);
    store.merge_answer(&unit_key("reach"), at(0), finds(&["owner:a", "owner:b"]));
    store.merge_answer(&unit_key("owner:a"), at(1), full(vec![row(1)]));
    store.merge_answer(&unit_key("owner:b"), at(1), full(vec![row(2)]));
    assert_eq!(shown(&store, &overview), [1, 2]);

    store.merge_answer(&unit_key("reach"), at(60), finds(&["owner:a"]));
    assert_eq!(units_of(&store, &overview), ["reach", "owner:a"]);
    assert_eq!(shown(&store, &overview), [1], "no row of the owner that left");
    assert!(!holds(&store, "owner:b"), "its unit is gone from the store");
    assert_eq!(store.row(&pr(2)), None, "and the rows only it named");
}

/// A full answer that finds nothing takes every unit its unit found before.
#[test]
fn a_full_answer_that_finds_nothing_takes_its_found_units() {
    let (store, _clock) = store();
    let overview = key(StateFilter::Open);
    planned(&store, &overview, &["reach"]);
    store.merge_answer(&unit_key("reach"), at(0), finds(&["owner:a"]));
    store.merge_answer(&unit_key("owner:a"), at(1), full(vec![row(1)]));

    store.merge_answer(&unit_key("reach"), at(60), finds(&[]));
    assert_eq!(units_of(&store, &overview), ["reach"]);
    assert_eq!(shown(&store, &overview), Vec::<u64>::new());
    assert!(!holds(&store, "owner:a"));
}

/// Rule 2 holds in every list that names the finder: two lists plan the same reach, a full answer
/// replaces what it found in both and a delta adds to both; a list without the reach keeps its own.
#[test]
fn a_full_answer_replaces_what_its_unit_found_in_every_list_that_names_it() {
    let (store, _clock) = store();
    let overview = key(StateFilter::Open);
    let beside = ListKey { repository: Some("acme/app".into()), ..key(StateFilter::Open) };
    let site = repository("acme/app");
    planned(&store, &overview, &["reach"]);
    planned(&store, &beside, &["reach"]);
    planned(&store, &site, &["repo:acme/app"]);
    store.merge_answer(&unit_key("reach"), at(0), finds(&["owner:a", "owner:b"]));
    for list in [&overview, &beside] {
        assert_eq!(units_of(&store, list), ["reach", "owner:a", "owner:b"], "{list:?}");
    }
    store.merge_answer(&unit_key("owner:a"), at(1), full(vec![row(1)]));
    store.merge_answer(&unit_key("owner:b"), at(1), full(vec![row(2)]));
    store.merge_answer(&unit_key("repo:acme/app"), at(1), full(vec![row(3)]));

    store.merge_answer(&unit_key("reach"), at(60), finds(&["owner:a"]));
    for list in [&overview, &beside] {
        assert_eq!(units_of(&store, list), ["reach", "owner:a"], "{list:?}");
    }
    assert!(!holds(&store, "owner:b"), "no list keeps the owner that left");
    assert_eq!(store.row(&pr(2)), None);
    assert_eq!(shown(&store, &site), [3]);

    let delta = UnitRows { kind: AnswerKind::Delta, ..finds(&["owner:c"]) };
    store.merge_answer(&unit_key("reach"), at(120), delta);
    for list in [&overview, &beside] {
        assert_eq!(units_of(&store, list), ["reach", "owner:a", "owner:c"], "{list:?}");
    }
    assert_eq!(units_of(&store, &site), ["repo:acme/app"]);
}

/// A failed answer and a delta change nothing found; a delta only adds.
#[test]
fn a_failed_or_delta_answer_keeps_the_found_units() {
    let (store, _clock) = store();
    let overview = key(StateFilter::Open);
    planned(&store, &overview, &["reach"]);
    store.merge_answer(&unit_key("reach"), at(0), finds(&["owner:a"]));
    store.merge_answer(&unit_key("owner:a"), at(1), full(vec![row(1)]));

    let refused =
        ProviderError::Status { status: 403, path: "/user/orgs".into(), body: String::new() };
    store.fail_unit(&unit_key("reach"), at(60), refused);
    assert_eq!(units_of(&store, &overview), ["reach", "owner:a"], "a failure keeps them");

    let delta = |ids: &[&str]| UnitRows { kind: AnswerKind::Delta, ..finds(ids) };
    store.merge_answer(&unit_key("reach"), at(120), delta(&[]));
    assert_eq!(units_of(&store, &overview), ["reach", "owner:a"], "an empty delta keeps them");
    store.merge_answer(&unit_key("reach"), at(180), delta(&["owner:b"]));
    assert_eq!(units_of(&store, &overview), ["reach", "owner:a", "owner:b"], "a delta adds");
    assert_eq!(shown(&store, &overview), [1]);
}

/// Rule 3: an answer the merge refuses (asked before the answer the unit holds) changes nothing
/// found, whatever it found.
#[test]
fn a_refused_answer_keeps_the_found_units() {
    let (store, clock) = store();
    let overview = key(StateFilter::Open);
    planned(&store, &overview, &["reach"]);
    store.merge_answer(&unit_key("reach"), at(0), finds(&["owner:a"]));
    store.merge_answer(&unit_key("owner:a"), at(1), full(vec![row(1)]));
    clock.advance(Duration::from_secs(120));
    let held = store.merge_answer(&unit_key("reach"), at(60), finds(&["owner:a"]));
    assert_eq!(held, Merged::Taken);

    let late = store.merge_answer(&unit_key("reach"), at(30), finds(&[]));
    assert_eq!(late, Merged::Refused, "asked before the answer the reach holds");
    assert_eq!(units_of(&store, &overview), ["reach", "owner:a"]);
    assert_eq!(shown(&store, &overview), [1]);
    assert!(holds(&store, "owner:a"));
}

/// A unit two units found stays while either still names it, and leaves with the second.
#[test]
fn a_unit_two_units_found_stays_until_both_drop_it() {
    let (store, _clock) = store();
    let overview = key(StateFilter::Open);
    planned(&store, &overview, &["reach:a", "reach:b"]);
    store.merge_answer(&unit_key("reach:a"), at(0), finds(&["owner:x"]));
    store.merge_answer(&unit_key("reach:b"), at(0), finds(&["owner:x"]));
    store.merge_answer(&unit_key("owner:x"), at(1), full(vec![row(1)]));
    assert_eq!(units_of(&store, &overview), ["reach:a", "reach:b", "owner:x"], "named once");

    store.merge_answer(&unit_key("reach:a"), at(60), finds(&[]));
    assert_eq!(units_of(&store, &overview), ["reach:a", "reach:b", "owner:x"], "b still names it");
    assert_eq!(shown(&store, &overview), [1]);

    store.merge_answer(&unit_key("reach:b"), at(60), finds(&[]));
    assert_eq!(units_of(&store, &overview), ["reach:a", "reach:b"]);
    assert_eq!(shown(&store, &overview), Vec::<u64>::new());
}

/// A unit the recipe names is never a found one: it stays when the unit that found it drops it.
#[test]
fn a_found_unit_the_recipe_names_stays() {
    let (store, _clock) = store();
    let overview = key(StateFilter::Open);
    planned(&store, &overview, &["reach"]);
    store.merge_answer(&unit_key("reach"), at(0), finds(&["owner:a", "owner:b"]));
    planned(&store, &overview, &["reach", "owner:a"]);
    assert_eq!(units_of(&store, &overview), ["reach", "owner:a", "owner:b"], "named once");
    store.merge_answer(&unit_key("owner:a"), at(1), full(vec![row(1)]));

    // An answer that names a recipe unit adds no found one, as a delta and as a full answer.
    let delta = UnitRows { kind: AnswerKind::Delta, ..finds(&["owner:a"]) };
    store.merge_answer(&unit_key("reach"), at(20), delta);
    assert_eq!(units_of(&store, &overview), ["reach", "owner:a", "owner:b"], "a delta");
    store.merge_answer(&unit_key("reach"), at(30), finds(&["owner:a", "owner:b"]));
    assert_eq!(units_of(&store, &overview), ["reach", "owner:a", "owner:b"], "a full answer");

    store.merge_answer(&unit_key("reach"), at(60), finds(&[]));
    assert_eq!(units_of(&store, &overview), ["reach", "owner:a"]);
    assert_eq!(shown(&store, &overview), [1]);
}

/// Rule 1 as built (the module doc of `entry/found.rs`): a finder's answer that names a unit the
/// recipe names keeps no pair, so when the recipe drops that unit it leaves with its rows, and
/// comes back only with the finder's next answer that names it.
#[test]
fn a_unit_the_recipe_drops_leaves_until_its_finder_names_it_again() {
    let (store, _clock) = store();
    let overview = key(StateFilter::Open);
    planned(&store, &overview, &["reach", "owner:a"]);
    store.merge_answer(&unit_key("reach"), at(0), finds(&["owner:a"]));
    store.merge_answer(&unit_key("owner:a"), at(1), full(vec![row(1)]));
    assert_eq!(shown(&store, &overview), [1]);

    planned(&store, &overview, &["reach"]);
    assert_eq!(units_of(&store, &overview), ["reach"]);
    assert!(!holds(&store, "owner:a"));
    assert_eq!(shown(&store, &overview), Vec::<u64>::new());

    store.merge_answer(&unit_key("reach"), at(60), finds(&["owner:a"]));
    assert_eq!(units_of(&store, &overview), ["reach", "owner:a"], "back as a found unit");
    assert!(holds(&store, "owner:a"));
}

/// Units a found unit found leave with it.
#[test]
fn units_found_through_a_found_unit_leave_with_it() {
    let (store, _clock) = store();
    let overview = key(StateFilter::Open);
    planned(&store, &overview, &["reach"]);
    store.merge_answer(&unit_key("reach"), at(0), finds(&["owner:x"]));
    store.merge_answer(&unit_key("owner:x"), at(1), finds(&["repo:x/y"]));
    store.merge_answer(&unit_key("repo:x/y"), at(2), full(vec![row(1)]));
    assert_eq!(units_of(&store, &overview), ["reach", "owner:x", "repo:x/y"]);

    store.merge_answer(&unit_key("reach"), at(60), finds(&[]));
    assert_eq!(units_of(&store, &overview), ["reach"]);
    assert!(!holds(&store, "repo:x/y"));
    assert_eq!(shown(&store, &overview), Vec::<u64>::new());
}

/// Two found units that find each other keep neither in the list: once the reach drops one, both
/// leave, since the recipe reaches neither any more.
#[test]
fn found_units_that_find_each_other_leave_together() {
    let (store, _clock) = store();
    let overview = key(StateFilter::Open);
    planned(&store, &overview, &["reach"]);
    store.merge_answer(&unit_key("reach"), at(0), finds(&["owner:x"]));
    store.merge_answer(&unit_key("owner:x"), at(1), finds(&["owner:y"]));
    let finds_back = UnitRows { found: vec![unit("owner:x")], ..full(vec![row(1)]) };
    store.merge_answer(&unit_key("owner:y"), at(2), finds_back);
    assert_eq!(units_of(&store, &overview), ["reach", "owner:x", "owner:y"]);
    assert_eq!(shown(&store, &overview), [1]);

    store.merge_answer(&unit_key("reach"), at(60), finds(&[]));
    assert_eq!(units_of(&store, &overview), ["reach"]);
    assert!(!holds(&store, "owner:x") && !holds(&store, "owner:y"));
    assert_eq!(shown(&store, &overview), Vec::<u64>::new());
}

/// Regression (second review of the Azure DevOps units): a recipe change kept the units the old
/// recipe's reach found, so a role list planned anew under "keep all" showed everybody's rows of
/// them. Found units leave with their finder; a change of the keep alone keeps them.
#[test]
fn found_units_leave_with_their_finder_on_a_recipe_change() {
    let (store, _clock) = store();
    let mine = ListKey { scope: PullRequestScope::CreatedByMe, ..key(StateFilter::Open) };
    planned_keeping(&store, &mine, &["reach:a"], Keep::AuthoredBy("me".into()));
    store.merge_answer(&unit_key("reach:a"), at(0), finds(&["listing"]));
    let rows = vec![written_by(1, "me"), written_by(2, "other")];
    store.merge_answer(&unit_key("listing"), at(1), full(rows));
    assert_eq!(shown(&store, &mine), [1]);

    planned(&store, &mine, &["reach:a"]);
    assert_eq!(units_of(&store, &mine), ["reach:a", "listing"], "a change of the keep alone");
    assert_eq!(shown(&store, &mine), [1, 2]);

    planned(&store, &mine, &["reach:b"]);
    assert_eq!(units_of(&store, &mine), ["reach:b"]);
    assert_eq!(shown(&store, &mine), Vec::<u64>::new(), "no row of the old recipe's listing");
    assert!(!holds(&store, "listing"));
}

/// Regression (review of prl-schedule's fix rounds, finding 8): every read of a list's units
/// built a new vector of keys, and a card reads them every frame. Reads share one slice until the
/// units change: a new recipe or a found unit gives a new one; a change of the keep alone, an
/// answer that finds nothing new and a read of the view do not.
#[test]
fn units_of_shares_one_slice_until_the_units_change() {
    let (store, _clock) = store();
    let overview = key(StateFilter::Open);
    planned(&store, &overview, &["reach"]);
    let first = store.units_of(&overview);
    assert!(Arc::ptr_eq(&first, &store.units_of(&overview)), "two reads, one slice");
    planned_keeping(&store, &overview, &["reach"], Keep::AuthoredBy("me".into()));
    store.merge_answer(&unit_key("reach"), at(0), full(vec![row(1)]));
    let _view = store.view(&overview);
    assert!(Arc::ptr_eq(&first, &store.units_of(&overview)), "the same units");

    store.merge_answer(&unit_key("reach"), at(60), finds(&["owner:a"]));
    let found = store.units_of(&overview);
    assert!(!Arc::ptr_eq(&first, &found), "a found unit joined");
    assert_eq!(units_of(&store, &overview), ["reach", "owner:a"]);
    planned(&store, &overview, &["reach:b"]);
    assert!(!Arc::ptr_eq(&found, &store.units_of(&overview)), "a new recipe");
    assert_eq!(units_of(&store, &overview), ["reach:b"]);
}

/// Regression (review of prl-schedule, its lane's report): every lease of every holder stamped
/// `shown_at` whenever any holder set its leases, so a list kept behind another page or leased in
/// the background counted as shown each frame, and the eviction order and the restore window
/// followed the kept lists instead of the last list the user saw. Only a shown lease stamps it, of
/// the holder that set it.
#[test]
fn only_a_shown_lease_counts_as_showing_its_list() {
    let (store, clock) = store();
    let (shown_list, kept_list) = (key(StateFilter::Open), key(StateFilter::Merged));
    planned(&store, &shown_list, &["repo:a"]);
    planned(&store, &kept_list, &["repo:b"]);
    let shown_at = |key: &ListKey| store.lock().entries.get(key).and_then(|entry| entry.shown_at);
    let lease = |key: &ListKey, class| Lease { key: key.clone(), class, repositories: Vec::new() };

    store.set_leases("page", vec![lease(&shown_list, 1)]);
    assert_eq!(shown_at(&shown_list), Some(at(0)), "a shown lease shows its list");
    clock.advance(Duration::from_secs(10));
    store.set_leases("page:kept", vec![lease(&shown_list, 2), lease(&kept_list, 2)]);
    store.set_leases("page:other", vec![lease(&kept_list, 3)]);
    assert_eq!(shown_at(&shown_list), Some(at(0)), "another holder's kept lease shows nothing");
    assert_eq!(shown_at(&kept_list), None, "a kept or background lease shows nothing");
}

/// Regression (final review of prl-row-reports, entry 1): a REST answer kept a row's reviewers
/// while any unit with votes held the row's id, also one no lease reached any more: such a unit is
/// never asked again and keeps its ids, so a request taken back stayed and a new one never showed.
/// The answering unit and the held copy alone decide: the request the REST unit names at a newer
/// update time shows.
#[test]
fn a_unit_no_lease_reaches_does_not_hold_a_rows_reviewers() {
    let (store, clock) = store();
    let (overview, site) = (key(StateFilter::All), repository("acme/app"));
    let votes = Reports {
        checks: true,
        line_counts: true,
        reviewers: ReviewerReport::WithVotes,
        author_name: true,
    };
    let requests = Reports { reviewers: ReviewerReport::Requested, ..Reports::NOTHING };
    planned_reporting(&store, &overview, &[("mine:review:all", votes)]);
    planned_reporting(&store, &site, &[("repo:acme/app:open", requests)]);
    store.set_leases("page", vec![lease(&overview), lease(&site)]);
    let asking = |login: &str, minutes| {
        let identity = UserIdentity { id: login.into(), ..UserIdentity::default() };
        let reviewer =
            Reviewer { identity, vote: ReviewVote::None, is_required: false, is_group: false };
        PullRequestSummary { reviewers: vec![reviewer], ..updated(row(1), minutes) }
    };
    store.merge_answer(&unit_key("mine:review:all"), at(10), full(vec![asking("me", 1)]));
    store.merge_answer(&unit_key("repo:acme/app:open"), at(15), full(vec![asking("me", 1)]));
    store.set_leases("page", vec![lease(&site)]);
    clock.advance(Duration::from_secs(30));

    store.merge_answer(&unit_key("repo:acme/app:open"), at(20), full(vec![asking("dee", 2)]));
    let row = store.row(&pr(1)).expect("the REST unit lists it");
    let reviewers: Vec<&str> = row.reviewers.iter().map(|it| it.identity.id.as_str()).collect();
    assert_eq!(reviewers, ["dee"], "the request to me was taken back, dee is asked");
    let unleased = store.lock().units.get(&stamp()).and_then(|units| {
        units.get(&UnitId::new("mine:review:all")).map(|record| record.ids.contains(&pr(1)))
    });
    assert_eq!(unleased, Some(true), "the unleased unit with votes still holds the row");
}

/// The filtered repository's unit loads first: a `Favorite` or `Rest` unit counts as `Named` in
/// `facts()` while a lease that reaches it names its repository, and as its own rank again once
/// that lease goes. A unit of another repository, one without a repository, a `Mine` unit and a
/// unit only another list holds keep theirs, also where the naming lease names their repository.
/// The policy sees it: the named unit loads before a `Favorite` unit of the same class.
#[test]
fn a_lease_that_names_a_repository_ranks_its_unit_named() {
    use crate::lists::policy::{self, Hosts, Inputs, Now, Presence};

    let (store, _clock) = store();
    let lane = ListKey { repository: Some("acme/app".into()), ..key(StateFilter::Open) };
    let ranked = |id: &str, rank| ListUnit { rank, ..unit(id) };
    let units = vec![
        ranked("repo:acme/app", Rank::Favorite),
        ranked("repo:acme/web", Rank::Favorite),
        ranked("repo:acme/rest", Rank::Rest),
        ranked("group:acme", Rank::Rest),
        ranked("repo:acme/own", Rank::Mine),
    ];
    store.set_recipe(&lane, Listed { units, keep: Keep::All, awaits: Vec::new() });
    // A list of the same connection that only an unnaming lease holds.
    let side = ListKey { repository: Some("acme/side".into()), ..key(StateFilter::Merged) };
    let side_units = vec![ranked("repo:acme/side", Rank::Favorite)];
    store.set_recipe(&side, Listed { units: side_units, keep: Keep::All, awaits: Vec::new() });
    store.set_leases("side", vec![lease(&side)]);
    let rank_of = |id: &str| {
        let facts = store.facts();
        facts.into_iter().find(|facts| facts.key == unit_key(id)).map(|facts| facts.unit.rank)
    };
    let named = |repositories: &[&str]| Lease {
        repositories: repositories.iter().map(|name| (*name).to_owned()).collect(),
        ..lease(&lane)
    };

    store.set_leases("lane", vec![lease(&lane)]);
    assert_eq!(rank_of("repo:acme/web"), Some(Rank::Favorite), "no lease names it yet");
    store.set_leases("overview", vec![named(&["acme/web", "acme/rest", "acme/own", "acme/side"])]);
    let ids = ["repo:acme/app", "repo:acme/web", "repo:acme/rest", "group:acme", "repo:acme/own"];
    let expected = [Rank::Favorite, Rank::Named, Rank::Named, Rank::Rest, Rank::Mine].map(Some);
    assert_eq!(ids.map(rank_of), expected, "only the named repositories' units are promoted");
    assert_eq!(rank_of("repo:acme/side"), Some(Rank::Favorite), "no naming lease reaches it");

    let facts = store.facts();
    let (leased_at, in_flight, requests) = Default::default();
    let now = Now { wall: at(0), mono: Duration::ZERO };
    let inputs = Inputs {
        units: &facts,
        leased_at: &leased_at,
        in_flight: &in_flight,
        requests: &requests,
        hosts: &Hosts::default(),
        presence: Presence { visible: true, focused: true, last_input: Duration::ZERO },
        now,
        last_paced: None,
        schedule: &policy::Schedule::unseen(),
        seed: 1,
    };
    let order: Vec<String> =
        policy::decide(&inputs).into_iter().map(|decided| decided.key.unit.to_string()).collect();
    let position = |id: &str| order.iter().position(|unit| unit == id).expect("decided");
    assert!(position("repo:acme/web") < position("repo:acme/app"), "{order:?}");

    store.set_leases("overview", Vec::new());
    assert_eq!(rank_of("repo:acme/web"), Some(Rank::Favorite), "the lease went");
}

/// The rows `key`'s view shows, by number, in ascending order.
fn sorted(store: &ListStore, key: &ListKey) -> Vec<u64> {
    let mut numbers = shown(store, key);
    numbers.sort_unstable();
    numbers
}

/// Regression (review of round b's last round, entry 7): a list shown in the last run whose unit
/// never answered came back from disk without its unit (only an answered unit is saved), and
/// `has_recipe` said it was planned, so no card planned it again: no request ever left and an ask
/// by hand did nothing. A list is planned only while the store holds every unit its recipe names.
#[test]
fn a_restored_entry_without_its_unit_is_planned_again() {
    let dir = cv_testkit::ScratchDir::new("lists-restored-without-unit");
    let cold = ColdTier::new(&dir.app_paths());
    let (store, clock) = store();
    let site = repository("acme/app");
    planned(&store, &site, &["repo:acme/app"]);
    assert!(store.has_recipe(&site));
    store.fail_unit(&unit_key("repo:acme/app"), at(0), ProviderError::Network("offline".into()));
    assert_eq!(shown(&store, &site), Vec::<u64>::new(), "shown, so its entry is saved");
    store.save(&cold);
    cold.flush();

    let restarted = ListStore::new(Arc::new(clock.clone()));
    restarted.adopt(restore(&cold, clock.wall()));
    assert!(!restarted.has_recipe(&site), "its unit did not come back");
    // What a card does: it plans a list without a recipe.
    planned(&restarted, &site, &["repo:acme/app"]);
    assert!(restarted.has_recipe(&site));
    let facts = |store: &ListStore| {
        store.facts().into_iter().find(|facts| facts.key == unit_key("repo:acme/app"))
    };
    assert!(facts(&restarted).is_some(), "the engine sees the unit");
    restarted.want(std::slice::from_ref(&site), Want { by_user: true, class: 0 }, at(1));
    let pending = facts(&restarted).and_then(|facts| facts.pending);
    assert!(pending.is_some_and(|pending| pending.want.by_user), "an ask by hand reaches it");
}

/// A repository's list whose own unit has not answered in this run shows the rows the store
/// already holds for that repository, with the origin of the units that brought them and no age. A
/// role list takes only rows that prove the role: those a list of the same role kept, never rows
/// only the overview brought.
#[test]
fn a_repositorys_list_without_an_answer_shows_the_rows_already_known() {
    let (store, _clock) = store();
    let (overview, site) = (key(StateFilter::Open), repository("acme/app"));
    planned(&store, &overview, &["search"]);
    planned(&store, &site, &["repo:acme/app"]);
    let elsewhere = cv_testkit::samples::summary("acme/lib", 3);
    store.merge_answer(&unit_key("search"), at(0), full(vec![row(1), row(2), elsewhere]));

    assert_eq!(sorted(&store, &site), [1, 2], "the rows of its repository, none of acme/lib");
    let view = store.view(&site).expect("planned");
    assert_eq!((view.known, view.age), (Some(Origin::Answered), None), "a preview has no age");
    assert_eq!(view.state, ListState::Loading { answered: 0, of: 1 }, "its own unit still loads");

    let role = |scope| ListKey { scope, ..site.clone() };
    let mine = role(PullRequestScope::CreatedByMe);
    planned(&store, &mine, &["mine:acme/app"]);
    assert_eq!(shown(&store, &mine), Vec::<u64>::new(), "the overview's rows prove no role");
    let me = UserIdentity { login: Some("Me".into()), ..UserIdentity::default() };
    let written = PullRequestSummary { author: me, ..row(4) };
    let mine_everywhere = ListKey { scope: PullRequestScope::CreatedByMe, ..overview };
    let authored = Keep::AuthoredBy("me".into());
    planned_keeping(&store, &mine_everywhere, &["mine:involved"], authored);
    store.merge_answer(&unit_key("mine:involved"), at(5), full(vec![written, row(5)]));
    assert_eq!(shown(&store, &mine), [4], "a list of the same role kept it");
    let review = role(PullRequestScope::ReviewRequested);
    planned(&store, &review, &["review:acme/app"]);
    assert_eq!(shown(&store, &review), Vec::<u64>::new(), "another role's rows prove nothing");
    let asks_me = Reviewer {
        identity: UserIdentity { login: Some("Me".into()), ..UserIdentity::default() },
        vote: ReviewVote::None,
        is_required: false,
        is_group: false,
    };
    let asked = PullRequestSummary { reviewers: vec![asks_me], ..row(6) };
    store.merge_answer(&unit_key("search"), at(6), full(vec![row(1), row(2), asked]));
    assert_eq!(shown(&store, &review), Vec::<u64>::new(), "still only the overview brought it");
    let kept = ListKey { state: StateFilter::All, ..review.clone() };
    planned_keeping(&store, &kept, &["review:acme/app"], Keep::ReviewRequestedOf("me".into()));
    assert_eq!(shown(&store, &kept), [6], "its own keep rule proves the role");
    let vouched = "only a unit of a list of its role vouches, not another list's keep rule";
    assert_eq!(shown(&store, &review), Vec::<u64>::new(), "{vouched}");
}

/// Once the list's own unit answers, its answer is the list: a known row it does not bring leaves,
/// and the age is the answer's.
#[test]
fn an_answer_replaces_the_known_rows() {
    let (store, clock) = store();
    let (overview, site) = (key(StateFilter::Open), repository("acme/app"));
    planned(&store, &overview, &["search"]);
    planned(&store, &site, &["repo:acme/app"]);
    store.merge_answer(&unit_key("search"), at(0), full(vec![row(1), row(2)]));
    assert_eq!(sorted(&store, &site), [1, 2]);

    clock.advance(Duration::from_secs(5));
    store.merge_answer(&unit_key("repo:acme/app"), at(5), full(vec![row(2)]));
    let view = store.view(&site).expect("planned");
    assert_eq!(shown(&store, &site), [2]);
    assert_eq!((view.known, view.age, view.state), (None, Some(at(5)), ListState::Checked));
    assert_eq!(shown(&store, &overview), [1, 2], "the overview keeps its rows");
}

/// A row says it was not updated only when every unit of the list that names it failed, and it
/// names the first of them; a host's rate limit fails no row. A known row fails when every unit that
/// brings it failed, and names the first of those by id.
#[test]
fn a_row_fails_only_when_every_unit_that_names_it_failed() {
    let (store, _clock) = store();
    let open = key(StateFilter::Open);
    planned(&store, &open, &["a", "b"]);
    store.merge_answer(&unit_key("a"), at(0), full(vec![row(1), row(2)]));
    store.merge_answer(&unit_key("b"), at(0), full(vec![row(2)]));
    let failed = |store: &ListStore, key: &ListKey, number| {
        let view = store.view(key).expect("planned");
        view.failure(&pr(number)).map(|note| note.id.to_string())
    };

    store.fail_unit(&unit_key("b"), at(1), ProviderError::Network("reset".into()));
    assert_eq!((failed(&store, &open, 1), failed(&store, &open, 2)), (None, None), "a stands");
    let limited = ProviderError::RateLimited { host: "github.com".into(), retry_after_secs: 30 };
    store.fail_unit(&unit_key("a"), at(1), limited);
    assert_eq!(failed(&store, &open, 2), None, "a rate limit fails nothing");
    store.fail_unit(&unit_key("a"), at(2), ProviderError::Network("reset".into()));
    assert_eq!(failed(&store, &open, 1).as_deref(), Some("a"));
    assert_eq!(failed(&store, &open, 2).as_deref(), Some("a"), "both failed: the first names it");

    let site = repository("acme/app");
    planned(&store, &site, &["repo:acme/app"]);
    let bringer = "every unit that brings the known row failed, whatever its own unit does";
    assert_eq!(failed(&store, &site, 1).as_deref(), Some("a"), "{bringer}");
    assert_eq!(failed(&store, &site, 2).as_deref(), Some("a"), "the first of them by id");
    store.fail_unit(&unit_key("repo:acme/app"), at(3), ProviderError::Network("reset".into()));
    assert_eq!(failed(&store, &site, 1).as_deref(), Some("a"), "the same mark as the overview's");
}

// Row statuses beside the rows (`rows/status.rs`).

/// A status a request for the rows on screen asked, under no listing.
const REQUESTED: crate::lists::Via = crate::lists::Via::Request { mark: 0, listed_at: None };

/// A status of pull request `number` that passed, asked at `asked` seconds.
fn status_of(asked: u64) -> crate::lists::StatusPart {
    let status = review_core::RowStatus {
        checks: vec![review_core::Check::new("build", review_core::CheckState::Passed)],
        ..review_core::RowStatus::default()
    };
    let under = crate::lists::Under { head: None, rollup: None, via: REQUESTED };
    crate::lists::StatusPart { status: Some(status), asked: at(asked), under }
}

/// The store at 100 s with the open list of unit `search`, which listed pull requests 1 and 2.
fn listed_store() -> (ListStore, ListKey) {
    let (store, clock) = store();
    clock.advance(Duration::from_secs(100));
    let open = key(StateFilter::Open);
    planned(&store, &open, &["search"]);
    store.merge_answer(&unit_key("search"), at(0), full(vec![row(1), row(2)]));
    (store, open)
}

/// The content mark and the bytes of unit `id`.
fn unit_marks(store: &ListStore, id: &str) -> (u64, usize) {
    let state = store.lock();
    let record = &state.units[&stamp()][&UnitId::new(id)];
    (record.content, record.bytes)
}

#[test]
fn a_status_for_an_unknown_row_is_not_kept() {
    let (store, _) = listed_store();
    let marks = store.marks();
    store.learn_status(vec![(pr(9), status_of(10))]);
    assert_eq!(store.statuses(&[pr(9)]).1, [None]);
    assert_eq!(store.marks(), marks, "nothing was stored");
    store.learn_status(vec![(pr(1), status_of(10))]);
    assert_ne!(store.marks().statuses, marks.statuses, "a stored status moves its own count");
}

/// A status is in no view and never saved: it moves no change count, no view and no unit's content
/// mark.
#[test]
fn a_status_moves_no_units_content() {
    let (store, open) = listed_store();
    let (changes, version, (content, _)) =
        (store.changes(), store.version(&open), unit_marks(&store, "search"));
    store.learn_status(vec![(pr(1), status_of(10)), (pr(2), status_of(10))]);
    assert_eq!(store.changes(), changes, "the store's change count");
    assert_eq!(store.version(&open), version, "the view");
    assert_eq!(unit_marks(&store, "search").0, content, "the unit's content mark");
}

/// The observation, both copies, the reviewers' time and the listing times stand.
#[test]
fn a_status_leaves_the_observation_untouched() {
    let (store, _) = listed_store();
    let before = |store: &ListStore| {
        let state = store.lock();
        let observed = state.rows.observed(&pr(1)).cloned().expect("held");
        let shown = state.rows.shown(&pr(1)).cloned().expect("held");
        let saved = state.rows.saved(&pr(1)).expect("held");
        (observed, shown, saved.named_for(), state.rows.observation(&pr(1)))
    };
    let (observed, shown, named_for, observation) = before(&store);
    let times = |store: &ListStore| {
        store.statuses(&[pr(1)]).1[0].as_ref().map(|held| (held.checks_listed, held.votes_listed))
    };
    store.learn_status(vec![(pr(1), status_of(5))]);
    // The unit reports neither checks nor votes, so its listing moved neither time.
    assert_eq!(times(&store), Some((None, None)), "the listing times, after one status");
    store.learn_status(vec![(pr(1), status_of(10))]);
    let (after_observed, after_shown, after_named_for, after_observation) = before(&store);
    assert!(Arc::ptr_eq(&observed, &after_observed), "the observed copy");
    assert!(Arc::ptr_eq(&shown, &after_shown), "the shown copy");
    assert_eq!((after_named_for, after_observation), (named_for, observation));
    assert_eq!(times(&store), Some((None, None)), "the listing times, after two");
}

#[test]
fn a_status_leaves_with_its_row() {
    let (store, _) = listed_store();
    store.learn_status(vec![(pr(1), status_of(10)), (pr(2), status_of(10))]);
    store.merge_answer(&unit_key("search"), at(20), full(vec![row(2)]));
    assert_eq!(store.statuses(&[pr(1)]).1, [None], "the row left");
    store.merge_answer(&unit_key("search"), at(30), full(vec![row(1), row(2)]));
    assert_eq!(store.statuses(&[pr(1)]).1, [None], "it came back without one");
    assert!(store.statuses(&[pr(2)]).1[0].is_some());
}

/// A unit's bytes take the statuses of its rows in at its next own answer, not at the status's.
#[test]
fn a_status_weighs_on_its_units_at_their_next_answer() {
    let (store, _) = listed_store();
    let (_, bytes) = unit_marks(&store, "search");
    store.learn_status(vec![(pr(1), status_of(10))]);
    assert_eq!(unit_marks(&store, "search").1, bytes, "no weigh pass per status");
    store.merge_answer(&unit_key("search"), at(20), full(vec![row(1), row(2)]));
    assert!(unit_marks(&store, "search").1 > bytes, "weighed with the unit's answer");
}

/// The content marks of every unit the store holds, summed: a unit to save again moves its own.
fn contents(store: &ListStore) -> u64 {
    let state = store.lock();
    state.units.values().flat_map(std::collections::HashMap::values).map(|unit| unit.content).sum()
}

/// A row with both commits, updated on the host a minute after it was created.
fn committed(number: u64) -> PullRequestSummary {
    PullRequestSummary {
        head_sha: Some("a".into()),
        target_sha: Some("b".into()),
        ..updated(row(number), 1)
    }
}

/// Regression (prl-row-status round b): the list's read-ahead feeds the table like the page, and
/// the record keeps who read it, so a read nobody saw does not count as seen.
#[test]
fn a_detail_read_ahead_is_not_from_the_page() {
    let (store, clock) = store();
    let open = key(StateFilter::Open);
    planned(&store, &open, &["search"]);
    store.merge_answer(&unit_key("search"), at(0), full(vec![row(1), row(2)]));
    clock.advance(Duration::from_secs(20));

    let merged = PullRequestSummary { state: PullRequestState::Merged, ..row(1) };
    store.learn_row(&pr(1), merged, DetailBy::ReadAhead, at(10));
    let read_ahead = Observation { asked: at(10), source: Source::Detail(DetailBy::ReadAhead) };
    assert_eq!(store.observation(&pr(1)), Some(read_ahead));
    assert_eq!(shown(&store, &open), [2], "both readers merge alike");
}

/// Regression (prl-row-status round b): a read-ahead can land long after its request left, behind
/// a page visit; when the wall clock was set back meanwhile, its ask lies after now, and the guard
/// would let it win over every copy asked since.
#[test]
fn a_detail_asked_after_now_is_refused() {
    let (store, _clock) = store();
    let open = key(StateFilter::Open);
    planned(&store, &open, &["search"]);
    store.merge_answer(&unit_key("search"), at(0), full(vec![row(1)]));
    let before = store.changes();

    let merged = PullRequestSummary { state: PullRequestState::Merged, ..row(1) };
    store.learn_row(&pr(1), merged, DetailBy::ReadAhead, at(10));
    assert_eq!(shown(&store, &open), [1], "the row stays as listed");
    assert_eq!(store.observation(&pr(1)).map(|seen| seen.asked), Some(at(0)));
    assert_eq!(store.changes(), before, "and nothing moved");
}

/// Regression (prl-row-status round b): a GitHub search row names no head, so the first detail of
/// it plants both commits, and every unit file that lists the row was written again for them.
/// Commits alone save no unit; a field a listing shares with a detail does.
#[test]
fn a_detail_that_names_only_commits_saves_no_unit() {
    let (store, clock) = store();
    planned(&store, &key(StateFilter::Open), &["search", "owner"]);
    store.merge_answer(&unit_key("search"), at(0), full(vec![updated(row(1), 1)]));
    store.merge_answer(&unit_key("owner"), at(0), full(vec![updated(row(1), 1)]));
    clock.advance(Duration::from_secs(20));
    let before = contents(&store);

    store.learn_row(&pr(1), committed(1), DetailBy::ReadAhead, at(10));
    let held = store.row(&pr(1)).expect("held");
    assert_eq!(held.head_sha.as_deref(), Some("a"), "the table holds the commits");
    assert_eq!(contents(&store), before, "no unit is saved for them");

    let merged = PullRequestSummary { state: PullRequestState::Merged, ..committed(1) };
    store.learn_row(&pr(1), merged, DetailBy::ReadAhead, at(15));
    assert_eq!(contents(&store), before + 2, "a shared field saves every unit that lists it");
}

/// Regression (prl-row-status round b): every detail moved the change count, so each landed read
/// rebuilt every view. A read-ahead that shows nothing new moves nothing; the page's read does, so
/// the lists look whether a marked row was seen there.
#[test]
fn a_read_ahead_detail_that_shows_nothing_new_moves_no_count() {
    let (store, clock) = store();
    planned(&store, &key(StateFilter::Open), &["search"]);
    store.merge_answer(&unit_key("search"), at(0), full(vec![committed(1)]));
    clock.advance(Duration::from_secs(20));

    let before = store.changes();
    store.learn_row(&pr(1), committed(1), DetailBy::ReadAhead, at(10));
    assert_eq!(store.changes(), before, "the read-ahead found nothing new");
    store.learn_row(&pr(1), committed(1), DetailBy::Page, at(15));
    assert_ne!(store.changes(), before, "the page's read moves the count");
}

/// Regression (prl-row-status round b, correction c, rule 3): a unit that stopped listing a row
/// ended the write on it, so a merge showed open again on the list whose unit had not answered.
/// The write ends once no unit lists the row any more.
#[test]
fn an_overlay_ends_when_no_unit_lists_its_row_any_more() {
    let (store, clock) = store();
    let (open, all) = (key(StateFilter::Open), key(StateFilter::All));
    planned(&store, &open, &["open"]);
    planned(&store, &all, &["all"]);
    store.merge_answer(&unit_key("open"), at(0), full(vec![row(1), row(2)]));
    store.merge_answer(&unit_key("all"), at(0), full(vec![row(1), row(2)]));
    clock.advance(Duration::from_secs(15));
    store.overlay(merge_of_row_1(), Want { by_user: false, class: 1 });
    clock.advance(Duration::from_secs(130));

    store.merge_answer(&unit_key("open"), at(140), full(vec![row(2)]));
    assert_eq!(shown(&store, &all), [1, 2]);
    let state = store.row(&pr(1)).map(|row| row.state);
    assert_eq!(state, Some(PullRequestState::Merged), "the unit of All has not answered");

    store.merge_answer(&unit_key("all"), at(141), full(vec![row(2)]));
    assert_eq!(store.row(&pr(1)), None, "no unit lists it: the write ended and the row left");
}

/// Regression (review of prl-row-status round b, rule 3 at the expiry, and of round b2, entry 4): a
/// row that left its only unit inside the write's window is listed by no unit when the expiry
/// passes. The expiry ends the write without a further answer, and the row, which only the write
/// had kept in the table, leaves with it under the same lock: it read open through `row()` and the
/// title bar's search until the next answer of any unit.
#[test]
fn an_overlay_on_a_row_no_unit_lists_ends_at_its_expiry() {
    let (store, clock) = store();
    let open = key(StateFilter::Open);
    planned(&store, &open, &["open"]);
    store.merge_answer(&unit_key("open"), at(0), full(vec![row(1), row(2)]));
    clock.advance(Duration::from_secs(15));
    store.overlay(merge_of_row_1(), Want { by_user: false, class: 1 });
    clock.advance(Duration::from_secs(85));
    store.merge_answer(&unit_key("open"), at(100), full(vec![row(2)]));
    let state = store.row(&pr(1)).map(|row| row.state);
    assert_eq!(state, Some(PullRequestState::Merged), "inside the window");

    clock.advance(Duration::from_secs(40));
    assert_eq!(store.row(&pr(1)), None, "no unit lists it: the write ended and the row left");
    let found = store.search("#1", 10);
    assert!(found.iter().all(|(key, _)| *key != pr(1)), "nor does the title bar find it");
}

/// Regression (review of prl-row-status round b2, entry 4): the twin at the bound. The row was
/// listed at the expiry, so its unit was asked again and the write stayed; then its list was
/// planned without that unit. The bound drops the write, and the row, which no unit names any
/// more, leaves with it.
#[test]
fn an_overlay_on_a_row_no_unit_lists_ends_at_its_bound_with_the_row() {
    let (store, clock) = store();
    let open = key(StateFilter::Open);
    planned(&store, &open, &["open"]);
    store.merge_answer(&unit_key("open"), at(0), full(vec![row(1), row(2)]));
    clock.advance(Duration::from_secs(15));
    store.overlay(merge_of_row_1(), Want { by_user: false, class: 1 });
    clock.advance(Duration::from_secs(125));
    let state = store.row(&pr(1)).map(|row| row.state);
    assert_eq!(state, Some(PullRequestState::Merged), "past the expiry, still listed");

    planned(&store, &open, &["other"]);
    let state = store.row(&pr(1)).map(|row| row.state);
    assert_eq!(state, Some(PullRequestState::Merged), "the write keeps the row");
    clock.advance(Duration::from_secs(600));
    assert_eq!(store.row(&pr(1)), None, "the bound ended the write and the row left");
}

// A status a listing brought with its row (`rows/status.rs`, `ListStore::merge_answer`).

/// `rows` as a full answer that brings a passed status for each of `numbers`.
fn bringing(rows: Vec<PullRequestSummary>, numbers: &[u64], reviewers: &[Reviewer]) -> UnitRows {
    let status = review_core::RowStatus {
        checks: vec![review_core::Check::new("build", review_core::CheckState::Passed)],
        reviewers: Some(reviewers.to_vec()),
        ..review_core::RowStatus::default()
    };
    let listed = |number: &u64| ListedStatus {
        repository_key: "acme/app".into(),
        number: *number,
        status: status.clone(),
    };
    UnitRows { statuses: numbers.iter().map(listed).collect(), ..full(rows) }
}

/// Regression (prl-row-status round b, correction a): the statuses a full search brought lived in
/// the provider's cache, without the time their listing was asked. They are learned with the
/// answer, under the unit's ask time, and `landed` names when the listing brought them.
#[test]
fn a_listing_that_brings_statuses_stores_them_under_its_ask_time() {
    let (store, clock) = store();
    clock.advance(Duration::from_secs(100));
    planned(&store, &key(StateFilter::Open), &["search"]);
    store.merge_answer(&unit_key("search"), at(10), bringing(vec![row(1), row(2)], &[1], &[]));

    let held = store.statuses(&[pr(1), pr(2)]).1;
    let first = held[0].as_ref().expect("the brought status");
    assert_eq!(first.part.asked, at(10), "the unit's ask time");
    assert_eq!(first.part.under.via, Via::Listing);
    assert_eq!(first.landed, Some(at(100)), "when the listing brought it");
    assert_eq!(held[1], None, "the row it brought none for");
}

/// Regression (prl-row-status round b, correction a): a copy the merge guard finds behind the held
/// one (an older update time) brings an older status than the row shows: it is not kept.
#[test]
fn a_status_of_a_copy_that_lags_is_not_kept() {
    let (store, clock) = store();
    clock.advance(Duration::from_secs(100));
    planned(&store, &key(StateFilter::Open), &["rest", "search"]);
    store.merge_answer(&unit_key("rest"), at(10), full(vec![updated(row(1), 5)]));

    let lagging = bringing(vec![updated(row(1), 2)], &[1], &[]);
    store.merge_answer(&unit_key("search"), at(20), lagging);
    assert_eq!(store.statuses(&[pr(1)]).1, [None], "behind the held copy");
}

/// Regression (prl-row-status round b, point 9): a full unit asked earlier answered after a slim
/// one asked later at the same update time; its copy is refused by its ask order alone, and its
/// status was lost, so the approvals column stayed empty. The status still comes with that copy.
#[test]
fn a_status_comes_with_a_copy_another_unit_asked_later_keeps_out() {
    let (store, clock) = store();
    clock.advance(Duration::from_secs(100));
    planned(&store, &key(StateFilter::Open), &["slim", "full"]);
    store.merge_answer(&unit_key("slim"), at(20), full(vec![updated(row(1), 1)]));

    let ann = Reviewer {
        identity: UserIdentity {
            id: "ann".into(),
            display_name: "Ann".into(),
            login: None,
            avatar_url: None,
        },
        vote: ReviewVote::Approved,
        is_required: false,
        is_group: false,
    };
    let full_answer = bringing(vec![updated(row(1), 1)], &[1], std::slice::from_ref(&ann));
    store.merge_answer(&unit_key("full"), at(10), full_answer);
    assert_eq!(store.observation(&pr(1)).map(|seen| seen.asked), Some(at(20)), "the slim copy");
    let held = store.statuses(&[pr(1)]).1.remove(0);
    let row = store.row(&pr(1)).expect("listed");
    let columns = columns(&row, held.as_ref());
    assert_eq!(columns.reviewers, [ann], "the status's reviewers show");
}
