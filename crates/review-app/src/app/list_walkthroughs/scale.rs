//! The lists' first load at scale (plan section 4.1, wave 5), in the whole app on the scripted
//! hosts: the owner's own rows show after one round trip, the owner and group units go out at most
//! three requests at a time and in the policy's order, and eighty starred repositories land inside
//! a frame budget of our own (a bench run by hand).
//!
//! "One round trip" is asserted on the host's ordered log and on what the screen shows while a
//! later request is still held, never on a wall-clock duration. The answer order is proven by
//! holds: a held path keeps its answers until the test lets them go, one at a time
//! (`Held::release_one`) or all at once. Under a hold a load is in flight, so the waits here step
//! frames and wait for a signal (the journal's `bound-reached` line, the hold's count, rows on
//! screen), never for the lists to be quiet.
//!
//! The policy's order (`cv_runtime::lists::policy`, `Candidate::order`): class, then rank (the
//! owner's own units first), then the oldest answer, the time the unit became due, the unit id.
//! On a first load every owner unit is unanswered and found by the same reach answer, so the
//! owners go out by their unit id, ten to a search (`SEARCH_BATCH`, `provider-github`), three
//! searches at a time (`REQUESTS_IN_FLIGHT`, `policy/cross.rs`; both ours).

use std::collections::BTreeSet;
use std::time::Instant;

use cv_base::frame::{BUDGET_165_HZ_MS, Percentiles};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use review_store::AppSettings;

use super::super::ReviewApp;
use super::super::walkthrough::{app_with, has, pump, saved_paths, step, wait_until_unsettled};
use super::hosts::{GitHubListHost, GitLabListHost, World};
use cv_testkit::ScratchDir;

/// A GitHub owner search ("org:" or "user:" qualifiers), told apart from the role searches by
/// its query only.
const SEARCH: &str = "/api/graphql#search";
/// The organizations of the first-load scenario: with the signed-in user's own unit, five batches
/// of ten, two more than the bound lets fly.
const OWNERS: usize = 40;
/// Owner units one search carries (`SEARCH_BATCH`, ours).
const BATCH: usize = 10;
/// Owner, group and project requests of one connection in flight at most (`REQUESTS_IN_FLIGHT`,
/// ours).
const IN_FLIGHT: usize = 3;
/// The request gate's slots per host and API (ours, `review_core::http`): what a hold of one path
/// can hold at most at once.
const GATE_SLOTS: usize = 6;

/// The label of row `number` of `repository` as a list draws it.
pub(super) fn label(repository: &str, number: u64) -> String {
    format!("{number} Change {number} of {repository}")
}

/// The lists' journal in memory, one line each, for a wait's signal and a failure's message.
pub(super) fn journal(harness: &Harness<'_, ReviewApp>) -> String {
    let lines: Vec<&str> = harness.state().services.lists.journal().collect();
    lines.join("\n")
}

/// The page slot's text ("Pull requests: Loading 2 of 3"), empty when none shows.
pub(super) fn slot(harness: &Harness<'_, ReviewApp>) -> String {
    let node = harness.query_all_by_label_contains("Pull requests: ").next();
    let node = node.map(|node| node.accesskit_node());
    node.and_then(|node| node.label().or_else(|| node.value())).unwrap_or_default()
}

/// The overview's rows as `(repository, number)`, whatever is on screen.
pub(super) fn rows(harness: &Harness<'_, ReviewApp>) -> BTreeSet<(String, u64)> {
    let rows = harness.state().my_pull_requests.rows_for_test().into_iter();
    rows.map(|row| (row.repository_key, row.number)).collect()
}

/// The owners an owner search names, in its order.
fn owners_of(query: &str) -> Vec<String> {
    let terms = query.split_whitespace();
    let owners = terms.filter_map(|term| term.strip_prefix("org:").or(term.strip_prefix("user:")));
    owners.map(str::to_owned).collect()
}

