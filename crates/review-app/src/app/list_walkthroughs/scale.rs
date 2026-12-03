//! The lists' first load at scale (plan section 4.1, wave 5), in the whole app on the scripted
//! hosts: the owner's own rows show after one round trip, the owner and group units go out at most
//! three requests at a time and in the policy's order, and eighty starred repositories land inside
//! a frame budget of our own (a bench run by hand).
//!
//! "One round trip" is asserted on what the host answered before the own rows showed (the role
//! searches only, while the reach's first request is held) and on what the screen shows then,
//! never on a wall-clock duration. The answer order is proven by holds: a held path keeps its
//! answers until the test lets them go, one at a time (`Held::release_one`) or all at once. Under a
//! hold a load is in flight, so the waits here step frames and wait for a signal (the journal's
//! `bound-reached` line, the hold's count, rows on screen), never for the lists to be quiet; once
//! every hold is released, a count of requests is read after the background work ended.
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
use review_store::AppSettings;

use super::super::ReviewApp;
use super::super::walkthrough::{
    app_with, has, pump, saved_paths, settle_background, step, wait_until_unsettled,
};
use super::frames::{journal, label, rows, slot};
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
/// `GET /user/orgs`) and the owner units the reach finds. With the reach's first request held,
/// the owner's own rows and review requests show and the page says how many of its three sources
/// answered, while the host answered nothing but the role searches: the own rows need no other
/// round trip first. Then, with the owner searches held, three searches of ten owners each fly (in
/// the order of their unit ids) and the other two batches are held back at the bound; released,
/// the other two follow in that order and every owner's rows show.
#[test]
fn first_rows_show_after_one_round_trip_with_80_repositories() {
    let host = GitHubListHost::start(World::generated(OWNERS, 2, 4));
    // `GET /user` alone: a hold pattern matches the whole path.
    let reach = host.script().hold("/api/v3/user");
    let scratch = ScratchDir::new("scale-first-rows");
    let mut harness = host.harness(&scratch);
    let log = host.script().log();
    let last = "org-40/repo-02";
    // `involves:@me` lists both rows alone, and the review requests are a load of their own: the
    // chip is part of the signal, so the wait ends only once both role units answered. The hold's
    // count rises only once the host's answer reached the relay, so it is part of the signal too.
    wait_until_unsettled(&mut harness, "the own rows while the reach is held", |harness| {
        let rows = rows(harness);
        rows.contains(&(last.to_owned(), 1))
            && rows.contains(&(last.to_owned(), 4))
            && slot(harness).contains("Loading 2 of 3")
            && reach.waiting() == 1
    });
    assert!(has(&harness, &label("org-01/repo-01", 1)), "an own row on screen");
    assert!(has(&harness, &label("org-01/repo-01", 4)), "a review request on screen");
    assert_eq!(reach.waiting(), 1, "the reach's first request is held: {log}");
    assert!(slot(&harness).contains("Loading 2 of 3"), "the page's chip: {}", slot(&harness));
    assert!(log.with_query(SEARCH, "org:").is_empty(), "no owner search yet: {log}");
    // The two role searches; `involves:@me` lists 160 rows, so it walks two pages and reads the
    // first once more (`provider-github`, a walk of more than one page).
    let own: BTreeSet<String> =
        log.with_query(SEARCH, "@me").into_iter().map(|entry| entry.query).collect();
    assert_eq!(own.len(), 2, "the two role searches: {log}");
    // What the host saw before the rows showed: the role searches and the held `GET /user`, which
    // has no answer yet. A unit that asked anything first would show here, or wait behind the hold.
    let answered =
        log.entries().into_iter().all(|entry| entry.is(SEARCH) || entry.is("/api/v3/user"));
    assert!(answered, "only the role searches and the held reach: {log}");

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
    // The gate is open: a batch searched twice would be in the log once the work ended.
    settle_background(&mut harness);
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
    // Every group unit is unanswered and of one rank and lease: the policy's order is their unit
    // ids (`group:org-01` first).
    let first: BTreeSet<String> = held.iter().map(|entry| entry.path.clone()).collect();
    let by_id: BTreeSet<String> = (1..=IN_FLIGHT)
        .map(|group| format!("/api/v4/groups/org-{group:02}/merge_requests"))
        .collect();
    assert_eq!(first, by_id, "the first three groups by unit id: {log}");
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
    // The gate is open: a listing asked twice would be in the log once the work ended.
    settle_background(&mut harness);
    let listings = listed();
    let paths: BTreeSet<&str> = listings.iter().map(|entry| entry.path.as_str()).collect();
    assert_eq!((listings.len(), paths.len()), (6, 6), "each group listed once: {log}");
    assert_eq!(groups.most_waiting(), IN_FLIGHT, "never more than three at the host: {log}");
}

