//! An idle hour of the whole app (D26): a visible window nobody touches, on a GitHub connection
//! with 80 starred repositories under 10 owners, stays at or under the idle ceiling of 1,000 list
//! requests per connection and hour (ours), and the owner's own lists keep their interval until
//! the first away step.
//!
//! Counted from the host's log, not the lists' journal (which keeps its last 500 lines); every
//! request of the hour is a list request or one about the rows ([`ROWS`]), which the message
//! counts beside the ceiling's. Two
//! clocks run on real time and so count less in a simulated hour than in a real one: the request
//! gate, and the provider's cache of the owner's organizations (`REACH_TTL`, 600 s), so `GET
//! /user/orgs` goes out once here where a real hour sends it about six times.

use std::collections::BTreeMap;

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use review_store::AppSettings;

use super::super::super::ReviewApp;
use super::super::super::walkthrough::{app_with, saved_paths};
use super::super::frames::{frames_until, frames_until_at_rest, time};
use super::super::hosts::{GitHubListHost, START, World};
use super::Dates;
use cv_runtime::lists::policy::{LIST_INTERVAL, Schedule};
use cv_testkit::ScratchDir;

/// The simulated seconds a frame of the hour moves on by (ours): every time bound below is that
/// coarse. Each frame draws a window 14,000 points tall, so the test takes as long as the hour has
/// frames.
const STEP: f64 = 5.0;
/// The simulated seconds a frame of the first load moves on by (ours). The load takes as many
/// frames as its answers need, some dozens on a loaded machine, and has to end before the
/// interval ([`LIST_INTERVAL`]) makes its own first searches due again.
const LOAD_STEP: f32 = 1.0;
/// Tall enough that the Favorites lane (80 rows) and the connection card below it are on screen:
/// a card off screen leases nothing.
const WINDOW: [f32; 2] = [1440.0, 14_000.0];
const HOUR: f64 = 3_600.0;
/// The idle ceiling (ours, `Schedule::unseen().ceiling`).
const CEILING: usize = 1_000;
const CONNECTION: &str = "idle";

/// Every list request of the GitHub host: the searches, the repositories' pull requests, the user,
/// the organizations and the owners' kinds.
const LISTS: [&str; 6] = [
    "/api/graphql#search",
    "/api/v3/repos/*/pulls",
    "/api/v3/user",
    "/api/v3/user/orgs",
    "/api/v3/users/*",
    "/api/v3/organizations/*",
];

/// The other requests an idle hour may send, about the rows: their statuses, and the line counts
/// of rows a repository's listing brought (one `GET /repos/{o}/{r}/pulls/{n}` each; those of the
/// first load go out before the hour, so an hour of unchanged rows sends none).
const ROWS: [&str; 2] = ["/api/graphql#statuses", "/api/v3/repos/*/pulls/*"];
/// The status reads of an idle hour may not rise above the reading of the round that delivered the
/// search's statuses with its rows (ours: five runs of prl-row-status round b read 720 each).
const STATUS_READS: usize = 720;

