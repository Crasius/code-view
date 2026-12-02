//! A wall clock that jumps ahead alone, as after a sleep on Linux or macOS (the monotonic clock
//! stood still): every list is older than its interval by the wall clock, and the app loads what is
//! due without a burst. The request gate's pauses and quota readings count on the monotonic clock
//! and are not part of this (handover, the deep review of `prl-schedule`: open).

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use review_core::{Clock, SystemClock, WallTime};

use super::super::super::walkthrough::{has, wait_until};
use super::super::frames::{STEP, frames_to, frames_until, time};
use super::super::hosts::{GitLabListHost, START, World};
use super::{Dates, GITLAB_LISTINGS, each_once, gitlab_units, label, listings, slot, started};
use cv_runtime::lists::policy::Schedule;
use cv_testkit::ScratchDir;
use cv_testkit::clock::FrameClock;

/// The jump of the wall clock: a night's sleep (ours).
const JUMP: Duration = Duration::from_hours(3);

/// The harness's clock (`FrameClock`) whose wall time a test moves on alone.
#[derive(Debug)]
struct JumpingClock {
    frames: FrameClock,
    jumped_ms: Arc<AtomicI64>,
}

impl Clock for JumpingClock {
    fn wall(&self) -> WallTime {
        let wall = self.frames.wall().unix_millis();
        WallTime::from_unix_millis(wall.saturating_add(self.jumped_ms.load(Ordering::Relaxed)))
    }

    fn mono(&self) -> Duration {
        self.frames.mono()
    }
}

/// Five starred projects and the overview, all loaded; the wall clock jumps 3 h ahead. In the
/// first frame after the jump the first list loads, every unit once, one a frame (the stagger is
/// shorter than a frame), and the slot says "Checked just now" once they landed.
#[test]
fn a_wall_clock_jump_loads_what_is_due_staggered() {
    let host = GitLabListHost::start(World::generated(1, 5, 2));
    let repositories = host.script().read(|world| world.repositories.clone());
    let stars: Vec<(&str, &str)> =
        repositories.iter().map(|repository| ("jump", repository.as_str())).collect();
    let scratch = ScratchDir::new("unseen-clock-jump");
    let jumped_ms = Arc::new(AtomicI64::new(0));
    let jump = Arc::clone(&jumped_ms);
    let window = ([1440.0, 1600.0], STEP as f32);
    let connections = [host.connection("jump", "Scripted GitLab")];
    let mut harness = started(&scratch, &connections, &stars, window, move |app, ctx| {
        let frames = FrameClock::new(ctx.clone(), SystemClock::new().wall());
        app.services.set_clock(Arc::new(JumpingClock { frames, jumped_ms: jump }));
    });
    let row = host.script().read(|world| label(world, "org-01/repo-05", 2));
    let log = host.script().log();
    let units = gitlab_units(1, stars.len());
    wait_until(&mut harness, "the last starred rows", |harness| has(harness, &row));
    let loaded = frames_until(&mut harness, "every unit's first listing", |_| {
        listings(&host, START).len() >= units
    });
    assert!(each_once(&listings(&host, START), units), "{log}");
    frames_to(&mut harness, loaded, 10.0);
    assert!(each_once(&listings(&host, START), units), "nothing more within 10 s: {log}");

    let millis = i64::try_from(JUMP.as_millis()).expect("hours fit");
    jumped_ms.fetch_add(millis, Ordering::Relaxed);
    log.enter("jumped");
    let requests = || log.entries().len();
    let mut dates = Dates::new(&harness, requests());
    let jumped = time(&harness);
    dates.frames_until(&mut harness, requests, "every unit's listing after the jump", |_| {
        listings(&host, "jumped").len() >= units
    });
    let done = time(&harness);
    frames_to(&mut harness, done, 10.0);
    assert!(each_once(&listings(&host, "jumped"), units), "each unit once: {log}");

    let sent: Vec<f64> = log
        .entries()
        .iter()
        .filter(|entry| entry.phase == "jumped" && entry.is(GITLAB_LISTINGS))
        .map(|entry| dates.at(entry.seq))
        .collect();
    let first = sent.first().copied().unwrap_or(f64::MAX);
    assert!(first <= jumped + STEP + f64::EPSILON, "the first in the first frame: {sent:?}");
    let stagger = Schedule::unseen().stagger.as_secs_f64();
    assert!(stagger < STEP, "one start a frame at most: {stagger} s apart");
    let frames: Vec<f64> = sent.windows(2).map(|pair| pair[1] - pair[0]).collect();
    assert!(frames.iter().all(|gap| *gap >= STEP / 2.0), "one a frame, not a burst: {sent:?}");
    assert_eq!(slot(&harness), "Pull requests: Checked just now");
}
