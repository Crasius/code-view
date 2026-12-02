//! Leaving a list page asks nothing (review of prl-schedule, findings 1, 7 and 13): the lists a page
//! keeps stay leased in the frame the route changes, whatever changed it, so none of them counts as
//! newly leased in the next frame and reloads. Before, a route changed by the rail, the title bar's
//! search or the Settings shortcut (taken before the page runs, `App::prepare_page`) left the page
//! neither shown nor kept for one tick, and the next frame loaded every kept list whose answer was
//! older than 20 s. A row's click (taken after the tick) is the case that never had the gap.
//!
//! Each case, on the scripted GitLab host with a starred repository: the overview settles; at 60 s
//! on the frames' clock, or 25 s after the page settled where that is later (older than the 20 s
//! a lease that appears loads at, younger than the interval), the page is left; for the next 40 s,
//! never past the interval after time 0 (every listing was asked at or after it, so no kept list
//! is due before), the host gets no listing and the lists' journal no line; the next listing comes
//! at the interval. The quiet window is bounded by the schedule, not by how long a loaded machine
//! took to settle the page. Time moves with the frames (`FrameClock`); each frame of the last two
//! waits lets its loads land, so the listing is dated at the frame that sent it
//! (`walkthrough::frame_and_land`).
//! Two cases, the overview and a repository page, minimize the window after leaving: its frames
//! run `App::logic` alone, as eframe runs a minimized window, and the restore asks nothing either.

use egui::accesskit::Role;
use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

use super::super::ReviewApp;
use super::super::walkthrough::{has, pump, set_minimized, wait_idle, wait_until};
use super::frames::{STEP, app_on, frames_to, frames_until, time};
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

/// The overview left by the rail, then the window minimized for 20 s and restored: the hidden
/// window's passes run `App::logic` alone, which keeps the page's lists
/// (`list_pages::tick_while_hidden`), and the restore asks nothing. Without that keep the first
/// hidden tick ended the kept leases, and the restore leased them again as new and reloaded every
/// list older than 20 s.
#[test]
fn a_page_left_and_then_hidden_asks_nothing() {
    let host = GitLabListHost::start(World::generated(1, 1, 2));
    let scratch = ScratchDir::new("leaving-then-hidden");
    let harness = app_on(&host, &scratch, CONNECTION, &[STAR]);
    let page = Page { repository: STAR, listings: 3, kept: LISTINGS, hidden: true, slow: 0.0 };
    leaves_quietly(harness, &host, Leave::Rail, &page);
}

/// Regression (review of prl-schedule-followups' fix round, entry 6): the quiet window ran 40 s
/// from a leave 60 s after the page settled, so a page that took long to settle (frames stepped
/// while a loaded machine answered) reached the kept lists' scheduled load at 120 s plus its
/// jitter inside the window, and the walkthrough failed on a correct build. Here the page settles
/// 60 s of frames late, as such a machine's waits would: the leave comes about 90 s in, so the
/// schedule's bound (the interval) ends the quiet window before the fixed 40 s would, and leaving
/// still asks nothing.
#[test]
fn a_slow_start_still_leaves_quietly() {
    let host = GitLabListHost::start(World::generated(1, 1, 2));
    let scratch = ScratchDir::new("leaving-after-a-slow-start");
    let harness = app_on(&host, &scratch, CONNECTION, &[STAR]);
    let page = Page { repository: STAR, listings: 3, kept: LISTINGS, hidden: false, slow: 60.0 };
    leaves_quietly(harness, &host, Leave::Rail, &page);
}

/// The repository page's branch of the one deciding place (`list_pages::end_frame`): a repository
/// list page, opened at the start, left by the rail. Its repository is not starred, so no lane
/// keeps its listing in its stead: only the repository page's keep brings it again at the interval.
#[test]
fn leaving_a_repository_page_by_the_rail_asks_nothing() {
    let host = GitLabListHost::start(World::generated(1, 2, 2));
    let scratch = ScratchDir::new("leaving-a-repository-page");
    let mut harness = app_on(&host, &scratch, CONNECTION, &[STAR]);
    harness.state_mut().navigator.go(Route::RepositoryPullRequests {
        connection_id: CONNECTION.to_owned(),
        repository_key: OTHER.to_owned(),
    });
    let page = Page {
        repository: OTHER,
        listings: 1,
        kept: "/api/v4/projects/org-01%2Frepo-02/merge_requests",
        hidden: false,
        slow: 0.0,
    };
    leaves_quietly(harness, &host, Leave::Rail, &page);
}