#[test]
fn an_idle_hour_with_80_stars_and_10_owners_stays_under_the_ceiling() {
    let host = GitHubListHost::start(World::generated(10, 8, 1));
    let repositories = host.script().read(|world| world.repositories.clone());
    let scratch = ScratchDir::new("unseen-idle-hour");
    let paths = saved_paths(&scratch, &[host.connection(CONNECTION, "Scripted GitHub")]);
    let mut settings = AppSettings::default();
    for repository in &repositories {
        settings.favorites.toggle(CONNECTION, repository);
    }
    settings.save(&paths.settings_file()).expect("save the stars");
    let builder = Harness::builder().with_size(WINDOW).with_step_dt(LOAD_STEP);
    let mut harness = app_with(builder, paths, cv_providers::create_provider);
    let log = host.script().log();
    let involved = |query: &str| query.contains("involves:@me");
    let is_involved =
        || log.entries().iter().any(|entry| entry.is(LISTS[0]) && involved(&entry.query));
    frames_until(&mut harness, "every list's first load", |_| {
        log.count(START, LISTS[1]) >= repositories.len() && is_involved()
    });
    assert_eq!(log.count(START, LISTS[1]), 80, "one listing per starred repository: {log}");
    // The hour begins once every request of the first load is on the host's record: the rows'
    // statuses and line counts and the searches of the other lists follow the listings above by
    // a number of frames that depends on when each answer lands.
    let requests = || log.entries().len();
    frames_until_at_rest(&mut harness, "the first load at rest", requests);
    // Asserted at rest, not in the frame that sent the first loads: that frame was drawn before
    // them, and a card whose load has not started says nothing yet. Where the saved lists' read
    // outlasts the start (a loaded machine), that is the frame the wait above ends on.
    assert_card_on_screen(&harness);
    // At rest is no proof that nothing of the first load falls due later. The four lists' searches
    // and the 80 listings are pinned exactly. The line counts hold in every order of answers: no
    // row is read twice, so at most 80 reads. A search row brings its line counts as GitHub's
    // does, and a listing keeps them, so a starred row a search listed before its count's turn
    // is read not at all. What decides their number is the count reads' own pace: at most
    // `MAX_FAVORITES_RUNNING` (two) of them run at once, in the background class behind the
    // listings, so only the rows whose turn comes before the searches' counts landed are read.
    assert_eq!(log.count(START, LISTS[0]), 4, "the first load's searches: {log}");
    assert_eq!(log.count(START, LISTS[1]), 80, "the first load's listings: {log}");
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for entry in log.in_phase(START).into_iter().filter(|entry| entry.is(ROWS[1])) {
        *counts.entry(entry.path).or_default() += 1;
    }
    let is_each_row_once = counts.values().all(|count| *count == 1);
    assert!(counts.len() <= 80 && is_each_row_once, "the first load's line counts: {log}");

    log.enter("hour");
    let mut dates = Dates::new(&harness, requests());
    let end = time(&harness) + HOUR;
    let step = cv_testkit::step("framing through an idle hour");
    while time(&harness) < end {
        harness.input_mut().time = Some(time(&harness) + STEP);
        dates.frame(&mut harness, requests);
    }
    drop(step);
    let hour = log.in_phase("hour");
    let known = LISTS.iter().chain(&ROWS);
    let strays: Vec<_> =
        hour.iter().filter(|entry| !known.clone().any(|pattern| entry.is(pattern))).collect();
    assert!(strays.is_empty(), "requests of no known kind in the hour: {strays:?}");
    let counts = LISTS.map(|pattern| log.count("hour", pattern));
    let count: usize = counts.iter().sum();
    let rows = ROWS.map(|pattern| log.count("hour", pattern));
    let kinds = format!(
        "by kind {LISTS:?}: {counts:?}; about the rows {ROWS:?}: {rows:?}; {} in all",
        hour.len()
    );
    assert!(count <= CEILING, "{count} list requests in the idle hour, {kinds}");
    assert!(rows[0] <= STATUS_READS, "{} status reads in the idle hour, {kinds}", rows[0]);
    assert_eq!(rows[1], 0, "no line count in an hour of unchanged rows, {kinds}");
    println!("idle hour: {count} list requests, {kinds}");
    let first = (LISTS.map(|pattern| log.count(START, pattern)), ROWS.map(|p| log.count(START, p)));
    println!("first load: by kind {:?}; about the rows {:?}", first.0, first.1);
    // The hour reads 54 searches where it read 56 while the first load sent 80 line counts: that
    // load is at rest sooner, so the hour starts sooner and the sixth away-step ask of each of the
    // two own searches lands 35 s past its end (printed once by prl-units-tidy-fix4); none is
    // missing.

    // The owner's own search: the interval until the first away step, then the away step's.
    let asked: Vec<f64> = log
        .entries()
        .iter()
        .filter(|entry| entry.phase == "hour" && entry.is(LISTS[0]) && involved(&entry.query))
        .map(|entry| dates.at(entry.seq))
        .collect();
    let jitter = 1.0 + Schedule::unseen().interval_jitter;
    let interval = LIST_INTERVAL.as_secs_f64();
    let schedule = Schedule::unseen();
    let (away_after, away) =
        (schedule.away[0].after.as_secs_f64(), schedule.away[0].interval.as_secs_f64());
    for pair in asked.windows(2) {
        let (from, to) = (pair[0], pair[1]);
        let gap = to - from;
        if to < away_after {
            assert!((interval..interval * jitter + STEP).contains(&gap), "{gap} s: {asked:?}");
        } else if from >= away_after {
            assert!((away..away * jitter + STEP).contains(&gap), "{gap} s: {asked:?}");
        }
    }
    let late = asked.iter().any(|at| *at >= away_after);
    assert!(late, "asked after the away step too: {asked:?}");
    assert_card_on_screen(&harness);
}

/// The connection's card (its status, "Scripted GitHub: …") is drawn inside the window, below
/// the Favorites lane: it leases its lists.
fn assert_card_on_screen(harness: &Harness<'_, ReviewApp>) {
    let card = harness.query_all_by_label_contains("Scripted GitHub: ").next();
    let top = card.map(|node| node.rect().min.y);
    assert!(top.is_some_and(|top| top < WINDOW[1]), "the card's top at {top:?}");
}
