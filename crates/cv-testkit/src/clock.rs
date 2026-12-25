//! The test clocks of list code (`review_core::clock` explains the two times).
//!
//! - [`ManualClock`] is the clock of store-, policy- and page-level tests: time moves only when
//!   the test moves it. [`ManualClock::advance`] lets time pass on both clocks;
//!   [`ManualClock::jump_wall`] sets the wall clock alone, forwards or back, as the owner or the
//!   system does, and leaves every interval untouched.
//! - [`FrameClock`] is the clock whole-app walkthroughs run on: it follows egui's input time, which
//!   the harness moves on each step (`pump`, `settle`) and a test may pin (`input_mut().time`), so
//!   the schedule walkthroughs move list time the way they already move the frames. Only this test
//!   clock reads egui's time; list code reads its [`Clock`].

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use review_core::{Clock, WallTime};

/// The common start of walkthrough frames and the lists their scripted hosts serve.
pub const APP_START: WallTime = WallTime::from_unix_millis(1_796_040_000_000);

/// A clock that stands still until the test moves it. Clones share one time, so the test keeps a
/// clone and hands the other to the code under test.
#[derive(Clone, Debug)]
pub struct ManualClock {
    now: Arc<Mutex<Now>>,
}

/// The wall time is derived from the monotonic time, as [`FrameClock`] derives it, so steps
/// shorter than a millisecond add up on both clocks alike.
#[derive(Debug)]
struct Now {
    start: WallTime,
    mono: Duration,
    /// The sum of every [`ManualClock::jump_wall`], in milliseconds.
    wall_offset_ms: i64,
}

impl ManualClock {
    /// Starts at `wall`, with no monotonic time passed.
    pub fn new(wall: WallTime) -> Self {
        let now = Now { start: wall, mono: Duration::ZERO, wall_offset_ms: 0 };
        Self { now: Arc::new(Mutex::new(now)) }
    }

    /// Lets `by` pass: both times move on.
    pub fn advance(&self, by: Duration) {
        let mut now = self.now();
        now.mono = now.mono.saturating_add(by);
    }

    /// Sets the wall clock by `delta_ms` (negative sets it back); the monotonic time stays.
    pub fn jump_wall(&self, delta_ms: i64) {
        let mut now = self.now();
        now.wall_offset_ms = now.wall_offset_ms.saturating_add(delta_ms);
    }

    fn now(&self) -> MutexGuard<'_, Now> {
        self.now.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Clock for ManualClock {
    fn wall(&self) -> WallTime {
        let now = self.now();
        let wall = now.start.plus(now.mono);
        WallTime::from_unix_millis(wall.unix_millis().saturating_add(now.wall_offset_ms))
    }

    fn mono(&self) -> Duration {
        self.now().mono
    }
}

/// A clock on egui's input time: the monotonic time is the context's input time, the wall time is
/// `start` plus that. A test that pins the input time back holds the clock where it was, so the
/// monotonic time never runs back. Reading it takes egui's context lock, so never read it inside
/// a `ctx.input`, `ctx.memory`, `ctx.data` or other context closure: that deadlocks the test.
#[derive(Debug)]
pub struct FrameClock {
    ctx: egui::Context,
    start: WallTime,
    /// The latest monotonic time handed out, in nanoseconds.
    latest: AtomicU64,
    /// The latest wall time handed out, in Unix milliseconds; shared by the apps of one folder.
    last_wall: Arc<AtomicI64>,
}

impl FrameClock {
    /// `start` is the wall time at egui input time zero; the wall time reads `start` plus the
    /// input time.
    pub fn new(ctx: egui::Context, start: WallTime) -> Self {
        let last_wall = Arc::new(AtomicI64::new(i64::MIN));
        Self { ctx, start, latest: AtomicU64::new(0), last_wall }
    }

    /// The clock of an app whose data is in `folder`: it starts at `start`, but never before the
    /// last time the app before it on the same folder read. Frames move that one's clock ahead of
    /// the machine's, so a restart at the machine's time would find saved answers dated in its
    /// future, as after a wall clock set back.
    pub fn of_app(ctx: egui::Context, start: WallTime, folder: &Path) -> Self {
        static LAST_WALLS: Mutex<Option<HashMap<PathBuf, Arc<AtomicI64>>>> = Mutex::new(None);
        let last_wall = LAST_WALLS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_or_insert_default()
            .entry(folder.to_owned())
            .or_insert_with(|| Arc::new(AtomicI64::new(i64::MIN)))
            .clone();
        let next = last_wall.load(Ordering::Relaxed).saturating_add(1);
        Self { last_wall, ..Self::new(ctx, start.max(WallTime::from_unix_millis(next))) }
    }
}

impl Clock for FrameClock {
    fn wall(&self) -> WallTime {
        let wall = self.start.plus(self.mono());
        self.last_wall.fetch_max(wall.unix_millis(), Ordering::Relaxed);
        wall
    }

