//! The schedule's rules as a value: which leases count, the intervals, the window and away rules,
//! the quota guard and the idle ceiling ([`Schedule::unseen`], the app's). A visible window counts
//! as seen, focused or not; one that is not visible keeps its leased lists current at
//! [`UNSEEN_INTERVAL`] (D10).

use std::time::Duration;

use review_core::listing::Rank;

use super::Presence;
use crate::lists::UnitFacts;

/// A shown card's interval with a token (D8); the pages' walkthroughs pump exactly this long.
pub const LIST_INTERVAL: Duration = Duration::from_secs(120);
/// The same without a token.
const ANONYMOUS_INTERVAL: Duration = Duration::from_secs(300);
/// A lease that appears loads a unit whose answer is older than this.
const ON_LEASE: Duration = Duration::from_secs(20);
/// Loads due by age start this far apart, so a return after a while catches up without a burst.
const STAGGER: Duration = Duration::from_millis(200);
/// Intervals stretch by up to this share, so loads of many units drift apart (D8).
const INTERVAL_JITTER: f64 = 0.10;
/// Retries move by up to this share either way (D11).
const RETRY_JITTER: f64 = 0.20;
/// A window that is not visible (minimized, or covered where the system says so) keeps its leased
/// lists current at this interval at least (D10); the away steps apply on top.
pub const UNSEEN_INTERVAL: Duration = Duration::from_secs(300);
/// No input for 30 min: 300 s; for 2 h: 900 s (D8).
const AWAY: [Away; 2] = [
    Away { after: Duration::from_mins(30), interval: Duration::from_secs(300) },
    Away { after: Duration::from_hours(2), interval: Duration::from_mins(15) },
];
/// List requests per connection and hour an idle window may send (D26).
const CEILING_PER_HOUR: u32 = 1_000;

const HOUR: f64 = 3_600.0;

/// After this long without input, a unit's interval is at least `interval`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Away {
    pub after: Duration,
    pub interval: Duration,
}

/// The schedule's rules (module doc).
#[derive(Debug, Clone, PartialEq)]
pub struct Schedule {
    pub interval: Duration,
    pub anonymous_interval: Duration,
    /// A lease that appears loads a unit older than this.
    pub on_lease: Duration,
    pub stagger: Duration,
    /// The least urgent lease class that counts (the store's numbers, 0 the most urgent).
    pub counted: u8,
    /// The least interval while the window is not visible; no lease counts as `Visible` then.
    pub unseen_interval: Duration,
    pub away: &'static [Away],
    /// Hold `Soon` and `Background` loads while a host's quota runs low (D15).
    pub quota_guard: bool,
    /// List requests per connection and hour; `Favorite` and `Rest` units stretch to stay under.
    pub ceiling: Option<u32>,
    pub interval_jitter: f64,
    pub retry_jitter: f64,
}

impl Schedule {
    /// The app's schedule: kept lists count, a visible window counts as seen, an unseen one loads
    /// slowly, the away steps, the quota guard and the idle ceiling hold, and intervals drift apart
    /// by up to 10 %.
    pub fn unseen() -> Self {
        Self {
            interval: LIST_INTERVAL,
            anonymous_interval: ANONYMOUS_INTERVAL,
            on_lease: ON_LEASE,
            stagger: STAGGER,
            counted: u8::MAX,
            unseen_interval: UNSEEN_INTERVAL,
            away: &AWAY,
            quota_guard: true,
            ceiling: Some(CEILING_PER_HOUR),
            interval_jitter: INTERVAL_JITTER,
            retry_jitter: RETRY_JITTER,
        }
    }

    /// Whether a lease of `class` keeps its units current.
    pub fn counts(&self, class: u8) -> bool {
        class <= self.counted
    }

    /// The interval of a connection's units before the idle ceiling.
    pub(super) fn interval_for(
        &self,
        has_token: bool,
        presence: Presence,
        mono: Duration,
    ) -> Duration {
        let mut interval = if has_token { self.interval } else { self.anonymous_interval };
        if !presence.visible {
            interval = interval.max(self.unseen_interval);
        }
        let idle = mono.saturating_sub(presence.last_input);
        for away in self.away.iter().filter(|away| idle >= away.after) {
            interval = interval.max(away.interval);
        }
        interval
    }

    /// How many away steps the owner's time without input has crossed at `mono`: the only part of
    /// the last input the decisions depend on.
    pub fn away_step(&self, presence: Presence, mono: Duration) -> usize {
        let idle = mono.saturating_sub(presence.last_input);
        self.away.iter().filter(|away| idle >= away.after).count()
    }

    /// The monotonic time the next away step is crossed without input, when one is left.
    pub fn next_away(&self, presence: Presence, mono: Duration) -> Option<Duration> {
        let idle = mono.saturating_sub(presence.last_input);
        self.away
            .iter()
            .filter(|away| idle < away.after)
            .map(|away| presence.last_input.saturating_add(away.after))
            .min()
    }

    /// The interval of a connection's `Favorite` and `Rest` units under the idle ceiling, when its
    /// counted `units` share `base`: `Mine` and `Named` units keep `base` and the others share
    /// what is left of the ceiling (D26; 92 units at 120 s give the 90 others 345 s).
    pub(super) fn stretched(&self, base: Duration, units: &[&UnitFacts]) -> Duration {
        let Some(ceiling) = self.ceiling else {
            return base;
        };
        let count = |is_kept: bool| {
            let found = units
                .iter()
                .filter(|facts| matches!(facts.unit.rank, Rank::Mine | Rank::Named) == is_kept)
                .count();
            f64::from(u32::try_from(found).unwrap_or(u32::MAX))
        };
        let (kept, others) = (count(true), count(false));
        let per_unit = HOUR / base.as_secs_f64().max(f64::EPSILON);
        let ceiling = f64::from(ceiling);
        if (kept + others) * per_unit <= ceiling {
            return base;
        }
        let left = (ceiling - kept * per_unit).max(1.0);
        base.max(Duration::from_secs_f64(others * HOUR / left))
    }
}
