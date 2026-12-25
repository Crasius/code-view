//! A window that is not visible keeps its lists current slowly (D10) and, back, loads only what is
//! older than its normal interval; our quota guard holds a kept list back (D15) and the list says
//! so, and it loads as soon as it is shown. A minimized window's frames run `App::logic` alone
//! (`walkthrough::step`): its screen is read in a frame it is asked to paint.

use egui::accesskit::Role;
use egui_kittest::kittest::{NodeT, Queryable};

use super::super::super::walkthrough::{
    has, land, paint_while_hidden, set_minimized, step, wait_until,
};
use super::super::frames::{STEP, app_on, frames_to, frames_until, time};
use super::super::hosts::{GitLabListHost, START, World};
use super::{GITLAB_LISTINGS, PROJECT_LISTING, each_once, gitlab_units, label, listings, slot};
use cv_runtime::lists::policy::{LIST_INTERVAL, Schedule, UNSEEN_INTERVAL};
use cv_testkit::ScratchDir;

/// How long after the overview's first load the owner stars a repository: its list is that much
/// younger, so at the return one list is older than its interval and the other is not (ours).
const STAR_AFTER: f64 = 90.0;

/// The overview loads, and 90 s later a starred repository's lane: two lists of different ages.
/// Minimized, each list loads once at the slow interval and not before. Restored at a moment the
/// overview's answers are older than the normal interval and the lane's are younger, the overview's
/// units load once each and the lane's not; the slot says "Checked" with the age before and while
/// minimized, and "Checked just now" after the return.
#[test]
fn a_minimized_window_catches_up_only_the_older_list_on_return() {
    let host = GitLabListHost::start(World::generated(1, 2, 2));
    let scratch = ScratchDir::new("unseen-minimized");
    let mut harness = app_on(&host, &scratch, "minimized", &[]);
    let row = host.script().read(|world| label(world, "org-01/repo-01", 2));
    let log = host.script().log();
    let overview = gitlab_units(1, 0);
    wait_until(&mut harness, "the open rows", |harness| has(harness, &row));
    let shown = frames_until(&mut harness, "the overview's first listings", |_| {
        listings(&host, START).len() >= overview
    });
    // The listings are on the host's record; the next frame after their answers draws them.
    land(&harness);
    step(&mut harness);
    assert_eq!(slot(&harness), "Pull requests: Checked just now");

    frames_to(&mut harness, shown, STAR_AFTER);
    harness.state_mut().services.settings.favorites.toggle("minimized", "org-01/repo-02");
    log.enter("starred");
    let starred = frames_until(&mut harness, "the lane's first listing", |_| {
        log.count("starred", PROJECT_LISTING) >= 1
    });
    let lane = host.script().read(|world| label(world, "org-01/repo-02", 2));
    wait_until(&mut harness, "the lane's rows", |harness| has(harness, &lane));
    assert_eq!(log.count("starred", GITLAB_LISTINGS), 1, "the lane's alone: {log}");

    set_minimized(&mut harness, true);
    log.enter("minimized");
    let unseen = UNSEEN_INTERVAL.as_secs_f64();
    let longest = unseen * (1.0 + Schedule::unseen().interval_jitter);
    // The overview was asked at egui time zero or later, the lane at `starred`.
    frames_to(&mut harness, 0.0, unseen - STEP);
    assert_eq!(log.count("minimized", GITLAB_LISTINGS), 0, "nothing before 300 s: {log}");
    let overview_at = frames_until(&mut harness, "the overview's slow listings", |_| {
        listings(&host, "minimized").len() >= overview
    });
    assert!(overview_at < shown + longest + STEP, "slow listings by {overview_at}: {log}");
    frames_to(&mut harness, starred, unseen - STEP);
    assert_eq!(log.count("minimized", PROJECT_LISTING), 0, "the lane not before 300 s: {log}");
    let lane_at = frames_until(&mut harness, "the lane's slow listing", |_| {
        log.count("minimized", PROJECT_LISTING) >= 1
    });
    assert!(lane_at < starred + longest + STEP, "the lane's slow listing at {lane_at}: {log}");
    assert!(each_once(&listings(&host, "minimized"), overview + 1), "one each: {log}");

    paint_while_hidden(&mut harness);
    let hidden = slot(&harness);
    assert!(hidden.starts_with("Pull requests: Checked "), "while minimized: {hidden}");

    // Back halfway between the moments the two lists come older than the normal interval.
    let interval = LIST_INTERVAL.as_secs_f64();
    let apart = lane_at - overview_at;
    assert!(apart > 4.0 * STEP, "the lists' ages differ: {apart} s\n{log}");
    frames_to(&mut harness, overview_at, interval + apart / 2.0);
    log.enter("restored");
    set_minimized(&mut harness, false);
    let restored = time(&harness);
    frames_to(&mut harness, restored, 10.0);
    let caught_up = listings(&host, "restored");
    assert_eq!(log.count("restored", PROJECT_LISTING), 0, "the lane is current: {log}");
    assert!(each_once(&caught_up, overview), "the older list once: {caught_up:?}\n{log}");
    // The connection's card was checked just now; the page slot says the oldest age of the cards
    // on screen, the lane's.
    assert!(has(&harness, "Scripted GitLab: Checked just now"), "{}", slot(&harness));
    let after = slot(&harness);
    assert!(after.starts_with("Pull requests: Checked "), "{after}");
    assert!(has(&harness, &row) && has(&harness, &lane), "both lists' rows show");
}

