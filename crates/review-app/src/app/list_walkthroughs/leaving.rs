//! Leaving a list page asks nothing (review of prl-schedule, findings 1, 7 and 13): the lists a page
//! keeps stay leased in the frame the route changes, whatever changed it, so none of them counts as
//! newly leased in the next frame and reloads. Before, a route changed by the rail, the title bar's
//! search or the Settings shortcut (taken before the page runs, `App::prepare_page`) left the page
//! neither shown nor kept for one tick, and the next frame loaded every kept list whose answer was
//! older than 20 s. A row's click (taken after the tick) is the case that never had the gap.
//!
//! Each case, on the scripted GitLab host with a starred repository: the overview settles; 60 s
//! later (older than the 20 s a lease that appears loads at, younger than the interval) the page
//! is left; for the next 40 s the host gets no listing and the lists' journal no line; the next
//! listing comes at the interval. Time moves with the frames (`FrameClock`); each frame of the last
//! wait lets its loads land, so the listing is dated at the frame that sent it.

use std::time::Instant;

use egui::accesskit::Role;
use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use review_store::AppSettings;

use super::super::ReviewApp;
use super::super::walkthrough::{app_with, has, pump, saved_paths, wait_idle, wait_until};
use super::hosts::{GitLabListHost, START, World};
use cv_lists::pull_request_list::LIST_INTERVAL;
use cv_runtime::lists::policy::Schedule;
use cv_runtime::route::Route;
use cv_shell::attention::Attention;
use cv_testkit::{Clicks, ScratchDir};

/// Every listing: the group's, the user's own and the starred repository's.
const LISTINGS: &str = "*/merge_requests";
const CONNECTION: &str = "gitlab";
const STAR: &str = "org-01/repo-01";
/// A repository nobody starred.
const OTHER: &str = "org-01/repo-02";
/// The simulated seconds one frame moves egui's clock on by.
const STEP: f64 = 0.25;

/// How the overview is left.
#[derive(Clone, Copy, Debug)]
enum Leave {
    /// The rail's Settings entry.
    Rail,
    /// A pull request picked in the title bar's search.
    Search,
    /// The Settings shortcut (Ctrl+Comma).
    Shortcut,
    /// A row's click.
    Row,
}

#[test]
fn leaving_by_the_rail_asks_nothing() {
    leaving_asks_nothing(Leave::Rail, "leaving-by-the-rail");
}

#[test]
fn leaving_by_the_title_bars_search_asks_nothing() {
    leaving_asks_nothing(Leave::Search, "leaving-by-the-search");
}

#[test]
fn leaving_by_the_settings_shortcut_asks_nothing() {
    leaving_asks_nothing(Leave::Shortcut, "leaving-by-the-shortcut");
}

#[test]
fn leaving_by_a_rows_click_asks_nothing() {
    leaving_asks_nothing(Leave::Row, "leaving-by-a-row");
}

/// The repository page's branch of the one deciding place (`list_pages::end_frame`): a repository
/// list page, opened at the start, left by the rail. Its repository is not starred, so no lane
/// keeps its listing in its stead: only the repository page's keep brings it again at the interval.
#[test]
fn leaving_a_repository_page_by_the_rail_asks_nothing() {
    let host = GitLabListHost::start(World::generated(1, 2, 2));
    let scratch = ScratchDir::new("leaving-a-repository-page");
    let mut harness = app_on(&host, &scratch);
    harness.state_mut().navigator.go(Route::RepositoryPullRequests {
        connection_id: CONNECTION.to_owned(),
        repository_key: OTHER.to_owned(),
    });
    let page = Page {
        repository: OTHER,
        listings: 1,
        kept: "/api/v4/projects/org-01%2Frepo-02/merge_requests",
    };
    leaves_quietly(harness, &host, Leave::Rail, &page);
}

fn leaving_asks_nothing(leave: Leave, name: &str) {
    let host = GitLabListHost::start(World::generated(1, 1, 2));
    let scratch = ScratchDir::new(name);
    let harness = app_on(&host, &scratch);
    // The group, the user's lists, the star.
    let page = Page { repository: STAR, listings: 3, kept: LISTINGS };
    leaves_quietly(harness, &host, leave, &page);
}

/// The page a case leaves.
struct Page<'a> {
    /// The repository of the row the page settles on.
    repository: &'a str,
    /// How many listings the page asks at least before it settles.
    listings: usize,
    /// The listings that must come again at the interval after the page was left.
    kept: &'a str,
}

