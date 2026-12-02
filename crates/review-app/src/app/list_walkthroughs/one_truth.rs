//! A pull request is one truth (plan section "One truth"), in the whole app on the scripted GitLab
//! host: a failed listing and a limit answer recover on their own, one failing repository fails
//! alone and names its way out, what the pull request page read shows in the lists without a
//! request, and rows survive an exit with their age. Each test asserts what the app shows and the
//! host's request log, never pixels; time moves with `pump` on the harness's clock (`FrameClock`).
//! A test that bounds when a request leaves moves time frame by frame and lets each frame's loads
//! land before the next (`frame`), so a bound counts from the frame the app dated its failure at,
//! not from the frame the walkthrough happened to notice it.

use std::time::{Duration, Instant};

use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use review_core::PullRequestState;
use review_store::AppSettings;

use super::super::walkthrough::{app_with, has, pump, saved_paths, wait_idle, wait_until};
use super::super::{ReviewApp, startup};
use super::hosts::{GitLabListHost, LimitAnswer, START, World};
use cv_lists::pull_request_list::LIST_INTERVAL;
use cv_runtime::lists::policy::Schedule;
use cv_runtime::route::{PullRequestKey, Route};
use cv_shell::attention::Attention;
use cv_testkit::ScratchDir;

/// The overview's listing: one request per group.
const LISTING: &str = "/api/v4/groups/*/merge_requests";
/// The connection id `GitLabListHost::harness` saves.
const CONNECTION: &str = "gitlab";

/// The overview's label of row `number` of `repository`, as the world titles it.
fn row_label(host: &GitLabListHost, repository: &str, number: u64) -> String {
    host.script().read(|world| {
        let row = world
            .rows
            .iter()
            .find(|row| row.summary.repository_key == repository && row.summary.number == number);
        let row = row.expect("a row of the world");
        format!("{} {}", row.summary.number, row.summary.title)
    })
}

/// The label containing `text`, in full: a button's name, or a plain label's text (its value).
fn label_with(harness: &Harness<'_, ReviewApp>, text: &str) -> String {
    let node = harness.query_all_by_label_contains(text).next().map(|node| node.accesskit_node());
    node.and_then(|node| node.label().or_else(|| node.value())).unwrap_or_default()
}

fn key(repository: &str, number: u64) -> PullRequestKey {
    PullRequestKey {
        connection_id: CONNECTION.to_owned(),
        repository_key: repository.to_owned(),
        number,
    }
}

/// The app on `host` as connection `id`, with `repositories` starred. A host's pause is the
/// process's and names its connection by id: a test that pauses its host takes an id of its own,
/// or a concurrent test's cards of the same id would show that pause.
fn app_on(
    host: &GitLabListHost,
    scratch: &ScratchDir,
    id: &str,
    repositories: &[&str],
) -> Harness<'static, ReviewApp> {
    let paths = saved_paths(scratch, &[host.connection(id, "Scripted GitLab")]);
    let mut settings = AppSettings::default();
    for repository in repositories {
        settings.favorites.toggle(id, repository);
    }
    settings.save(&paths.settings_file()).expect("save the stars");
    let builder = Harness::builder().with_size([1440.0, 900.0]).with_step_dt(0.25);
    app_with(builder, paths, cv_providers::create_provider)
}

/// egui's clock, which list code runs on (`FrameClock`).
fn time(harness: &Harness<'_, ReviewApp>) -> f64 {
    harness.ctx.input(|input| input.time)
}

/// The simulated seconds one frame of [`app_on`] and `GitLabListHost::harness` moves egui's clock
/// on by.
const STEP: f64 = 0.25;

/// One frame, then real time until every load it started landed. List time is egui's time
/// (`FrameClock`) and stands still between frames, so a load the frame started is asked, answered
/// and landed at that frame's time however long the host took in real time: a failure is dated
/// at the frame that sent its request, and a retry step counts from there.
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
    let end = since + seconds;
    assert!(time(harness) < end, "{seconds} s after {since} already passed: {}", time(harness));
    while time(harness) < end {
        frame(harness);
    }
}

/// `host`'s listing request number `count` (from 1) leaves at a retry step (its shortest and
/// longest wait) after the failure dated `failed`: none before the shortest wait, and one by the
/// first frame that reaches the longest. Returns the time of the frame it left at, which dates
/// its failure ([`frame`]).
fn retry_at_step(
    harness: &mut Harness<'_, ReviewApp>,
    host: &GitLabListHost,
    failed: f64,
    (shortest, longest): (f64, f64),
    count: usize,
) -> f64 {
    let log = host.script().log();
    frames_to(harness, failed, shortest - STEP);
    assert_eq!(log.count(START, LISTING), count - 1, "no retry before its step: {log}");
    let sent = frames_until(harness, "the retry", |_| log.count(START, LISTING) >= count);
    assert_eq!(log.count(START, LISTING), count, "one retry at its step: {log}");
    let step = sent - failed;
    assert!(step < longest + STEP, "the retry left {step} s after the failure: {log}");
    sent
}