/// Every listing answers with 100 of 2,000 requests left (5 %, under our guard's 20 %): minimized,
/// the shown card loads as a kept one, so the guard holds it past the slow interval, and the
/// status says "Checked … · slowed". Restored, with no click, the shown lists load at once in the
/// visible class, which the guard never holds, and "slowed" is gone.
#[test]
fn a_list_stopped_by_our_budget_says_slowed_and_loads_when_shown() {
    let host = GitLabListHost::start(World::generated(1, 1, 2));
    // The quota resets in ten minutes of real time: it holds while the test runs.
    host.script().gitlab_quota(GITLAB_LISTINGS, 2_000, 100, std::time::Duration::from_mins(10));
    let scratch = ScratchDir::new("unseen-slowed");
    let mut harness = app_on(&host, &scratch, "slowed", &[]);
    let row = host.script().read(|world| label(world, "org-01/repo-01", 2));
    let log = host.script().log();
    let units = gitlab_units(1, 0);
    wait_until(&mut harness, "the open rows", |harness| has(harness, &row));
    let shown =
        frames_until(&mut harness, "the first listings", |_| listings(&host, START).len() >= units);

    set_minimized(&mut harness, true);
    log.enter("minimized");
    frames_to(&mut harness, shown, UNSEEN_INTERVAL.as_secs_f64() * 1.2);
    assert_eq!(log.count("minimized", GITLAB_LISTINGS), 0, "the guard holds them: {log}");
    paint_while_hidden(&mut harness);
    let status = harness
        .query_all_by_label_contains("slowed")
        .find(|node| node.accesskit_node().role() == Role::Status)
        .and_then(|node| node.accesskit_node().label());
    let status = status.unwrap_or_default();
    assert!(status.contains("Checked ") && status.contains(" · slowed"), "{status:?}");

    log.enter("restored");
    set_minimized(&mut harness, false);
    let restored = time(&harness);
    let loaded = frames_until(&mut harness, "a listing of the shown lists", |_| {
        log.count("restored", GITLAB_LISTINGS) >= 1
    });
    assert!(loaded - restored < 1.0, "loaded {} s after the return: {log}", loaded - restored);
    frames_to(&mut harness, restored, 10.0);
    assert!(each_once(&listings(&host, "restored"), units), "no click, once each: {log}");
    assert_eq!(slot(&harness), "Pull requests: Checked just now");
    assert!(!has(&harness, "slowed"), "slowed is gone");
}