    fn mono(&self) -> Duration {
        let seconds = self.ctx.input(|input| input.time);
        let read = Duration::try_from_secs_f64(seconds).unwrap_or(Duration::ZERO);
        let nanos = u64::try_from(read.as_nanos()).unwrap_or(u64::MAX);
        let latest = self.latest.fetch_max(nanos, Ordering::Relaxed).max(nanos);
        Duration::from_nanos(latest)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use egui_kittest::Harness;
    use review_core::{Clock, WallTime};

    use super::{FrameClock, ManualClock};

    const START: WallTime = WallTime::from_unix_millis(1_700_000_000_000);

    #[test]
    fn advance_moves_wall_and_mono() {
        let clock = ManualClock::new(START);
        let held = clock.clone();
        clock.advance(Duration::from_secs(90));
        assert_eq!(held.mono(), Duration::from_secs(90), "clones share one time");
        assert_eq!(held.wall(), START.plus(Duration::from_secs(90)));

        let steps = ManualClock::new(START);
        for _ in 0..3 {
            steps.advance(Duration::from_micros(400));
        }
        assert_eq!(steps.wall(), START.plus(steps.mono()), "sub-millisecond steps add up alike");
        assert_eq!(steps.wall(), START.plus(Duration::from_millis(1)));
    }

    #[test]
    fn jump_wall_leaves_mono() {
        let clock = ManualClock::new(START);
        clock.advance(Duration::from_secs(10));
        clock.jump_wall(3_600_000);
        assert_eq!(clock.wall(), START.plus(Duration::from_secs(3_610)));
        assert_eq!(clock.mono(), Duration::from_secs(10));
        clock.jump_wall(-7_200_000);
        assert_eq!(clock.wall().unix_millis(), START.unix_millis() + 10_000 - 3_600_000);
        assert_eq!(clock.mono(), Duration::from_secs(10));
    }

    #[test]
    fn a_wall_clock_set_back_never_moves_mono_back() {
        let clock = ManualClock::new(START);
        clock.advance(Duration::from_secs(60));
        let (asked, mono_before) = (clock.wall(), clock.mono());
        clock.jump_wall(-86_400_000);
        assert!(clock.mono() >= mono_before, "the interval clock ignores the wall clock");
        assert_eq!(clock.wall().since(asked), Duration::ZERO, "an age never turns negative");
        clock.advance(Duration::from_secs(5));
        assert_eq!(clock.mono(), mono_before + Duration::from_secs(5));
    }

    #[test]
    fn a_restarted_apps_clock_starts_after_the_one_before() {
        let scratch = crate::ScratchDir::new("frame-clock-restart");
        let mut harness = Harness::builder().with_step_dt(60.0).build_ui(|_ui| {});
        let first = FrameClock::of_app(harness.ctx.clone(), START, scratch.path());
        harness.step();
        let last = first.wall();
        assert!(last > START, "the frames moved it ahead");

        let restarted = FrameClock::of_app(egui::Context::default(), START, scratch.path());
        assert!(restarted.wall() > last);
        let elsewhere = scratch.path().join("elsewhere");
        let other = FrameClock::of_app(egui::Context::default(), START, &elsewhere);
        assert_eq!(other.wall(), START, "another app's folder starts at its own time");
    }

    #[test]
    fn the_frame_clock_follows_the_harness_input_time() {
        let mut harness = Harness::builder().with_step_dt(0.5).build_ui(|_ui| {});
        let clock = FrameClock::new(harness.ctx.clone(), START);
        harness.step();
        let stepped = clock.mono();
        harness.step();
        assert_eq!(clock.mono(), stepped + Duration::from_millis(500), "a step moves it");
        assert_eq!(clock.wall(), START.plus(stepped + Duration::from_millis(500)));

        harness.input_mut().time = Some(100.0);
        harness.step();
        assert_eq!(clock.mono(), Duration::from_secs(100), "a pinned input time moves it");
        assert_eq!(clock.wall(), START.plus(Duration::from_secs(100)));

        harness.input_mut().time = Some(50.0);
        harness.step();
        assert_eq!(clock.mono(), Duration::from_secs(100), "an input time pinned back holds it");
    }
}