/// The overview's chip of a failed refresh, while its rows stay.
const NOT_UPDATED: &str = "Pull requests: Not updated";

/// The list's own refresh fails twice, then the host answers. The card says "Not updated" with
/// Retry and the time of its next try, the engine retries at its steps (5 s, then 15 s, each
/// +-20 %, `cv_runtime::lists::policy`) and no sooner, and the rows come back checked just now
/// without a click, with no retry after. The group listing's very first request fails once too, so
/// that it is asked last of its refresh (see the test). From then on, time moves frame by frame with
/// every load landed in its frame ([`frame`]): a step is measured from the frame that sent the
/// failed request, which is the failure's time in the app.
#[test]
fn a_failed_listing_recovers_without_a_click() {
    let host = GitLabListHost::start(World::generated(1, 1, 2));
    let scratch = ScratchDir::new("one-truth-failed-listing");
    // Beside the group listing the overview lists the user's created and review lists. A unit's
    // first failure is retried at once when another unit of its connection answers a request sent
    // after it (rule 6 of `cv_runtime::lists::policy`): a neighbour asked after the group listing
    // in the refresh that fails would wake it before its step. Ranked last, the group listing is
    // asked last of a round unless a neighbour came due later, which happens when that neighbour
    // waited for a free slot at the start. The group listing's first request fails once: it is
    // asked again after every neighbour was asked, so it comes due last at its refresh.
    host.script().fail(LISTING, 500, 1);
    let mut harness = host.harness(&scratch);
    // The hover on the chip comes two minutes after the last input: a return, which refreshes the
    // shown lists (`cv_shell::attention`) and so asks the neighbours after the failure. The hover
    // reads the chip; it is no return here.
    harness.state_mut().attention = Attention::without_pauses();
    let row = row_label(&host, "org-01/repo-01", 2);
    let log = host.script().log();
    wait_until(&mut harness, "the first rows", |harness| has(harness, &row));
    let shown = frames_until(&mut harness, "the group listing asked again", |_| {
        log.count(START, LISTING) >= 2
    });
    assert_eq!(log.count(START, LISTING), 2, "{log}");

    // The group listing was last asked at egui time zero or later, and by `shown`: its refresh is
    // due no sooner than the interval after zero, and no later than the longest interval after
    // `shown`.
    host.script().fail(LISTING, 500, 2);
    let failed = frames_until(&mut harness, "the refresh", |_| log.count(START, LISTING) >= 3);
    let interval = LIST_INTERVAL.as_secs_f64();
    assert!(failed >= interval, "nothing within the interval, refreshed at {failed} s: {log}");
    let longest = interval * (1.0 + Schedule::unseen().interval_jitter);
    assert!(
        failed < shown + longest + STEP,
        "refreshed {failed} s after the ask at {shown}: {log}"
    );
    assert_eq!(log.count(START, LISTING), 3, "{log}");
    frames_until(&mut harness, "the failed refresh", |harness| has(harness, NOT_UPDATED));
    assert!(has(&harness, &row), "the rows stay");
    assert!(has(&harness, "Retry Pull requests"), "the chip offers Retry");
    harness.hover_at(harness.get_by_label(NOT_UPDATED).rect().center());
    frames_until(&mut harness, "the chip's tooltip", |harness| {
        harness.query_by_label_contains(" Next try in ").is_some()
    });

    // First step: 5 s +-20 % after the failure; it fails again as it lands.
    let failed_again = retry_at_step(&mut harness, &host, failed, (4.0, 6.0), 4);
    // Second step: 15 s +-20 % after the second failure; the host answers it.
    retry_at_step(&mut harness, &host, failed_again, (12.0, 18.0), 5);
    wait_until(&mut harness, "the rows checked again", |harness| {
        has(harness, "Pull requests: Checked just now")
    });
    assert_eq!(log.count(START, LISTING), 5, "no click: {log}");
    assert!(!has(&harness, NOT_UPDATED), "the failure is gone with the answer");
    assert!(has(&harness, &row));
    pump(&mut harness, 30.0);
    assert_eq!(log.count(START, LISTING), 5, "no retry after the answer: {log}");
}

/// Two starred repositories; one is gone on the host. Its source says so with the way out
/// ("Remove star"), the other one's rows show.
#[test]
fn one_failing_repository_fails_alone_and_names_its_way_out() {
    let host = GitLabListHost::start(World::generated(1, 2, 2));
    host.script().change(|world| world.gone.insert("org-01/repo-02".to_owned()));
    let scratch = ScratchDir::new("one-truth-one-repository");
    let stars = ["org-01/repo-01", "org-01/repo-02"];
    let mut harness = app_on(&host, &scratch, CONNECTION, &stars);
    let row = row_label(&host, "org-01/repo-01", 2);
    wait_until(&mut harness, "the starred rows and the gone one", |harness| {
        has(harness, &row) && has(harness, "Repository not found")
    });
    assert!(has(&harness, "Remove star"), "the failure names its way out");
    let log = host.script().log();
    let repository_one = "/api/v4/projects/org-01%2Frepo-01/merge_requests";
    assert!(log.count(START, repository_one) >= 1, "{log}");
    assert!(!has(&harness, "Not updated"), "the other sources did not fail");
}

