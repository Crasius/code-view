//! A host's limit answer: the list says "Waiting for {host} · {countdown}", sends nothing while the
//! host's pause holds, and loads again on its own at the host's time. The pause is the request
//! gate's and runs on real time (`review_core::http`), so the host asks for a short one (2 s, ours)
//! and each test waits for the gate's signal (`http::pause_of` turning to none), bounded. Only the
//! retry's lower bound is asserted: it is the later of the pause's end (real time) and the first
//! retry step after the failure (list time), and an upper bound would mix the two clocks. The
//! reading of the pause and the chip's "Waiting" both need the pause to hold, so the real time
//! from the limit answer's headers to one more whole-app frame after the failure shows must stay
//! under `PAUSE`, less up to a second: the reset is named and read in whole seconds.
//!
//! The frames under the pause guard the host's time ([`while_paused`]: no request reaches the
//! host and no load runs into the limit again; list loads do not wait at the gate, so a load asked
//! too early shows). The bound on the first retry step holds a retry back only when the pause is
//! shorter than that step: as the tests are paced, the 2 s pause alone is about 25 s of list time.

use std::time::Duration;

use egui_kittest::Harness;
use review_core::Connection;
use review_core::http::{self, Api};

use super::super::super::ReviewApp;
use super::super::super::walkthrough::{has, step, wait_until};
use super::super::frames::{STEP, time};
use super::super::hosts::{GitHubListHost, GitLabListHost, LimitAnswer, START, World};
use super::{Dates, GITLAB_LISTINGS, journal, label, slot, started};
use cv_testkit::ScratchDir;

/// The wait the host asks for (ours).
const PAUSE: Duration = Duration::from_secs(2);

/// The real time a frame under the host's pause waits (ours): with frames of `STEP`, a 2 s pause
/// is about 25 s of list time.
const PACE: Duration = Duration::from_millis(20);

/// The shortest first retry step after a failure: 5 s less its jitter of 20 %
/// (`cv_runtime::lists::policy`).
const FIRST_STEP: f64 = 4.0;

/// The slot once every list answered again.
const CHECKED: &str = "Pull requests: Checked just now";

/// How long after the retry every list held by the pause has loaded again (ours): the lists the
/// pause held are due and start a stagger apart.
const AFTER: f64 = 30.0;

/// The lines of the lists' journal that say a load ran into a limit.
fn limited_lines(harness: &Harness<'_, ReviewApp>) -> usize {
    let journal = harness.state().services.lists.journal();
    journal.filter(|line| line.contains(" failed:rate-limited")).count()
}

/// Frames while `origin`'s `api` is paused; each checks that the host saw no request `sent` counts
/// beyond `before` and that no load failed at the limit again. Returns when the pause ended. Each
/// paused frame gives the real time the pause runs on a moment ([`PACE`]), so list time does not
/// race hours ahead of it (past the away steps) in frames that cost nothing.
fn while_paused(
    harness: &mut Harness<'_, ReviewApp>,
    dates: &mut Dates,
    requests: impl Fn() -> usize,
    (origin, api): (&str, Api),
    sent: impl Fn() -> usize,
    log: &dyn std::fmt::Display,
) {
    let (before, lines) = (sent(), limited_lines(harness));
    dates.frames_until(harness, requests, "the end of the host's pause", |harness| {
        let is_paused = http::pause_of(origin, api).is_some();
        if is_paused {
            assert_eq!(sent(), before, "nothing reaches the host while it pauses: {log}");
            assert_eq!(limited_lines(harness), lines, "no load runs into the limit again");
            cv_testkit::let_threads_run(PACE);
        }
        !is_paused
    });
}

/// GitLab answers the group listing with 429 and `Retry-After`. The slot says it waits for GitLab
/// with the countdown, the host sees no request while the pause holds, the listing goes out again
/// no sooner than the first retry step after the failure, and the rows come back checked just now
/// without a click.
#[test]
fn a_limit_answer_says_waiting_and_recovers_at_the_hosts_time() {
    let group = "/api/v4/groups/*/merge_requests";
    let host = GitLabListHost::start(World::generated(1, 1, 2));
    host.script().limit(group, LimitAnswer::GitLab { retry_after: PAUSE }, 1);
    let scratch = ScratchDir::new("unseen-limit-gitlab");
    let id = "limited-gitlab";
    let mut harness = held_app(&scratch, &[host.connection(id, "Scripted GitLab")], id);
    let log = host.script().log();
    let requests = || log.entries().len();
    let first = || log.order_of(group).first().copied();
    let (mut dates, failed) = until_limited(&mut harness, id, requests, first);
    let origin = host.uri();
    assert_paused_for_the_hosts_time(&origin, Api::Rest, log);
    step(&mut harness);
    assert!(slot(&harness).contains("Waiting for GitLab · "), "{}", slot(&harness));

    let sent = || log.count(START, GITLAB_LISTINGS);
    while_paused(&mut harness, &mut dates, requests, (&origin, Api::Rest), sent, log);
    let retried =
        dates.frames_until(&mut harness, requests, "the retry", |_| log.count(START, group) >= 2);
    assert!(retried - failed >= FIRST_STEP, "retried {} s after the failure", retried - failed);
    recovered(&mut harness, &mut dates, requests, retried);
    let row = host.script().read(|world| label(world, "org-01/repo-01", 2));
    wait_until(&mut harness, "the rows after the wait", |harness| has(harness, &row));
    assert_eq!(log.count(START, group), 2, "one request after the wait, no click: {log}");
}

