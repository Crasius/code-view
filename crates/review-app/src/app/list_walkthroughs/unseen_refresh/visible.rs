//! A visible window keeps its lists current, focused or not (D10): an unfocused window refreshes
//! at the interval, the overview kept behind a pull request page loads at its interval so Back
//! shows current rows without a request (D22), and one held connection leaves the other's lists
//! refreshing.

use super::super::super::walkthrough::{has, land, set_focus, step, wait_until};
use super::super::frames::{STEP, app_on, frames_to, frames_until, time};
use super::super::hosts::{GitLabListHost, START, World};
use super::{GITLAB_LISTINGS, each_once, gitlab_units, journal, label, listings, slot, started};
use cv_runtime::lists::policy::{LIST_INTERVAL, Schedule};
use cv_runtime::route::{PullRequestKey, Route};
use cv_testkit::{ScratchDir, samples};

/// The group listing of the overview.
const GROUP_LISTING: &str = "/api/v4/groups/*/merge_requests";

/// The interval and the longest it stretches to by its jitter, in seconds.
fn interval() -> (f64, f64) {
    let interval = LIST_INTERVAL.as_secs_f64();
    (interval, interval * (1.0 + Schedule::unseen().interval_jitter))
}

/// The window loses the focus and stays visible: each unit of the overview is listed once a
/// cycle, the group listing again at the interval (+ its jitter) after the ask before, and the
/// slot says the rows were checked just now once that answer landed.
#[test]
fn an_unfocused_visible_window_refreshes_at_its_interval() {
    let host = GitLabListHost::start(World::generated(1, 1, 3));
    let scratch = ScratchDir::new("unseen-unfocused");
    let mut harness = app_on(&host, &scratch, "unfocused", &[]);
    let row = host.script().read(|world| label(world, "org-01/repo-01", 3));
    let log = host.script().log();
    let units = gitlab_units(1, 0);
    wait_until(&mut harness, "the first rows", |harness| has(harness, &row));
    let shown = frames_until(&mut harness, "every unit's first listing", |_| {
        listings(&host, START).len() >= units
    });
    assert!(each_once(&listings(&host, START), units), "{log}");

    set_focus(&mut harness, false);
    log.enter("unfocused");
    let (interval, longest) = interval();
    // Each unit was asked at egui time zero or later and by `shown`: none before the interval
    // after zero, each once by the longest interval after `shown`.
    let refreshed = frames_until(&mut harness, "the group's refresh", |_| {
        log.count("unfocused", GROUP_LISTING) >= 1
    });
    assert!(refreshed >= interval, "nothing within the interval, refreshed at {refreshed}: {log}");
    frames_to(&mut harness, shown, longest + STEP);
    let cycle = listings(&host, "unfocused");
    assert!(each_once(&cycle, units), "each unit once a cycle: {cycle:?}\n{log}");

    // The next refresh, measured from the frame that sent the one before.
    let before = frames_until(&mut harness, "the group's next refresh", |_| {
        log.count("unfocused", GROUP_LISTING) >= 2
    });
    let gap = before - refreshed;
    assert!(
        (interval..longest + STEP).contains(&gap),
        "refreshed {gap} s after the ask before: {log}"
    );
    // The frame that sent it drew the age of the answer before. The slot speaks of the oldest
    // answer, and each unit has a jitter of its own: it is new once every unit was asked again.
    let aged = slot(&harness);
    assert!(aged.starts_with("Pull requests: Checked ") && !aged.ends_with("just now"), "{aged}");
    frames_until(&mut harness, "every unit's next refresh", |_| {
        listings(&host, "unfocused").values().all(|count| *count >= 2)
    });
    land(&harness);
    step(&mut harness);
    assert_eq!(slot(&harness), "Pull requests: Checked just now");
    assert!(has(&harness, &row), "the rows stay");
}