/// The owners `org-{first}` to `org-{first + count - 1}`, as the world names them.
fn owner_range(first: usize, count: usize) -> Vec<String> {
    (first..first + count).map(|index| format!("org-{index:02}")).collect()
}

/// Whether every row only an owner search brings (number 2, by Grace, asking Alan) of every
/// repository of `owners` is in the overview. The signed-in user owns no repository of the world.
fn shows_owners(rows: &BTreeSet<(String, u64)>, owners: &[String]) -> bool {
    owners.iter().filter(|owner| owner.starts_with("org-")).all(|owner| {
        ["repo-01", "repo-02"]
            .iter()
            .all(|repository| rows.contains(&(format!("{owner}/{repository}"), 2)))
    })
}

/// 80 repositories under 40 owners on GitHub, four pull requests each: Ada wrote number 1 and is
/// asked to review number 4. "All" is the two role searches, the reach (`GET /user`, then
/// `GET /user/orgs`) and the owner units the reach finds. With the reach's second request held,
/// the owner's own rows and review requests show and the page says how many of its three sources
/// answered, and no owner search went out. Then, with the owner searches held, three searches of
/// ten owners each fly (in the order of their unit ids) and the other two batches are held back at
/// the bound; released, the other two follow in that order and every owner's rows show.
#[test]
fn first_rows_show_after_one_round_trip_with_80_repositories() {
    let host = GitHubListHost::start(World::generated(OWNERS, 2, 4));
    let reach = host.script().hold("/api/v3/user/orgs");
    let scratch = ScratchDir::new("scale-first-rows");
    let mut harness = host.harness(&scratch);
    let log = host.script().log();
    let last = "org-40/repo-02";
    // `involves:@me` lists both rows alone, and the review requests are a load of their own: the
    // chip is part of the signal, so the wait ends only once both role units answered.
    wait_until_unsettled(&mut harness, "the own rows while the reach is held", |harness| {
        let rows = rows(harness);
        rows.contains(&(last.to_owned(), 1))
            && rows.contains(&(last.to_owned(), 4))
            && slot(harness).contains("Loading 2 of 3")
    });
    assert!(has(&harness, &label("org-01/repo-01", 1)), "an own row on screen");
    assert!(has(&harness, &label("org-01/repo-01", 4)), "a review request on screen");
    assert_eq!(reach.waiting(), 1, "the reach's organizations are held: {log}");
    assert!(slot(&harness).contains("Loading 2 of 3"), "the page's chip: {}", slot(&harness));
    assert!(log.with_query(SEARCH, "org:").is_empty(), "no owner search yet: {log}");
    // The two role searches; `involves:@me` lists 160 rows, so it walks two pages and reads the
    // first once more (`provider-github`, a walk of more than one page).
    let own: BTreeSet<String> =
        log.with_query(SEARCH, "@me").into_iter().map(|entry| entry.query).collect();
    assert_eq!(own.len(), 2, "the two role searches: {log}");

    log.enter("owners");
    reach.release();
    drop(reach);
    // The hold sees the request line only, so it also holds the rows' checks (`#statuses`, the
    // same path): the signal is the log's owner searches, never the hold's count alone.
    let searches = host.script().hold("/api/graphql");
    let owner_searches = || log.with_query(SEARCH, "org:");
    wait_until_unsettled(
        &mut harness,
        "three owner searches held, the rest at the bound",
        |harness| {
            journal(harness).contains("held:bound-reached")
                && owner_searches().len() == IN_FLIGHT
                && searches.waiting() >= IN_FLIGHT
        },
    );
    // The bound holds: more frames while the three are held send no fourth.
    pump(&mut harness, 2.0);
    // The owner units by unit id: the signed-in user's own (`user:ada`) sorts before the 40
    // organizations, so five batches, the last of one owner.
    let units: Vec<String> =
        std::iter::once("ada".to_owned()).chain(owner_range(1, OWNERS)).collect();
    let batches: Vec<Vec<String>> = units.chunks(BATCH).map(<[String]>::to_vec).collect();
    let mut held: Vec<Vec<String>> =
        owner_searches().iter().map(|entry| owners_of(&entry.query)).collect();
    assert_eq!(held.len(), IN_FLIGHT, "three owner searches: {log}\n{}", journal(&harness));
    held.sort();
    // The owners' kinds (`GET /users/{owner}`) are looked up before their searches; their count is
    // not pinned (handover: the lookups are to go).
    assert_eq!(held, batches[..IN_FLIGHT], "batches of ten by unit id: {log}");
    let shown = |harness: &Harness<'_, ReviewApp>| {
        let rows = rows(harness);
        batches.iter().filter(|batch| shows_owners(&rows, batch)).count()
    };
    assert_eq!(shown(&harness), 0, "no owner's rows before an owner search answered");

    // Released: the other two batches follow, in unit order, and every owner's rows show.
    searches.release();
    wait_until_unsettled(&mut harness, "every batch's rows", |harness| {
        shown(harness) == batches.len()
    });
    let mut sent: Vec<Vec<String>> =
        owner_searches().iter().map(|entry| owners_of(&entry.query)).collect();
    assert_eq!(sent.len(), batches.len(), "one search a batch: {log}");
    // The last two go out in the same moment, so their order at the host is not pinned.
    sent[IN_FLIGHT..].sort();
    assert_eq!(sent[IN_FLIGHT..], batches[IN_FLIGHT..], "the other two batches: {log}");
}

