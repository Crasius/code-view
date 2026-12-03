//! The frame helpers of the list walkthroughs that bound when a request leaves (`one_truth`,
//! `leaving`). List time is egui's time (`FrameClock`) and stands still between frames, so a load a
//! frame started is asked, answered and landed at that frame's time however long the host took in
//! real time: a failure is dated at the frame that sent its request, and a retry step or an
//! interval counts from there (`walkthrough::frame_and_land`). A minimized window's frames run
//! `App::logic` alone (`walkthrough::step`).
//!
//! Beside them, what every list walkthrough reads off a frame: the page slot ([`slot`]), the
//! overview's rows ([`rows`], [`label`]) and the lists' journal ([`journal`]).

use std::collections::BTreeSet;
use std::time::Instant;

use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use review_store::AppSettings;

use super::super::ReviewApp;
use super::super::walkthrough::{app_with, frame_and_land as frame, saved_paths};
use super::hosts::GitLabListHost;
use cv_testkit::ScratchDir;

/// The simulated seconds one frame of [`app_on`] and `GitLabListHost::harness` moves egui's clock
/// on by.
pub(super) const STEP: f64 = 0.25;

/// The app on `host` as connection `id`, with `repositories` starred. A host's pause is the
/// process's and names its connection by id: a test that pauses its host takes an id of its own,
/// or a concurrent test's cards of the same id would show that pause.
pub(super) fn app_on(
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
    let builder = Harness::builder().with_size([1440.0, 900.0]).with_step_dt(STEP as f32);
    app_with(builder, paths, cv_providers::create_provider)
}

/// The label of row `number` of `repository` as a list draws it, for a world of
/// `World::generated` ("Change {number} of {repository}").
pub(super) fn label(repository: &str, number: u64) -> String {
    format!("{number} Change {number} of {repository}")
}

/// The lists' journal in memory, one line each, for a wait's signal and a failure's message.
pub(super) fn journal(harness: &Harness<'_, ReviewApp>) -> String {
    let lines: Vec<&str> = harness.state().services.lists.journal().collect();
    lines.join("\n")
}

/// The page slot's text ("Pull requests: Loading 2 of 3"), empty when none shows.
pub(super) fn slot(harness: &Harness<'_, ReviewApp>) -> String {
    let node = harness.query_all_by_label_contains("Pull requests: ").next();
    let node = node.map(|node| node.accesskit_node());
    node.and_then(|node| node.label().or_else(|| node.value())).unwrap_or_default()
}

/// The overview's rows as `(repository, number)`, whatever is on screen.
pub(super) fn rows(harness: &Harness<'_, ReviewApp>) -> BTreeSet<(String, u64)> {
    let rows = harness.state().my_pull_requests.rows_for_test().into_iter();
    rows.map(|row| (row.repository_key, row.number)).collect()
}

/// egui's clock, which list code runs on (`FrameClock`).
pub(super) fn time(harness: &Harness<'_, ReviewApp>) -> f64 {
    harness.ctx.input(|input| input.time)
}

/// Frames (`walkthrough::frame_and_land`) until `is_done` holds; the time of the frame it held
/// at.
pub(super) fn frames_until(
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

/// Frames (`walkthrough::frame_and_land`) until one that began with nothing in flight (the lists
/// quiet, no background task running) sent no request (`requests`: the host's log length) and left
/// nothing running: nothing was in flight before or after that frame, and it sent nothing. Work
/// that only falls due at a later time (a retry step, a stagger, a host's pause, a debounce, a
/// load due by age, a renewal after a later answer) is not waited for; a caller that needs it on
/// the record pins its counts. The time of that frame.
pub(super) fn frames_until_at_rest(
    harness: &mut Harness<'_, ReviewApp>,
    what: &str,
    requests: impl Fn() -> usize,
) -> f64 {
    let _step = cv_testkit::step(format!("framing until {what}"));
    let is_idle = |harness: &Harness<'_, ReviewApp>| {
        let services = &harness.state().services;
        services.lists.quiet() && services.background.running() == 0
    };
    let started = Instant::now();
    loop {
        let (was_idle, sent) = (is_idle(harness), requests());
        frame(harness);
        if was_idle && requests() == sent && is_idle(harness) {
            return time(harness);
        }
        assert!(started.elapsed() < cv_testkit::WAIT_LIMIT, "timed out waiting for {what}");
    }
}

/// Frames (`walkthrough::frame_and_land`) until `seconds` after `since` on egui's clock.
pub(super) fn frames_to(harness: &mut Harness<'_, ReviewApp>, since: f64, seconds: f64) {
    let end = since + seconds;
    assert!(time(harness) < end, "{seconds} s after {since} already passed: {}", time(harness));
    while time(harness) < end {
        frame(harness);
    }
}