/// A row is added on the host while a pull request page shows. The overview kept behind the page
/// loads it at its interval; Back shows the new row in its first frame, and the "back" phase sends
/// no list request. The added row is one the page does not read: the page's own detail read feeds
/// the lists (`Lists::learn_detail`), so a change to the opened row would not need the interval.
#[test]
fn back_from_a_pull_request_shows_current_rows_and_sends_nothing() {
    let host = GitLabListHost::start(World::generated(1, 2, 3));
    let scratch = ScratchDir::new("unseen-back");
    let mut harness = app_on(&host, &scratch, "back", &[]);
    let row = host.script().read(|world| label(world, "org-01/repo-01", 2));
    let log = host.script().log();
    let units = gitlab_units(1, 0);
    wait_until(&mut harness, "the open rows", |harness| has(harness, &row));
    let shown = frames_until(&mut harness, "every unit's first listing", |_| {
        listings(&host, START).len() >= units
    });

    log.enter("page");
    let opened = PullRequestKey {
        connection_id: "back".to_owned(),
        repository_key: "org-01/repo-01".to_owned(),
        number: 2,
    };
    harness.state_mut().navigator.go(Route::PullRequest(opened));
    frames_until(&mut harness, "the page's detail", |_| {
        log.count("page", "/api/v4/projects/*/merge_requests/2") >= 1
    });
    host.script().change(|world| world.add(samples::summary("org-01/repo-02", 4)));
    let added = host.script().read(|world| label(world, "org-01/repo-02", 4));
    log.enter("kept");
    let (interval, longest) = interval();
    let kept = frames_until(&mut harness, "the kept overview's refresh", |_| {
        log.count("kept", GITLAB_LISTINGS) >= 1
    });
    assert!(kept >= interval, "the kept overview at its interval, not at {kept}: {log}");
    assert!(kept < shown + longest + STEP, "refreshed at {kept}, asked by {shown}: {log}");
    frames_until(&mut harness, "every unit's refresh", |_| listings(&host, "kept").len() >= units);
    assert!(each_once(&listings(&host, "kept"), units), "{log}");
    assert!(!has(&harness, &added), "the page shows, not the overview");

    log.enter("back");
    harness.state_mut().navigator.back();
    step(&mut harness);
    assert_eq!(harness.state().route, Route::MyPullRequests);
    assert!(has(&harness, &added), "the new row in the first frame back");
    assert!(has(&harness, &row), "and the rows it had");
    let back = time(&harness);
    frames_to(&mut harness, back, 30.0);
    assert_eq!(log.count("back", GITLAB_LISTINGS), 0, "Back asks nothing: {log}");
}

/// Two GitLab connections; one is held from the app's construction on (a renewal of its sign-in
/// holds it through `Lists::hold`; that a CLI renewal holds only its own connection is proven in
/// `cv-settings`, `a_cli_renewal_holds_only_its_connection`). The other connection loads and
/// refreshes at its interval while the held one asks nothing; released, the held one loads once.
#[test]
fn one_held_connection_leaves_the_other_refreshing() {
    let held = GitLabListHost::start(World::generated(1, 1, 4));
    let other = GitLabListHost::start(World::generated(2, 1, 2));
    let scratch = ScratchDir::new("unseen-held");
    let connections =
        [held.connection("held", "Held GitLab"), other.connection("other", "Other GitLab")];
    let window = ([1440.0, 900.0], STEP as f32);
    let mut harness = started(&scratch, &connections, &[], window, |app, _| {
        app.services.lists.hold("held");
    });
    // Rows 3 and 4 are the held connection's alone.
    let held_row = held.script().read(|world| label(world, "org-01/repo-01", 4));
    let other_row = other.script().read(|world| label(world, "org-02/repo-01", 2));
    let units = gitlab_units(2, 0);
    wait_until(&mut harness, "the other connection's rows", |harness| has(harness, &other_row));
    let shown = frames_until(&mut harness, "the other's first listings", |_| {
        listings(&other, START).len() >= units
    });
    // A failure names the lists' journal beside the host's log: a listing asked twice shows there
    // with the class and the time of each load.
    let (held_log, other_log) = (held.script().log(), other.script().log());
    let first = listings(&other, START);
    assert!(each_once(&first, units), "{first:?}\n{other_log}\n{}", journal(&harness));

    let (_, longest) = interval();
    frames_until(&mut harness, "the other's refresh", |_| {
        listings(&other, START).values().all(|count| *count >= 2)
    });
    let refreshed = time(&harness);
    assert!(
        refreshed < shown + longest + STEP,
        "refreshed by {refreshed}: {other_log}\n{}",
        journal(&harness)
    );
    assert!(held_log.entries().is_empty(), "the held connection asks nothing: {held_log}");
    assert!(!has(&harness, &held_row), "nor shows rows");
    assert!(has(&harness, &other_row), "{other_log}");

    held_log.enter("released");
    harness.state_mut().services.lists.release("held");
    wait_until(&mut harness, "the held connection's rows", |harness| has(harness, &held_row));
    let released = frames_until(&mut harness, "the held connection's listings", |_| {
        listings(&held, "released").len() >= gitlab_units(1, 0)
    });
    frames_to(&mut harness, released, 10.0);
    let released = listings(&held, "released");
    let journal = journal(&harness);
    assert!(each_once(&released, gitlab_units(1, 0)), "{released:?}\n{held_log}\n{journal}");
}
