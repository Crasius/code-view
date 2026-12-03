//! The list policy: which unit loads now, in which request class, and why the others do not.
//!
//! A pure function ([`decide`]) of the store's unit facts, the leases' classes, the window's
//! [`Presence`], each host's pause and quota ([`Hosts`]), the clock's two times ([`Now`]) and the
//! schedule's rules ([`Schedule`]). It reads no clock, sends nothing and keeps no state: the engine
//! (`engine.rs`) keeps what lasts between ticks (when a lease appeared, which loads fly, when the
//! last paced load started) and hands it in.
//!
//! The rules, in the order they are asked for one unit:
//!
//! 1. A unit no lease reaches is never loaded: a shown card's ([`SHOWN`]), a kept list's ([`KEPT`])
//!    or the last-used other state's ([`BACKGROUND`]). Nor is a unit of a held connection
//!    (`ConnectionFacts::is_held`, a token renewal runs): its lease stays, so the release loads
//!    only what is due by the other rules.
//! 2. A unit whose fetch flies waits for it: a refresh asked for meanwhile stays pending in the
//!    store and is honoured after the fetch ends, never dropped.
//! 3. A visible window counts as seen, focused or not. One that is not visible loads its leased
//!    units at [`UNSEEN_INTERVAL`] at least and no lease counts as `Visible`; once it is visible
//!    again, what is older than its interval comes due by rule 7, staggered. The owner's own want
//!    is asked before this rule, after rule 4, in the class of a user's ask.
//! 4. A limit counts no failure and waits while the gate's pause for the unit's connection and API
//!    is in force, however that pause ends (a probe of any request, its own end); the host's time
//!    it named only labels the wait. With no pause in force it is retried once the first retry step
//!    passed since the failure; an armed probe lets it carry the probe.
//! 5. A pending want wins over "fresh"; the owner's own want also retries a failure that is not
//!    retried on its own.
//! 6. A network or server failure is retried after 5 s, 15 s and 60 s, then at the interval, each
//!    +-20 % ([`Schedule::retry_jitter`]). The units that failed in one request retry together:
//!    from the last of their failures, with one jitter per request, so they share a request again.
//!    An answer of another unit of the same connection and API to a request sent after the unit's
//!    first failure in a row wakes it at once, once per streak: a unit that failed again after
//!    that follows its steps (`policy/retry.rs`). Once the steps are used up, a request whose
//!    every unit failed (the host down, or one unit failing the shared request) is asked again
//!    unit by unit once (`engine.rs`). An undecodable answer is asked again at the interval,
//!    without the steps. A refused token, a missing listing and an unsupported one wait for the
//!    owner; saving the connection's sign-in again (`ListStore::forget_refusals`) drops a refused
//!    token's failure and asks for one load, and a refusal that a fetch sent before that save
//!    lands afterwards is retried once.
//! 7. A lease that appears loads a unit whose answer arrived more than 20 s ago, and a copy saved
//!    by an earlier run whatever its age; otherwise a unit is due once its interval passed since
//!    its answer was asked for (since it arrived when no ask time is known, as in an older saved
//!    copy), so the units of one request come due together, stretched by the schedule's jitter,
//!    one per connection, so the units asked together stay together (a unit never loads more
//!    often than its interval), or when its ask or answer
//!    time lies in the future (the wall clock was set back). A failure dated in the future is
//!    retried now; a limit dated so waits only for the gate's pause, which counts on the monotonic
//!    clock (D22). The store takes the answer of such a load although its ask is older than the
//!    one held (`units.rs`), and a lease dated after now loads nothing by its appearance, so the
//!    unit loads once and is fresh again.
//!
//! The policy reads the gate's pause only at a tick; the engine decides again at the tick after a
//! pause it saw ended or had its probe move, so a unit held by a limit goes on at once.
//!
//! Then the due loads are ordered (class first; inside a class rank `Mine` > `Named` > `Favorite` >
//! `Rest`, then the oldest answer, then first come, then the unit's id, its connection's id and
//! digest, so the order is total) and pass the rules that span units: a paused
//! host lets one load through while "Retry now" has armed its probe and no request carries it yet
//! (`http::ProbeState::Armed`), and nothing while the probe is out; the quota guard holds `Soon`
//! and `Background` loads until the reset; the in-flight bound per connection and kind; loads due
//! by age start [`Schedule::stagger`] apart, so a return after a while catches up without a burst,
//! except a unit that rides along in a request already let through and with room
//! (`ListUnit::batch`).
//!
//! Every number here is ours unless a comment cites a host's documentation.

mod cross;
mod inputs;
mod retry;
mod schedule;

use std::collections::HashMap;
use std::time::Duration;

use review_core::WallTime;
use review_core::http::Class;
use review_core::listing::{ErrorKind, Mode, Rank};

use self::cross::cross;
pub(crate) use self::retry::is_past_the_steps;
use self::retry::{Failures, limit_wait, retry};
use super::entry::{ConnectionStamp, UnitKey};
use super::store::UnitFacts;
use super::units::Origin;