/// A GitLab connection that names six groups: "All" is a listing per group and the owner's two
/// own listings inside the groups. Three group listings go out together and wait at the host, the
/// other three are held back at the bound (the journal's `bound-reached`); each listing asks the
/// most recently updated merge requests first. The owner's own rows show meanwhile; released, the
/// other groups follow and every group's rows show, each group listed once.
#[test]
fn gitlab_groups_load_at_the_same_time_and_by_last_update() {
    let host = GitLabListHost::start(World::generated(6, 1, 2));
    let groups = host.script().hold("/api/v4/groups/*");
    let scratch = ScratchDir::new("scale-gitlab-groups");
    let mut harness = host.harness(&scratch);
    let log = host.script().log();
    wait_until_unsettled(
        &mut harness,
        "three group listings held, the rest at the bound",
        |harness| journal(harness).contains("held:bound-reached") && groups.waiting() == IN_FLIGHT,
    );
    let listed = || {
        let entries = log.entries().into_iter();
        entries.filter(|entry| entry.is("/api/v4/groups/*/merge_requests")).collect::<Vec<_>>()
    };
    let held = listed();
    assert_eq!(held.len(), IN_FLIGHT, "three group listings at the same time: {log}");
    for entry in &held {
        let by_update =
            entry.query.contains("order_by=updated_at") && entry.query.contains("sort=desc");
        assert!(by_update, "newest update first: {entry}");
    }
    wait_until_unsettled(
        &mut harness,
        "the owner's own rows while the groups are held",
        |harness| rows(harness).contains(&("org-06/repo-01".to_owned(), 1)),
    );
    assert!(
        (1..=6).all(|group| !rows(&harness).contains(&(format!("org-{group:02}/repo-01"), 2))),
        "no group's rows yet"
    );

    groups.release();
    wait_until_unsettled(&mut harness, "every group's rows", |harness| {
        let rows = rows(harness);
        (1..=6).all(|group| rows.contains(&(format!("org-{group:02}/repo-01"), 2)))
    });
    let listings = listed();
    let paths: BTreeSet<&str> = listings.iter().map(|entry| entry.path.as_str()).collect();
    assert_eq!((listings.len(), paths.len()), (6, 6), "each group listed once: {log}");
    assert_eq!(groups.most_waiting(), IN_FLIGHT, "never more than three at the host: {log}");
}

