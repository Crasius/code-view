//! The one time source of list code: a [`Clock`] hands out two times, because ages and intervals
//! ask different questions.
//!
//! - Wall time ([`Clock::wall`], a [`WallTime`] in Unix milliseconds) says how old an answer is. It
//!   is saved with the answer, so an age read after a restart is still true. A wall clock the
//!   owner or the system sets back makes an answer look younger than now: [`WallTime::since`] reads
//!   that as zero instead of a negative age.
//! - Monotonic time ([`Clock::mono`], time since the clock started) measures intervals: when the
//!   next check is due, how long a retry waits. It never runs back and does not survive a restart,
//!   so an interval never follows a wall clock that is set.
//!
//! List code never reads egui's input time: it starts at zero with each run, so it cannot date a
//! saved answer. Shipped code runs on [`SystemClock`]; tests run on `cv_testkit::clock`
//! (`ManualClock`, which moves only when the test moves it, and `FrameClock`, which follows the
//! harness's input time for whole-app walkthroughs). Nothing sleeps on a clock: whoever needs a
//! later frame asks egui for it.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

/// A point in wall-clock time, in milliseconds since the Unix epoch; saved as that number.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WallTime(i64);

impl WallTime {
    /// The wall time `millis` milliseconds after the Unix epoch (negative: before it).
    pub const fn from_unix_millis(millis: i64) -> Self {
        Self(millis)
    }

    /// Milliseconds since the Unix epoch, the number a saved answer carries.
    pub const fn unix_millis(self) -> i64 {
        self.0
    }

    /// The time from `earlier` to `self`; zero when `earlier` lies after `self` (a wall clock set
    /// back since `earlier` was read).
    pub fn since(self, earlier: Self) -> Duration {
        u64::try_from(self.0.saturating_sub(earlier.0))
            .map_or(Duration::ZERO, Duration::from_millis)
    }

    /// `self` moved on by `duration`, saturating at the end of the range.
    #[must_use]
    pub fn plus(self, duration: Duration) -> Self {
        let millis = i64::try_from(duration.as_millis()).unwrap_or(i64::MAX);
        Self(self.0.saturating_add(millis))
    }

    /// The date and time in UTC, for display; `None` outside the years `time` can show (a value
    /// read from a damaged file).
    pub fn to_date_time(self) -> Option<OffsetDateTime> {
        let nanos = i128::from(self.0).checked_mul(1_000_000)?;
        OffsetDateTime::from_unix_timestamp_nanos(nanos).ok()
    }

    fn from_system_time(at: SystemTime) -> Self {
        let millis = |duration: Duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX);
        match at.duration_since(UNIX_EPOCH) {
            Ok(after) => Self(millis(after)),
            Err(before) => Self(-millis(before.duration())),
        }
    }
}

/// The time source of list code (module doc).
pub trait Clock: Send + Sync + 'static {
    /// Now on the wall clock; may jump either way when the clock is set.
    fn wall(&self) -> WallTime;

    /// The time since this clock started; never runs back.
    fn mono(&self) -> Duration;
}

/// The machine's clocks: `SystemTime` for the wall time, an `Instant` taken at construction for
/// the monotonic time.
#[derive(Debug)]
pub struct SystemClock {
    started: Instant,
}

impl SystemClock {
    /// A clock whose monotonic time starts now.
    pub fn new() -> Self {
        Self { started: Instant::now() }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn wall(&self) -> WallTime {
        WallTime::from_system_time(SystemTime::now())
    }

    fn mono(&self) -> Duration {
        self.started.elapsed()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{Clock, SystemClock, WallTime};

    #[test]
    fn wall_time_round_trips_through_json() {
        let at = WallTime::from_unix_millis(1_700_000_000_123);
        let json = serde_json::to_string(&at).unwrap();
        assert_eq!(json, "1700000000123", "saved as the bare number of milliseconds");
        assert_eq!(serde_json::from_str::<WallTime>(&json).unwrap(), at);

        let shown = at.to_date_time().expect("a date in range");
        assert_eq!((shown.year(), shown.millisecond()), (2023, 123));
        assert_eq!(WallTime::from_unix_millis(i64::MAX).to_date_time(), None);
    }

    #[test]
    fn since_saturates_when_the_clock_was_set_back() {
        let earlier = WallTime::from_unix_millis(1_700_000_000_000);
        let later = earlier.plus(Duration::from_secs(5));
        assert_eq!(later.unix_millis() - earlier.unix_millis(), 5_000);
        assert_eq!(later.since(earlier), Duration::from_secs(5));
        assert_eq!(earlier.since(later), Duration::ZERO, "a clock set back reads as no age");
        assert_eq!(
            WallTime::from_unix_millis(i64::MAX).plus(Duration::MAX),
            WallTime::from_unix_millis(i64::MAX)
        );
    }

    #[test]
    fn the_system_clock_never_runs_back() {
        let clock = SystemClock::new();
        let mut last = clock.mono();
        for _ in 0..10_000 {
            let now = clock.mono();
            assert!(now >= last, "{now:?} after {last:?}");
            last = now;
        }
        let year = clock.wall().to_date_time().expect("today is in range").year();
        assert!(year >= 2026, "the wall time is the machine's date, not the epoch: {year}");
    }
}