/// The host merged a pull request; the open overview still lists it. Its page reads the merge,
/// and back on the overview the row is gone without another listing.
#[test]
fn a_merge_on_the_page_shows_on_back_without_a_request() {
    let host = GitLabListHost::start(World::generated(1, 1, 3));
    let scratch = ScratchDir::new("one-truth-merge-on-page");
    let mut harness = host.harness(&scratch);
    let row = row_label(&host, "org-01/repo-01", 2);
    wait_until(&mut harness, "the open rows", |harness| has(harness, &row));
    let log = host.script().log();
    let listed = log.count(START, LISTING);

    host.script().change(|world| world.merge("org-01/repo-01", 2));
    log.enter("page");
    let opened = key("org-01/repo-01", 2);
    harness.state_mut().navigator.go(Route::PullRequest(opened.clone()));
    wait_until(&mut harness, "the page's merged detail in the lists", |harness| {
        let row = harness.state().services.lists.row(&opened);
        row.is_some_and(|row| row.state == PullRequestState::Merged)
    });
    harness.state_mut().navigator.go(Route::MyPullRequests);
    wait_until(&mut harness, "the overview", |harness| {
        harness.state().route == Route::MyPullRequests
    });
    harness.run_steps(4);
    assert!(!has(&harness, &row), "the merge left the open list");
    assert!(has(&harness, &row_label(&host, "org-01/repo-01", 3)), "the others stay");
    assert_eq!(log.count("page", LISTING), 0, "without a request: {log}");
    assert_eq!(log.count(START, LISTING), listed);
}

/// The listing hits GitLab's limit: the list says it waits, sends nothing before the host's retry
/// time, and loads on its own after it.
#[test]
#[ignore = "the scripted host dates its limit answer on the system clock (hosts/script.rs, \
            unix_seconds), not on the harness's FrameClock, so the wait passes only in real time; \
            runs once the hosts read the injected clock"]
fn a_limit_answer_says_waiting_and_recovers_at_its_time() {
    let host = GitLabListHost::start(World::generated(1, 1, 2));
    let retry_after = Duration::from_secs(20);
    host.script().limit(LISTING, LimitAnswer::GitLab { retry_after }, 1);
    let scratch = ScratchDir::new("one-truth-limit");
    let mut harness = app_on(&host, &scratch, "limited", &[]);
    wait_until(&mut harness, "the waiting list", |harness| has(harness, "Waiting for"));
    let log = host.script().log();
    assert_eq!(log.count(START, LISTING), 1, "{log}");

    pump(&mut harness, 10.0);
    assert_eq!(log.count(START, LISTING), 1, "nothing before the host's time: {log}");
    let row = row_label(&host, "org-01/repo-01", 2);
    pump(&mut harness, 15.0);
    wait_until(&mut harness, "the rows after the wait", |harness| has(harness, &row));
    assert_eq!(log.count(START, LISTING), 2, "one request after the wait, no click: {log}");
    assert!(!has(&harness, "Waiting for"));
}

/// Rows a run loaded come back after an exit, before the host answers, and say they are a saved
/// copy with their age.
#[test]
fn rows_survive_an_exit_with_their_age() {
    let host = GitLabListHost::start(World::generated(1, 1, 2));
    let scratch = ScratchDir::new("one-truth-exit");
    let paths = saved_paths(&scratch, &[host.connection(CONNECTION, "Scripted GitLab")]);
    let row = row_label(&host, "org-01/repo-01", 2);
    {
        let builder = Harness::builder().with_size([1440.0, 900.0]).with_step_dt(0.25);
        let mut harness = app_with(builder, paths.clone(), cv_providers::create_provider);
        wait_until(&mut harness, "the rows", |harness| has(harness, &row));
        wait_idle(&mut harness);
        let files = |kind: &str| {
            std::fs::read_dir(paths.cold_cache_dir().join(kind)).map_or(0, Iterator::count)
        };
        wait_until(&mut harness, "the rows on the disk", |_| {
            files("list-unit") >= 1 && files("list-entry") >= 1
        });
    }
    // The host holds the restarted app's listing until the saved copy was seen.
    let held = host.script().hold(LISTING);
    let log = host.script().log();
    log.enter("restart");
    let builder = Harness::builder().with_size([1440.0, 900.0]).with_step_dt(0.25);
    let mut harness = startup::first_frames(builder, |creation| {
        ReviewApp::new(creation, paths, cv_providers::create_provider)
    });
    wait_until(&mut harness, "the saved rows", |harness| has(harness, &row));
    let slot = label_with(&harness, "Pull requests: ");
    assert!(
        slot.starts_with("Pull requests: Saved "),
        "a saved copy with its age: {slot}
{log}"
    );
    held.release();
    wait_until(&mut harness, "the host's answer", |harness| {
        label_with(harness, "Pull requests: ").starts_with("Pull requests: Checked")
    });
    assert_eq!(log.count("restart", LISTING), 1, "{log}");
    assert!(has(&harness, &row));
}
