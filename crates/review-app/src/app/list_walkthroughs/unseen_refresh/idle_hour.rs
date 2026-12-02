//! An idle hour of the whole app (D26): a visible window nobody touches, on a GitHub connection
//! with 80 starred repositories under 10 owners, stays at or under the idle ceiling of 1,000 list
//! requests per connection and hour (ours), and the owner's own lists keep their interval until
//! the first away step.
//!
//! Counted from the host's log, not the lists' journal (which keeps its last 500 lines). Two
//! clocks run on real time and so count less in a simulated hour than in a real one: the request
//! gate, and the provider's cache of the owner's organizations (`REACH_TTL`, 600 s), so `GET
//! /user/orgs` goes out once here where a real hour sends it about six times.

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use review_store::AppSettings;

use super::super::super::ReviewApp;
use super::super::super::walkthrough::{app_with, saved_paths};
use super::super::frames::{frames_until, time};
use super::super::hosts::{GitHubListHost, START, World};
use super::Dates;
use cv_runtime::lists::policy::{LIST_INTERVAL, Schedule};
use cv_testkit::ScratchDir;

/// The simulated seconds a frame of the hour moves on by (ours): every time bound below is that
/// coarse.
const STEP: f64 = 1.0;
/// Tall enough that the Favorites lane (80 rows) and the connection card below it are on screen:
/// a card off screen leases nothing.
const WINDOW: [f32; 2] = [1440.0, 14_000.0];
const HOUR: f64 = 3_600.0;
/// The idle ceiling (ours, `Schedule::unseen().ceiling`).
const CEILING: usize = 1_000;
/// The first away step: 30 min without input (ours, `Schedule::unseen().away`).
const AWAY: f64 = 1_800.0;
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
    let builder = Harness::builder().with_size(WINDOW).with_step_dt(STEP as f32);
    let mut harness = app_with(builder, paths, cv_providers::create_provider);
    let log = host.script().log();
    let involved = |query: &str| query.contains("involves:@me");
    let is_involved =
        || log.entries().iter().any(|entry| entry.is(LISTS[0]) && involved(&entry.query));
    frames_until(&mut harness, "every list's first load", |_| {
        log.count(START, LISTS[1]) >= repositories.len() && is_involved()
    });
    assert_eq!(log.count(START, LISTS[1]), 80, "one listing per starred repository: {log}");
    assert_card_on_screen(&harness);

    log.enter("hour");
    let requests = || log.entries().len();
    let mut dates = Dates::new(&harness, requests());
    let start = time(&harness);
    dates.frames_until(&mut harness, requests, "an idle hour", |harness| {
        time(harness) >= start + HOUR
    });
    let counts = LISTS.map(|pattern| log.count("hour", pattern));
    let count: usize = counts.iter().sum();
    assert!(
        count <= CEILING,
        "{count} list requests in the idle hour, by kind {LISTS:?}: {counts:?}"
    );
    println!("idle hour: {count} list requests ({LISTS:?}: {counts:?})");

    // The owner's own search: the interval until the first away step, then the away step's.
    let asked: Vec<f64> = log
        .entries()
        .iter()
        .filter(|entry| entry.phase == "hour" && entry.is(LISTS[0]) && involved(&entry.query))
        .map(|entry| dates.at(entry.seq))
        .collect();
    let jitter = 1.0 + Schedule::unseen().interval_jitter;
    let interval = LIST_INTERVAL.as_secs_f64();
    let away = Schedule::unseen().away[0].interval.as_secs_f64();
    for pair in asked.windows(2) {
        let (from, to) = (pair[0], pair[1]);
        let gap = to - from;
        if to < AWAY {
            assert!((interval..interval * jitter + STEP).contains(&gap), "{gap} s: {asked:?}");
        } else if from >= AWAY {
            assert!((away..away * jitter + STEP).contains(&gap), "{gap} s: {asked:?}");
        }
    }
    assert!(asked.iter().any(|at| *at >= AWAY), "asked after the away step too: {asked:?}");
    assert_card_on_screen(&harness);
}

/// The connection's card (its status, "Scripted GitHub: …") is drawn inside the window, below
/// the Favorites lane: it leases its lists.
fn assert_card_on_screen(harness: &Harness<'_, ReviewApp>) {
    let card = harness.query_all_by_label_contains("Scripted GitHub: ").next();
    let top = card.map(|node| node.rect().min.y);
    assert!(top.is_some_and(|top| top < WINDOW[1]), "the card's top at {top:?}");
}