pub use inputs::{ConnectionFacts, Gate, Hosts, Inputs, Now, Paused, Presence, Quota};
pub use schedule::{Away, LIST_INTERVAL, Schedule, UNSEEN_INTERVAL};

/// A lease's class as the store numbers it (0 the most urgent, `units.rs`): a shown card.
pub const SHOWN: u8 = 1;
/// A kept list: the overview and the Favorites lane behind another page, the repository lists used
/// last (the one behind the open pull request among them).
pub const KEPT: u8 = 2;
/// A page's last-used other state filter, kept current in the background.
pub const BACKGROUND: u8 = 3;

/// The request class of a store class (0 the most urgent); the one place the store's numbers meet
/// the gate's classes.
pub fn class_of(rank: u8) -> Class {
    match rank {
        0 => Class::User,
        1 => Class::Visible,
        2 => Class::Soon,
        _ => Class::Background,
    }
}

/// What becomes of one unit now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Load it now. The engine copies `mode` into the unit's request.
    Load { class: Class, mode: Mode, cause: Cause },
    /// Due at `until`, not before.
    Wait { until: WallTime, reason: Reason },
    /// Not due; a change of the store or the window decides again.
    Skip { reason: Reason },
}

/// Why a unit loads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    /// A want is pending: the owner's refresh, or a write that asks for a later answer.
    Asked,
    /// A lease reached it and its answer is older than [`Schedule::on_lease`], or it has none.
    Appeared,
    /// Its answer is older than its interval, or dated in the future.
    Due,
    /// Its last fetch failed and the retry is due.
    Retry,
    /// The one request "Retry now" lets through a paused host.
    Probe,
}

/// Why a unit does not load now: the words the chip and the journal choose from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Reason {
    NotLeased,
    /// Its connection is held until released (rule 1).
    Held,
    Fresh,
    /// The host asked to wait (a limit answer or the gate's pause).
    WaitingForHost,
    /// Our quota guard holds it until the reset.
    Slowed,
    RetryAt,
    InFlight,
    /// The connection's in-flight bound for its kind is reached.
    BoundReached,
    /// Loads due by age start [`Schedule::stagger`] apart.
    Staggered,
    NotRetried(Refusal),
}

/// Why a failed unit waits for the owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Refusal {
    SignIn,
    NotFound,
    Unsupported,
}

/// One unit's decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decided {
    pub key: UnitKey,
    pub decision: Decision,
}

/// Decides every unit: the loads first, in the order to start them, then the rest.
pub fn decide(inputs: &Inputs<'_>) -> Vec<Decided> {
    let failures = Failures::of(inputs.units);
    let intervals = intervals(inputs);
    let mut due = Vec::new();
    let mut rest = Vec::new();
    for facts in inputs.units {
        match unit(inputs, facts, &failures, &intervals) {
            Ok(candidate) => due.push(candidate),
            Err(decision) => rest.push(Decided { key: facts.key.clone(), decision }),
        }
    }
    due.sort_by(|a, b| a.order().cmp(&b.order()));
    let (mut loads, held): (Vec<Decided>, Vec<Decided>) = cross(inputs, due)
        .into_iter()
        .partition(|decided| matches!(decided.decision, Decision::Load { .. }));
    loads.extend(held);
    loads.extend(rest);
    loads
}

/// A unit due now, before the rules that span units.
struct Candidate<'a> {
    facts: &'a UnitFacts,
    /// The store's class number, 0 the most urgent.
    class: u8,
    cause: Cause,
    /// Since when it is due: first come goes first.
    since: WallTime,
}

impl Candidate<'_> {
    /// Total: the store hands the units out in a hash map's order, so a tie would let a different
    /// unit through per process.
    fn order(&self) -> (u8, Rank, i64, WallTime, &str, &str, &str) {
        let answered = self.facts.answered_at.map_or(i64::MIN, WallTime::unix_millis);
        let UnitKey { connection, unit } = &self.facts.key;
        let (rank, since) = (self.facts.unit.rank, self.since);
        (self.class, rank, answered, since, unit.as_str(), &connection.id, &connection.digest)
    }
}

/// The interval of each counted unit: the connection's base, slowed while the window is unseen
/// or the owner is away, stretched under the idle ceiling for `Favorite` and `Rest` units, for
/// `Mine` and `Named` ones too once those alone would leave the others less than the longest
/// stretch, and evenly for all of them once all at that stretch would exceed the ceiling; the
/// background's units share what the shown and kept ones leave of it (`Schedule::shares`).
fn intervals<'a>(inputs: &Inputs<'a>) -> HashMap<&'a UnitKey, Duration> {
    let schedule = inputs.schedule;
    let mut by_connection: HashMap<&ConnectionStamp, Vec<&UnitFacts>> = HashMap::new();
    for facts in inputs.units {
        if facts.class.is_some_and(|class| schedule.counts(class)) {
            by_connection.entry(&facts.key.connection).or_default().push(facts);
        }
    }
    let mut intervals = HashMap::new();
    for (connection, units) in by_connection {
        let has_token = inputs.hosts.connection(connection).has_token;
        let base = schedule.interval_for(has_token, inputs.presence, inputs.now.mono);
        let (background, seen): (Vec<&UnitFacts>, Vec<&UnitFacts>) = units
            .into_iter()
            .partition(|facts| facts.class.is_some_and(|class| class >= BACKGROUND));
        let shares = schedule.shares(base, &seen, background.len());
        for facts in seen {
            let is_kept_rate = matches!(facts.unit.rank, Rank::Mine | Rank::Named);
            let interval = if is_kept_rate { shares.kept } else { shares.stretched };
            intervals.insert(&facts.key, interval);
        }
        for facts in background {
            intervals.insert(&facts.key, shares.background);
        }
    }
    intervals
}