/// The page shown settles on a row of its repository; 60 s later it is left by `leave`, and nothing
/// is asked until its kept listing comes at the interval.
fn leaves_quietly(
    mut harness: Harness<'static, ReviewApp>,
    host: &GitLabListHost,
    leave: Leave,
    page: &Page<'_>,
) {
    // A hover or a click after a while would be a return (`cv_shell::attention`); none here.
    harness.state_mut().attention = Attention::without_pauses();
    let (number, title) = host.script().read(|world| {
        let row = world.rows.iter().find(|row| row.summary.repository_key == page.repository);
        let row = row.expect("a row of the repository");
        (row.summary.number, row.summary.title.clone())
    });
    let row = format!("{number} {title}");
    wait_until(&mut harness, "the page's rows", |harness| has(harness, &row));
    wait_idle(&mut harness);
    let shown = harness.state().route.clone();
    let log = host.script().log();
    assert!(log.count(START, LISTINGS) >= page.listings, "the page's listings: {log}");
    // Every listing so far was asked at or before this time, and at or after 0.
    let settled = time(&harness);

    log.enter("before");
    pump(&mut harness, 60.0);
    assert_eq!(log.count("before", LISTINGS), 0, "inside the interval: {log}");
    let journal = journal_lines(&harness);

    log.enter("left");
    let left = time(&harness);
    match leave {
        Leave::Rail => {
            let rail = harness.get_by_role_and_label(Role::Button, "Settings and connections");
            harness.click_at(rail.rect());
        }
        Leave::Search => {
            harness.key_press_modifiers(Modifiers::COMMAND, Key::K);
            harness.event(egui::Event::Text(title.clone()));
            // The search's result names the pull request by its reference; Enter opens the first.
            let result = format!("!{number} {title}");
            wait_until(&mut harness, "the search's result", |harness| has(harness, &result));
            harness.key_press(Key::Enter);
        }
        Leave::Shortcut => harness.key_press_modifiers(Modifiers::COMMAND, Key::Comma),
        Leave::Row => {
            let rect = harness.query_all_by_label_contains(&row).next().expect("the row").rect();
            harness.click_at(rect);
        }
    }
    let is_left = |harness: &Harness<'_, ReviewApp>| harness.state().route != shown;
    frames_until(&mut harness, "the page left", is_left);
    frames_to(&mut harness, left, 40.0);
    assert_eq!(log.count("left", LISTINGS), 0, "leaving asks nothing ({leave:?}): {log}");
    assert_eq!(journal_lines(&harness), journal, "nor loads or holds anything ({leave:?})");

    // The kept lists load at their interval, counted from their last ask: the page's own listing,
    // so a page that kept nothing after it was left fails here.
    let interval = LIST_INTERVAL.as_secs_f64();
    let longest = interval * (1.0 + Schedule::unseen().interval_jitter);
    let is_kept_load = |harness: &Harness<'_, ReviewApp>| {
        log.count("left", page.kept) > 0 || time(harness) >= settled + longest + STEP
    };
    let sent = frames_until(&mut harness, "the kept lists' load", is_kept_load);
    assert!(log.count("left", page.kept) > 0, "the page's kept list loads again: {log}");
    assert!(sent >= interval, "the next listing at {sent} s, before the interval: {log}");
    assert!(sent < settled + longest + STEP, "the next listing at {sent} s: {log}");
}

/// The app on `host` with [`STAR`] starred.
fn app_on(host: &GitLabListHost, scratch: &ScratchDir) -> Harness<'static, ReviewApp> {
    let paths = saved_paths(scratch, &[host.connection(CONNECTION, "Scripted GitLab")]);
    let mut settings = AppSettings::default();
    settings.favorites.toggle(CONNECTION, STAR);
    settings.save(&paths.settings_file()).expect("save the star");
    let builder = Harness::builder().with_size([1440.0, 900.0]).with_step_dt(STEP as f32);
    app_with(builder, paths, cv_providers::create_provider)
}

/// egui's clock, which list code runs on (`FrameClock`).
fn time(harness: &Harness<'_, ReviewApp>) -> f64 {
    harness.ctx.input(|input| input.time)
}

/// The lists' journal lines so far.
fn journal_lines(harness: &Harness<'_, ReviewApp>) -> Vec<String> {
    harness.state().services.lists.journal().map(str::to_owned).collect()
}

/// One frame, then real time until every load it started landed: a load is dated at the frame
/// that sent it.
fn frame(harness: &mut Harness<'_, ReviewApp>) {
    harness.step();
    cv_testkit::poll_until("the loads of the frame to land", || {
        harness.state().services.lists.quiet()
    });
}

/// [`frame`]s until `is_done` holds; the time of the frame it held at.
fn frames_until(
    harness: &mut Harness<'_, ReviewApp>,
    what: &str,
    is_done: impl Fn(&Harness<'_, ReviewApp>) -> bool,
) -> f64 {
    let _step = cv_testkit::step(format!("framing until {what}"));
    let started = Instant::now();
    while !is_done(harness) {
        assert!(started.elapsed() < cv_testkit::WAIT_LIMIT, "timed out waiting for {what}");
        frame(harness);
    }
    time(harness)
}

/// [`frame`]s until `seconds` after `since` on egui's clock.
fn frames_to(harness: &mut Harness<'_, ReviewApp>, since: f64, seconds: f64) {
    while time(harness) < since + seconds {
        frame(harness);
    }
}
