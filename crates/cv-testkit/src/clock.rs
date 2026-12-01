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

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use review_core::{Clock, WallTime};

/// A clock that stands still until the test moves it. Clones share one time, so the test keeps a
/// clone and hands the other to the code under test.
#[derive(Clone, Debug)]
pub struct ManualClock {
    now: Arc<Mutex<Now>>,
}

#[derive(Debug)]
struct Now {
    wall: WallTime,
    mono: Duration,
}

impl ManualClock {
    /// Starts at `wall`, with no monotonic time passed.
    pub fn new(wall: WallTime) -> Self {
        Self { now: Arc::new(Mutex::new(Now { wall, mono: Duration::ZERO })) }
    }

    /// Lets `by` pass: both times move on.
    pub fn advance(&self, by: Duration) {
        let mut now = self.now();
        now.wall = now.wall.plus(by);
        now.mono = now.mono.saturating_add(by);
    }

    /// Sets the wall clock by `delta_ms` (negative sets it back); the monotonic time stays.
    pub fn jump_wall(&self, delta_ms: i64) {
        let mut now = self.now();
        now.wall = WallTime::from_unix_millis(now.wall.unix_millis().saturating_add(delta_ms));
    }

    fn now(&self) -> MutexGuard<'_, Now> {
        self.now.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Clock for ManualClock {
    fn wall(&self) -> WallTime {
        self.now().wall
    }

    fn mono(&self) -> Duration {
        self.now().mono
    }
}

/// A clock on egui's input time: the monotonic time is the context's input time, the wall time is
/// `start` plus that. A test that pins the input time back holds the clock where it was, so the
/// monotonic time never runs back.
#[derive(Debug)]
pub struct FrameClock {
    ctx: egui::Context,
    start: WallTime,
    /// The latest monotonic time handed out, in nanoseconds.
    latest: AtomicU64,
}

impl FrameClock {
    pub fn new(ctx: egui::Context, start: WallTime) -> Self {
        Self { ctx, start, latest: AtomicU64::new(0) }
    }
}

impl Clock for FrameClock {
    fn wall(&self) -> WallTime {
        self.start.plus(self.mono())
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
