//! The wall clock, for the checks and measurements a person starts: the live checks against real
//! hosts and CLIs, and the benches that print how long something took. All of them are
//! `#[ignore]`d, and this module panics in a test binary that runs without `--ignored`, so no test
//! of an ordinary run reads the time or sleeps. Those wait on [`signal`](crate::signal).

use std::time::{Duration, Instant};

/// Real time since it was started. Its test must be `#[ignore]`d.
#[derive(Clone, Copy, Debug)]
pub struct Stopwatch(Instant);

impl Stopwatch {
    #[expect(clippy::disallowed_methods, reason = "the one real clock, for runs by hand only")]
    pub fn start() -> Self {
        assert_by_hand();
        Self(Instant::now())
    }

    #[expect(clippy::disallowed_methods, reason = "the one real clock, for runs by hand only")]
    pub fn elapsed(self) -> Duration {
        self.0.elapsed()
    }

    pub fn millis(self) -> f64 {
        self.elapsed().as_secs_f64() * 1000.0
    }
}

/// Lets `duration` of real time pass between two frames of a live check, whose hosts give no
/// signal. Its test must be `#[ignore]`d.
#[expect(clippy::disallowed_methods, reason = "the one sleep, for runs by hand only")]
pub fn pause(duration: Duration) {
    assert_by_hand();
    std::thread::sleep(duration);
}

fn assert_by_hand() {
    assert!(
        std::env::args().any(|argument| argument == "--ignored" || argument == "--include-ignored"),
        "a test of an ordinary run reached for the wall clock: wait on cv_testkit::signal, or \
         ignore the test with a reason and run it by hand"
    );
}

#[cfg(test)]
mod tests {
    use super::Stopwatch;

    #[test]
    #[should_panic(expected = "reached for the wall clock")]
    fn an_ordinary_run_gets_no_clock() {
        Stopwatch::start();
    }
}