/// Frames timed in the held and the rest window of the bench: enough that their percentiles are
/// not one sample.
const BENCH_FRAMES: usize = 60;

/// One whole-app frame (`Harness::step`), timed in milliseconds.
fn timed_frame(harness: &mut Harness<'_, ReviewApp>) -> f32 {
    let frame = Instant::now();
    step(harness);
    frame.elapsed().as_secs_f32() * 1000.0
}

/// `frames` whole-app frames, each timed in milliseconds.
fn timed_frames(harness: &mut Harness<'_, ReviewApp>, frames: usize) -> Vec<f32> {
    (0..frames).map(|_| timed_frame(harness)).collect()
}

/// Where the lists' journal ends: its line count and last line. A load that ends writes one line
/// (the journal keeps its last lines only, so the count alone may stand still).
fn journal_end(harness: &Harness<'_, ReviewApp>) -> (usize, Option<String>) {
    let journal = harness.state().services.lists.journal();
    journal.fold((0, None), |(count, _), line| (count + 1, Some(line.to_owned())))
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
/// (`Harness::step`: UI and the lists' tick, no rendering) is timed in three windows: while the
/// listings are held (the empty cards, [`BENCH_FRAMES`]), from the release until the rows landed
/// (a frame merged rows when the lists' journal grew in it or in the frame before, since a load
/// journaled at one frame's end merges in the next frame's sync, or when the rows on screen
/// changed in it), and
/// at rest ([`BENCH_FRAMES`] once the background work ended untimed; a load that lands in it fails
/// the bench). The window is tall enough to lay every card out each frame, so a frame's own cost
/// is mostly that layout. Besides each window's percentiles it prints three numbers: how many
/// frames merged rows (and of them, how many grew the journal), the worst of them, and what that worst frame adds to the median frame at
/// rest. Without a frame that merged rows it fails. Our bound, asserted only in a build without
/// debug assertions: the worst adds at most `BUDGET_165_HZ_MS`. A debug build prints the numbers.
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
    let (mut landing, mut merging) = (Vec::new(), Vec::new());
    // A landing journaled at the end of one frame's tick merges its rows in the next frame's sync:
    // a frame counts as merging when the journal grew in it or in the frame before, or when the
    // rows on screen changed in it. `journaled` counts the frames whose own tick grew the journal.
    let (mut grew_before, mut journaled) = (false, 0);
    while !has(&harness, landed) {
        assert!(started.elapsed() < cv_testkit::WAIT_LIMIT, "the 80 rows never landed");
        let (before, shown) = (journal_end(&harness), rows(&harness).len());
        let frame = timed_frame(&mut harness);
        landing.push(frame);
        let grew = journal_end(&harness) != before;
        journaled += usize::from(grew);
        if grew || grew_before || rows(&harness).len() != shown {
            merging.push(frame);
        }
        grew_before = grew;
    }
    // The rows' checks and the overview's own loads still land after the header counts 80.
    settle_background(&mut harness);
    let at_rest = journal_end(&harness);
    let rest = timed_frames(&mut harness, BENCH_FRAMES);
    assert!(journal_end(&harness) == at_rest, "a load landed in the rest window");
    let build = if cfg!(debug_assertions) { "debug" } else { "release" };
    println!("80 favorites land ({build} build)");
    for (window, frames) in [("held", &held), ("landing", &landing), ("rest", &rest)] {
        println!("{}", describe(window, frames));
    }
    let worst = merging.iter().copied().fold(0.0, f32::max);
    let added = worst - Percentiles::of(rest).p50;
    println!(
        "{} frames merged rows ({journaled} grew the journal), the worst {worst:.2} ms, \
         {added:.2} ms over the median at rest",
        merging.len()
    );
    assert!(!merging.is_empty(), "no frame merged rows");
    if !cfg!(debug_assertions) {
        assert!(added <= BUDGET_165_HZ_MS, "the landing adds {added:.2} ms, over our budget");
    }
}
