//! A pull request is one truth (plan section "One truth"), in the whole app on the scripted GitLab
//! host: a failed listing and a limit answer recover on their own, one failing repository fails
//! alone and names its way out, what the pull request page read shows in the lists without a
//! request, and rows survive an exit with their age. Each test asserts what the app shows and the
//! host's request log, never pixels; time moves with `pump` on the harness's clock (`FrameClock`).

use std::time::Duration;

use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use review_core::PullRequestState;
use review_store::AppSettings;

use super::super::walkthrough::{
    app_with, has, pump, saved_paths, wait_idle, wait_until, wait_until_unsettled,
};
use super::super::{ReviewApp, startup};
use super::hosts::{GitLabListHost, LimitAnswer, START, World};
use cv_lists::pull_request_list::LIST_INTERVAL;
use cv_runtime::route::{PullRequestKey, Route};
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

/// Pumps until `seconds` after `since` on egui's clock.
fn pump_to(harness: &mut Harness<'_, ReviewApp>, since: f64, seconds: f64) {
    let left = since + seconds - time(harness);
    assert!(left > 0.0, "{seconds} s after {since} already passed: {}", time(harness));
    pump(harness, left);
}

/// The overview's chip of a failed refresh, while its rows stay.
const NOT_UPDATED: &str = "Pull requests: Not updated";

/// The list's own refresh fails twice, then the host answers. The card says "Not updated" with
/// Retry and the time of its next try, the engine retries at its steps (5 s, then 15 s, each
/// +-20 %, `cv_runtime::lists::policy`) and no sooner, and the rows come back checked just now
/// without a click, with no retry after.
#[test]
fn a_failed_listing_recovers_without_a_click() {
    let host = GitLabListHost::start(World::generated(1, 1, 2));
    let scratch = ScratchDir::new("one-truth-failed-listing");
    let mut harness = host.harness(&scratch);
    let row = row_label(&host, "org-01/repo-01", 2);
    wait_until(&mut harness, "the first rows", |harness| has(harness, &row));
    let log = host.script().log();
    assert_eq!(log.count(START, LISTING), 1, "{log}");

    host.script().fail(LISTING, 500, 2);
    pump(&mut harness, LIST_INTERVAL.as_secs_f64() - 10.0);
    assert_eq!(log.count(START, LISTING), 1, "nothing within the interval: {log}");
    wait_until_unsettled(&mut harness, "the failed refresh", |harness| has(harness, NOT_UPDATED));
    let failed = time(&harness);
    assert_eq!(log.count(START, LISTING), 2, "{log}");
    assert!(has(&harness, &row), "the rows stay");
    assert!(has(&harness, "Retry Pull requests"), "the chip offers Retry");
    harness.hover_at(harness.get_by_label(NOT_UPDATED).rect().center());
    wait_until_unsettled(&mut harness, "the chip's tooltip", |harness| {
        harness.query_by_label_contains(" Next try in ").is_some()
    });

    // First step: 5 s +-20 % after the failure.
    pump_to(&mut harness, failed, 3.5);
    assert_eq!(log.count(START, LISTING), 2, "no retry before its step: {log}");
    pump_to(&mut harness, failed, 6.25);
    wait_until_unsettled(&mut harness, "the first retry", |_| log.count(START, LISTING) >= 3);
    // The retry fails as it lands, at or after this frame: the second step counts from here at
    // the earliest.
    let failed_again = time(&harness);
    assert_eq!(log.count(START, LISTING), 3, "one retry at the first step: {log}");

    // Second step: 15 s +-20 % after the second failure.
    pump_to(&mut harness, failed_again, 11.5);
    assert_eq!(log.count(START, LISTING), 3, "no retry before its step: {log}");
    pump_to(&mut harness, failed_again, 18.25);
    wait_until(&mut harness, "the rows checked again", |harness| {
        has(harness, "Pull requests: Checked just now")
    });
    assert_eq!(log.count(START, LISTING), 4, "one retry at the second step, no click: {log}");
    assert!(!has(&harness, NOT_UPDATED), "the failure is gone with the answer");
    assert!(has(&harness, &row));
    pump(&mut harness, 30.0);
    assert_eq!(log.count(START, LISTING), 4, "no retry after the answer: {log}");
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
