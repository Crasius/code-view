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

use super::super::walkthrough::{app_with, has, pump, saved_paths, wait_idle, wait_until};
use super::super::{ReviewApp, startup};
use super::hosts::{GitLabListHost, LimitAnswer, START, World};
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

/// The first listing fails; the engine tries again at its retry time, and the rows come without
/// a click.
#[test]
fn a_failed_listing_recovers_without_a_click() {
    let host = GitLabListHost::start(World::generated(1, 1, 2));
    host.script().fail(LISTING, 500, 1);
    let scratch = ScratchDir::new("one-truth-failed-listing");
    let mut harness = host.harness(&scratch);
    wait_until(&mut harness, "the failed listing", |harness| has(harness, "Not loaded"));
    let log = host.script().log();
    assert_eq!(log.count(START, LISTING), 1, "{log}");

    let row = row_label(&host, "org-01/repo-01", 2);
    pump(&mut harness, 10.0);
    wait_until(&mut harness, "the retried rows", |harness| has(harness, &row));
    assert_eq!(log.count(START, LISTING), 2, "one retry, no click: {log}");
    assert!(!has(&harness, "Not loaded"), "the failure is gone with the answer");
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
    // The host answers the restarted app's listing late, so its first frames show the disk's rows.
    host.script().delay(LISTING, Duration::from_secs(3));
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
    wait_until(&mut harness, "the host's answer", |harness| {
        label_with(harness, "Pull requests: ").starts_with("Pull requests: Checked")
    });
    assert_eq!(log.count("restart", LISTING), 1, "{log}");
    assert!(has(&harness, &row));
}