/// Regression (review of prl-schedule's fix rounds, findings 1 and 11): the hidden window's keep of
/// a repository page (`list_pages::tick_while_hidden`) had no test. The repository page left by the
/// rail, then the window minimized: its keep alone holds the listing of the repository nobody
/// starred, so the restore asks nothing.
#[test]
fn a_repository_page_left_and_then_hidden_asks_nothing() {
    let host = GitLabListHost::start(World::generated(1, 2, 2));
    let scratch = ScratchDir::new("leaving-a-repository-page-then-hidden");
    let mut harness = app_on(&host, &scratch, CONNECTION, &[STAR]);
    harness.state_mut().navigator.go(Route::RepositoryPullRequests {
        connection_id: CONNECTION.to_owned(),
        repository_key: OTHER.to_owned(),
    });
    let page = Page {
        repository: OTHER,
        listings: 1,
        kept: "/api/v4/projects/org-01%2Frepo-02/merge_requests",
        hidden: true,
        slow: 0.0,
    };
    leaves_quietly(harness, &host, Leave::Rail, &page);
}

fn leaving_asks_nothing(leave: Leave, name: &str) {
    let host = GitLabListHost::start(World::generated(1, 1, 2));
    let scratch = ScratchDir::new(name);
    let harness = app_on(&host, &scratch, CONNECTION, &[STAR]);
    // The group, the user's lists, the star.
    let page = Page { repository: STAR, listings: 3, kept: LISTINGS, hidden: false, slow: 0.0 };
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
    /// The window is minimized for 20 s once the page was left, then restored.
    hidden: bool,
    /// Simulated seconds the page takes to settle beyond its own waits, as frames stepped while a
    /// loaded machine answers would add.
    slow: f64,
}

/// When the page is left, on the frames' clock, at the earliest.
const LEAVE_AT: f64 = 60.0;
/// The least age of the page's answers at the leave: past the 20 s a lease that appears loads at
/// (ours).
const LEAST_AGE_AT_LEAVE: f64 = 25.0;
/// How long the window is minimized after the leave in the hidden cases.
const HIDDEN_FOR: f64 = 20.0;
/// How long the quiet window after the leave lasts where the schedule leaves room.
const QUIET_FOR: f64 = 40.0;

/// The page shown settles on a row of its repository; at [`LEAVE_AT`] (or later, module doc) it is
/// left by `leave`, and nothing is asked until its kept listing comes at the interval.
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
    if page.slow > 0.0 {
        pump(&mut harness, page.slow);
    }
    // Every listing so far was asked and answered at or before this time, and at or after 0: none
    // is due again before the interval.
    let settled = time(&harness);
    let interval = LIST_INTERVAL.as_secs_f64();
    let longest = interval * (1.0 + Schedule::unseen().interval_jitter);

    log.enter("before");
    let leave_at = LEAVE_AT.max(settled + LEAST_AGE_AT_LEAVE);
    pump(&mut harness, leave_at - settled);
    assert_eq!(log.count("before", LISTINGS), 0, "inside the interval: {log}");
    let journal = journal_lines(&harness);

    log.enter("left");
    let left = time(&harness);
    let quiet_end = (left + QUIET_FOR).min(interval - STEP);
    let hidden = if page.hidden { HIDDEN_FOR } else { 0.0 };
    assert!(
        quiet_end - left >= hidden + 10.0,
        "the page settled at {settled} s, so the quiet window after the leave at {left} s ends \
         at {quiet_end} s, before the interval: too short to tell a reload on leaving apart"
    );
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
    if page.hidden {
        set_minimized(&mut harness, true);
        frames_to(&mut harness, left, HIDDEN_FOR);
        set_minimized(&mut harness, false);
    }
    frames_to(&mut harness, left, quiet_end - left);
    let how = format!("{leave:?}, hidden: {}", page.hidden);
    assert_eq!(log.count("left", LISTINGS), 0, "leaving asks nothing ({how}): {log}");
    assert_eq!(journal_lines(&harness), journal, "nor loads or holds anything ({how})");

    // The kept lists load at their interval, counted from their last ask: the page's own listing,
    // so a page that kept nothing after it was left fails here.
    let is_kept_load = |harness: &Harness<'_, ReviewApp>| {
        log.count("left", page.kept) > 0 || time(harness) >= settled + longest + STEP
    };
    let sent = frames_until(&mut harness, "the kept lists' load", is_kept_load);
    assert!(log.count("left", page.kept) > 0, "the page's kept list loads again: {log}");
    assert!(sent >= interval, "the next listing at {sent} s, before the interval: {log}");
    assert!(sent < settled + longest + STEP, "the next listing at {sent} s: {log}");
}

/// The lists' journal lines so far.
fn journal_lines(harness: &Harness<'_, ReviewApp>) -> Vec<String> {
    harness.state().services.lists.journal().map(str::to_owned).collect()
}
