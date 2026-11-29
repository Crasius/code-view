//! The stop that hangs: Stop asks the CLI to end its turn, and the turn's end normally follows. A
//! CLI that never sends it would keep the question running; once [`STOP_GRACE_SECONDS`] passed
//! the app ends the process itself (`Assistant::settle_stop`). The clock is egui's input time
//! (`Services::now`), so the walkthroughs move it with simulated frames, never the wall clock.

/// How long a stopped turn may take to end before the app ends the process; our own budget.
pub(crate) const STOP_GRACE_SECONDS: f64 = 10.0;

/// When Stop was asked, while its turn's end is awaited.
#[derive(Debug, Default)]
pub(crate) struct StopGrace {
    asked_at: Option<f64>,
}

impl StopGrace {
    /// Stop was asked at `now`. A Stop asked again while one is awaited keeps the first time:
    /// pressing it again never puts the end of the process off.
    pub(crate) fn ask(&mut self, now: f64) {
        self.asked_at.get_or_insert(now);
    }

    /// The turn ended, or the process did: nothing is awaited.
    pub(crate) fn clear(&mut self) {
        self.asked_at = None;
    }

    /// The turn's end did not come in time.
    pub(crate) fn is_over(&self, now: f64) -> bool {
        self.asked_at.is_some_and(|asked| now - asked >= STOP_GRACE_SECONDS)
    }

    /// The seconds left until the grace is over, while a stop is awaited.
    pub(crate) fn remaining(&self, now: f64) -> Option<f64> {
        self.asked_at.map(|asked| (asked + STOP_GRACE_SECONDS - now).max(0.0))
    }
}

#[cfg(test)]
mod tests {
    use super::{STOP_GRACE_SECONDS, StopGrace};

    #[test]
    fn the_grace_is_over_ten_seconds_after_stop_until_cleared() {
        let mut grace = StopGrace::default();
        assert!(!grace.is_over(100.0), "nothing was stopped");
        assert_eq!(grace.remaining(100.0), None);

        grace.ask(100.0);
        grace.ask(108.0);
        assert!(!grace.is_over(109.9));
        assert_eq!(grace.remaining(104.0), Some(STOP_GRACE_SECONDS - 4.0));
        assert!(grace.is_over(110.0), "a second Stop keeps the first time");
        assert_eq!(grace.remaining(120.0), Some(0.0));

        grace.clear();
        assert!(!grace.is_over(120.0), "the turn ended");
        assert_eq!(grace.remaining(120.0), None);
    }
}