/// Rules 1 to 7 of the module doc for one unit: a candidate, or why not.
fn unit<'a>(
    inputs: &Inputs<'_>,
    facts: &'a UnitFacts,
    failures: &Failures<'_>,
    intervals: &HashMap<&UnitKey, Duration>,
) -> Result<Candidate<'a>, Decision> {
    let (schedule, now) = (inputs.schedule, inputs.now);
    let skip = |reason| Decision::Skip { reason };
    let lease = facts.class.filter(|class| schedule.counts(*class));
    let (Some(lease), Some(&interval)) = (lease, intervals.get(&facts.key)) else {
        return Err(skip(Reason::NotLeased));
    };
    if inputs.in_flight.contains(&facts.key) {
        return Err(skip(Reason::InFlight));
    }
    if inputs.hosts.connection(&facts.key.connection).is_held {
        return Err(skip(Reason::Held));
    }
    let candidate = |class, cause, since| Ok(Candidate { facts, class, cause, since });
    if let Some(error) = &facts.error
        && error.kind == ErrorKind::RateLimited
    {
        limit_wait(inputs, facts, error)?;
    }
    if let Some(pending) = facts.pending.filter(|pending| pending.want.by_user) {
        return candidate(0, Cause::Asked, pending.not_before);
    }
    // While the window is not visible no lease counts as `Visible` (D10).
    let lease = if inputs.presence.visible { lease } else { lease.max(KEPT) };
    if let Some(error) = &facts.error {
        let since = retry(inputs, facts, error, interval, failures)?;
        return candidate(lease, Cause::Retry, since);
    }
    if let Some(pending) = facts.pending {
        return candidate(lease.min(pending.want.class), Cause::Asked, pending.not_before);
    }
    let appeared = inputs.leased_at.get(&facts.key).copied();
    let Some(answered) = facts.answered_at else {
        return candidate(lease, Cause::Appeared, appeared.unwrap_or(now.wall));
    };
    // A lease that appeared after now appeared before the wall clock was set back: the answers
    // since are not older than it, however they compare (D22).
    let is_older_than_lease =
        |appeared| appeared <= now.wall && answered.plus(schedule.on_lease) <= appeared;
    if let Some(appeared) = appeared
        && (facts.origin == Some(Origin::Restored) || is_older_than_lease(appeared))
    {
        return candidate(lease, Cause::Appeared, appeared);
    }
    // From the ask: the units of one request come due together, whenever each answer landed.
    let asked = facts.asked_at.unwrap_or(answered);
    let drawn = fraction(inputs.seed, &facts.key.connection);
    let due = asked.plus(interval.mul_f64(1.0 + schedule.interval_jitter * drawn));
    // An ask or an answer dated in the future means the wall clock was set back: due now (D22).
    if asked > now.wall || answered > now.wall || due <= now.wall {
        return candidate(lease, Cause::Due, due.min(now.wall));
    }
    Err(Decision::Wait { until: due, reason: Reason::Fresh })
}

/// A number in [0, 1] from the seed and the connection: one for all its units, so the units of a
/// card, asked together, come due together, while connections drift apart; the same inputs give
/// the same number, so a waiting unit's time does not move between ticks.
fn fraction(seed: u64, connection: &ConnectionStamp) -> f64 {
    spread(seed, connection.id.bytes())
}

/// A number in [0, 1] from the seed and `bytes`, the same for the same inputs.
fn spread(seed: u64, bytes: impl Iterator<Item = u8>) -> f64 {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0100_0000_01b3;
    let hash = bytes
        .chain(seed.to_le_bytes())
        .fold(FNV_OFFSET, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(FNV_PRIME));
    // splitmix64's finaliser spreads the FNV hash over the high bits.
    let mut mixed = hash ^ (hash >> 30);
    mixed = mixed.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    mixed ^= mixed >> 27;
    mixed = mixed.wrapping_mul(0x94d0_49bb_1331_11eb);
    mixed ^= mixed >> 31;
    let high = u32::try_from(mixed >> 32).unwrap_or(u32::MAX);
    f64::from(high) / f64::from(u32::MAX)
}

#[cfg(test)]
#[path = "policy_tests.rs"]
mod tests;