/// The app on `connections` with connection `id` held over its first frames, so each of its
/// requests leaves in a frame [`until_limited`] dates.
fn held_app(
    scratch: &ScratchDir,
    connections: &[Connection],
    id: &'static str,
) -> Harness<'static, ReviewApp> {
    started(scratch, connections, &[], ([1440.0, 900.0], STEP as f32), move |app, _| {
        app.services.lists.hold(id);
    })
}

/// Releases connection `id` and frames, dating each request, until a load of it ran into the
/// host's limit and the lists' journal says so: the answer landed and the gate paused. Returns the
/// dates and the time of the frame that sent the limited request (`first`, its place in the log).
fn until_limited(
    harness: &mut Harness<'_, ReviewApp>,
    id: &str,
    requests: impl Fn() -> usize,
    first: impl Fn() -> Option<usize>,
) -> (Dates, f64) {
    let mut dates = Dates::new(harness, requests());
    harness.state_mut().services.lists.release(id);
    dates.frames_until(harness, &requests, "the limited load", |harness| {
        limited_lines(harness) >= 1
    });
    let failed = dates.at(first().expect("the limited request"));
    (dates, failed)
}

/// The pause of `origin`'s `api` holds, and for no longer than the host asked: the host's time.
fn assert_paused_for_the_hosts_time(origin: &str, api: Api, log: &dyn std::fmt::Display) {
    let pause = http::pause_of(origin, api).map(|pause| pause.resumes_in);
    let asked = PAUSE + Duration::from_secs(1);
    assert!(pause.is_some_and(|pause| pause <= asked), "paused for {pause:?}: {log}");
}

/// Frames until the slot says the lists were checked just now: every list the pause held loaded
/// again within `AFTER` simulated seconds of `retried`, without a click.
fn recovered(
    harness: &mut Harness<'_, ReviewApp>,
    dates: &mut Dates,
    requests: impl Fn() -> usize,
    retried: f64,
) {
    dates.frames_until(harness, requests, "every list checked again", |harness| {
        slot(harness) == CHECKED || time(harness) > retried + AFTER
    });
    assert_eq!(slot(harness), CHECKED, "{}", journal(harness));
}

/// GitHub answers the first search with 200 and a `RATE_LIMITED` error, its GraphQL quota spent
/// for 2 s. The slot says it waits for GitHub, no search reaches the host while the GraphQL pause
/// holds, the limited search goes out again no sooner than the first retry step after the failure,
/// and the rows come back checked just now without a click.
#[test]
fn a_graphql_limit_says_waiting_and_recovers_at_the_hosts_time() {
    let search = "/api/graphql#search";
    let host = GitHubListHost::start(World::generated(1, 1, 2));
    host.script().limit(search, LimitAnswer::GraphQlRateLimited { reset_in: PAUSE }, 1);
    let scratch = ScratchDir::new("unseen-limit-github");
    let id = "limited-github";
    let mut harness = held_app(&scratch, &[host.connection(id, "Scripted GitHub")], id);
    let log = host.script().log();
    let requests = || log.entries().len();
    let first = || log.order_of(search).first().copied();
    let (mut dates, failed) = until_limited(&mut harness, id, requests, first);
    let origin = host.uri();
    assert_paused_for_the_hosts_time(&origin, Api::GraphQl, log);
    step(&mut harness);
    assert!(slot(&harness).contains("Waiting for GitHub · "), "{}", slot(&harness));

    let sent = || log.count(START, search);
    while_paused(&mut harness, &mut dates, requests, (&origin, Api::GraphQl), sent, log);
    // The rule answered the first search the host saw; its unit asks the same search again.
    let limited = log.entries().into_iter().find(|entry| entry.is(search)).expect("the search");
    let retry = || {
        let mut entries = log.entries().into_iter();
        entries.find(|entry| entry.seq > limited.seq && entry.query == limited.query)
    };
    dates.frames_until(&mut harness, requests, "the limited search again", |_| retry().is_some());
    let retried = dates.at(retry().expect("the retry").seq);
    assert!(
        retried - failed >= FIRST_STEP,
        "retried {} s after the failure: {log}",
        retried - failed
    );
    recovered(&mut harness, &mut dates, requests, retried);
    let row = host.script().read(|world| label(world, "org-01/repo-01", 2));
    wait_until(&mut harness, "the rows after the wait", |harness| has(harness, &row));
}
