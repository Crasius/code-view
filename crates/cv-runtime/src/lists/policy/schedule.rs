//! The schedule's rules as a value: which leases count, the intervals, the window and away rules,
//! the quota guard and the idle ceiling. [`Schedule::today`] is today's behaviour; wave 4 switches
//! to [`Schedule::unseen`] by handing the engine that value, without a change to the policy.

use std::time::Duration;

use review_core::listing::Rank;

use super::{Presence, SHOWN};
use crate::lists::UnitFacts;

/// A shown card's interval with a token (D8); the pages' walkthroughs pump exactly this long.
pub const LIST_INTERVAL: Duration = Duration::from_secs(120);
/// The same without a token (today's `ANONYMOUS_LIST_INTERVAL`).
const ANONYMOUS_INTERVAL: Duration = Duration::from_secs(300);
/// A lease that appears loads a unit whose answer is older than this.
const ON_LEASE: Duration = Duration::from_secs(20);
/// Loads due by age start this far apart (today's `CATCH_UP_STAGGER`).
const STAGGER: Duration = Duration::from_millis(200);
/// Intervals stretch by up to this share, so loads of many units drift apart (D8).
const INTERVAL_JITTER: f64 = 0.10;
/// Retries move by up to this share either way (D11).
const RETRY_JITTER: f64 = 0.20;
/// A window that is not visible loads at this interval (D10).
const UNSEEN_INTERVAL: Duration = Duration::from_secs(300);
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

/// What loads while the window is not seen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unseen {
    /// Nothing, unless the window is focused and visible (today).
    Stop,
    /// A visible window counts as seen, focused or not; one that is not visible loads at this
    /// interval at least, and no lease counts as `Visible` (D10).
    Slow(Duration),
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
    pub unseen: Unseen,
    pub away: &'static [Away],
    /// Hold `Soon` and `Background` loads while a host's quota runs low (D15).
    pub quota_guard: bool,
    /// List requests per connection and hour; `Favorite` and `Rest` units stretch to stay under.
    pub ceiling: Option<u32>,
    pub interval_jitter: f64,
    pub retry_jitter: f64,
}

impl Schedule {
    /// Today's behaviour: only shown cards' leases count, nothing loads unless the window is
    /// focused and visible, 120 s with a token and 300 s without, with no jitter.
    pub fn today() -> Self {
        Self {
            interval: LIST_INTERVAL,
            anonymous_interval: ANONYMOUS_INTERVAL,
            on_lease: ON_LEASE,
            stagger: STAGGER,
            counted: SHOWN,
            unseen: Unseen::Stop,
            away: &[],
            quota_guard: false,
            ceiling: None,
            // Today's beat has none: a list shown for exactly one interval loads again.
            interval_jitter: 0.0,
            retry_jitter: RETRY_JITTER,
        }
    }

    /// Wave 4: kept lists count, a visible window counts as seen, an unseen one loads slowly,
    /// the away steps, the quota guard and the idle ceiling hold, and intervals drift apart by
    /// up to 10 %.
    pub fn unseen() -> Self {
        Self {
            counted: u8::MAX,
            unseen: Unseen::Slow(UNSEEN_INTERVAL),
            away: &AWAY,
            quota_guard: true,
            ceiling: Some(CEILING_PER_HOUR),
            interval_jitter: INTERVAL_JITTER,
            ..Self::today()
        }
    }

    /// Whether a lease of `class` keeps its units current.
    pub fn counts(&self, class: u8) -> bool {
        class <= self.counted
    }

    /// Whether anything loads in a window that looks like `presence`.
    pub(super) fn may_load(&self, presence: Presence) -> bool {
        match self.unseen {
            Unseen::Stop => presence.visible && presence.focused,
            Unseen::Slow(_) => true,
        }
    }

    /// The interval of a connection's units before the idle ceiling.
    pub(super) fn interval_for(
        &self,
        has_token: bool,
        presence: Presence,
        mono: Duration,
    ) -> Duration {
        let mut interval = if has_token { self.interval } else { self.anonymous_interval };
        if let Unseen::Slow(slow) = self.unseen
            && !presence.visible
        {
            interval = interval.max(slow);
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