/// Frames timed in each window of the bench: enough that its percentiles are not one sample.
const BENCH_FRAMES: usize = 60;

/// `frames` whole-app frames (`Harness::step`), each timed in milliseconds.
fn timed_frames(harness: &mut Harness<'_, ReviewApp>, frames: usize) -> Vec<f32> {
    (0..frames)
        .map(|_| {
            let frame = Instant::now();
            step(harness);
            frame.elapsed().as_secs_f32() * 1000.0
        })
        .collect()
}

/// One window's percentiles and maximum, as the bench prints them.
fn describe(window: &str, frames: &[f32]) -> String {
    let measured = Percentiles::of(frames.iter().copied());
    let max = frames.iter().copied().fold(0.0, f32::max);
    format!(
        "{window}: {} frames, p50 {:.2} ms, p95 {:.2} ms, p99 {:.2} ms, max {:.2} ms",
        frames.len(),
        measured.p50,
        measured.p95,
        measured.p99,
        max
    )
}

/// The frame cost of 80 starred repositories landing at once. A whole-app frame
/// (`Harness::step`: UI and the lists' tick, no rendering) is timed in three windows of at least
/// [`BENCH_FRAMES`] each: while the listings are held (the empty cards), from the release until
/// the rows landed, and after (the 80 rows at rest). The window is tall enough to lay every card
/// out each frame, so a frame's own cost is mostly that layout; what the landing adds is the
/// landing window's p95 over the rest window's. Our bound, asserted only in a build without debug
/// assertions: that difference stays within `BUDGET_165_HZ_MS`. A debug build prints the numbers.
#[test]
#[ignore = "bench: run by hand"]
fn frame_budget_eighty_favorites_land() {
    const CONNECTION: &str = "bench";
    let host = GitHubListHost::start(World::generated(10, 8, 1));
    let repositories = host.script().read(|world| world.repositories.clone());
    let scratch = ScratchDir::new("scale-frame-budget");
    let paths = saved_paths(&scratch, &[host.connection(CONNECTION, "Scripted GitHub")]);
    let mut settings = AppSettings::default();
    for repository in &repositories {
        settings.favorites.toggle(CONNECTION, repository);
    }
    settings.save(&paths.settings_file()).expect("save the stars");
    let listings = host.script().hold("/api/v3/repos/*");
    // Tall enough that every starred repository's card is on screen: a card off screen leases
    // nothing.
    let builder = Harness::builder().with_size([1440.0, 14_000.0]).with_step_dt(0.25);
    let mut harness = app_with(builder, paths, cv_providers::create_provider);
    wait_until_unsettled(&mut harness, "the gate's slots held", |_| {
        listings.waiting() == GATE_SLOTS
    });

    let held = timed_frames(&mut harness, BENCH_FRAMES);

    listings.release();
    let landed = "Favorites (80 repositories), 80 pull requests";
    let started = Instant::now();
    let mut landing = Vec::new();
    while landing.len() < BENCH_FRAMES || !has(&harness, landed) {
        assert!(started.elapsed() < cv_testkit::WAIT_LIMIT, "the 80 rows never landed");
        landing.extend(timed_frames(&mut harness, 1));
    }
    let rest = timed_frames(&mut harness, BENCH_FRAMES);
    let build = if cfg!(debug_assertions) { "debug" } else { "release" };
    println!("80 favorites land ({build} build)");
    for (window, frames) in [("held", &held), ("landing", &landing), ("rest", &rest)] {
        println!("{}", describe(window, frames));
    }
    let added = Percentiles::of(landing.iter().copied()).p95 - Percentiles::of(rest).p95;
    println!("the landing adds {added:.2} ms to the p95 at rest");
    if !cfg!(debug_assertions) {
        assert!(added <= BUDGET_165_HZ_MS, "the landing adds {added:.2} ms, over our budget");
    }
}
