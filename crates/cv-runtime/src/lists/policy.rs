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
//! 1. A unit no lease reaches is never loaded; under [`Schedule::today`] only the leases of shown
//!    cards count.
//! 2. A unit whose fetch flies waits for it: a refresh asked for meanwhile stays pending in the
//!    store and is honoured after the fetch ends, never dropped.
//! 3. Under [`Schedule::today`] nothing is due while the window is not focused and visible; under
//!    [`Schedule::unseen`] a window that is not visible loads at the slow interval, no lease counts
//!    as `Visible`, and a visible, unfocused window counts as seen.
//! 4. A limit counts no failure and waits while the gate's pause for the unit's connection and API
//!    is in force, however that pause ends (a probe of any request, its own end); the host's time
//!    it named only labels the wait. With no pause in force it is retried once the first retry step
//!    passed since the failure; an armed probe lets it carry the probe.
//! 5. A pending want wins over "fresh"; the owner's own want also retries a failure that is not
//!    retried on its own.
//! 6. A network or server failure is retried after 5 s, 15 s and 60 s, then at the interval, each
//!    +-20 % ([`Schedule::retry_jitter`]); an answer of another unit of the same connection and API
//!    after the failure wakes it at once. A refused token, a missing listing, an unsupported or
//!    undecodable one wait for the owner.
//! 7. A lease that appears loads a unit older than 20 s; otherwise a unit is due when its answer is
//!    older than its interval (plus up to 10 % jitter, so a unit never loads more often than its
//!    interval), or when its answer time lies in the future (the wall clock was set back). A
//!    failure dated in the future is retried now; a limit dated so waits only for the gate's
//!    pause, which counts on the monotonic clock (D22).
//!
//! The policy reads the gate's pause only at a tick; the engine decides again at the tick after a
//! pause it saw ended or had its probe armed, so a unit held by a limit goes on at once.
//!
//! Then the due loads are ordered (class first; inside a class rank `Mine` > `Named` > `Favorite` >
//! `Rest`, then the oldest answer, then first come) and pass the rules that span units: a paused
//! host lets one armed probe through and nothing else; the quota guard holds `Soon` and
//! `Background` loads until the reset; the in-flight bound per connection and kind; loads due by
//! age start [`Schedule::stagger`] apart, so a return after a while catches up without a burst.
//!
//! Known limit: the gate's `http::Pause::is_probing` is true both while "Retry now" has armed its
//! probe and while that probe flies. The policy cannot tell the two apart, so while another
//! caller's probe flies it may decide one `Probe` load of its own; that load meets the pause inside
//! `http::without_waiting`, fails at once and stores a limit on its unit (rule 4). Telling armed
//! from sent needs a field in `review_core::http::Pause`.
//!
//! Every number here is ours unless a comment cites a host's documentation.

mod inputs;
mod schedule;

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use review_core::http::{Api, Class};
use review_core::listing::{ErrorKind, Mode, Rank, UnitKind};
use review_core::{ProviderKind, WallTime};

use super::entry::{ConnectionStamp, UnitKey};
use super::store::UnitFacts;
use super::units::UnitError;

pub use inputs::{ConnectionFacts, Gate, Hosts, Inputs, Now, Paused, Presence, Quota};
pub use schedule::{Away, Schedule, Unseen};

/// The waits after the first, second and third network or server failure in a row (D11); from
/// the fourth on, the unit's interval.
const RETRY_DELAYS: [Duration; 3] =
    [Duration::from_secs(5), Duration::from_secs(15), Duration::from_secs(60)];

/// A lease's class as the store numbers it (0 the most urgent, `units.rs`): a shown card.
pub const SHOWN: u8 = 1;
/// A kept list: the overview behind another page, the list behind the open pull request.
pub const KEPT: u8 = 2;

/// Our in-flight bound for owner, group and project units of one connection (plan, section 4).
const UNITS_IN_FLIGHT: usize = 3;
/// The same for Azure DevOps project units: its documented budget is the tightest of the three
/// hosts (200 TSTU per five minutes), and a project listing is its heaviest request.
const AZURE_PROJECTS_IN_FLIGHT: usize = 2;

/// Below this share of a reported quota, in percent, `Soon` and `Background` loads wait for the
/// reset (D15). The plan's second step at 5 % stops the same two classes, so one bound covers it.
const QUOTA_GUARD_PERCENT: u64 = 20;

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
    Fresh,
    NotVisible,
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
    let woken = answered_by_host(inputs.units);
    let intervals = intervals(inputs);
    let mut due = Vec::new();
    let mut rest = Vec::new();
    for facts in inputs.units {
        match unit(inputs, facts, &woken, &intervals) {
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
    fn order(&self) -> (u8, Rank, i64, WallTime, &str) {
        let answered = self.facts.answered_at.map_or(i64::MIN, WallTime::unix_millis);
        (self.class, self.facts.unit.rank, answered, self.since, self.facts.key.unit.as_str())
    }
}

/// The newest answer per connection and API: a failure older than it was a passing problem.
fn answered_by_host(units: &[UnitFacts]) -> HashMap<(&ConnectionStamp, Api), WallTime> {
    let mut newest: HashMap<(&ConnectionStamp, Api), WallTime> = HashMap::new();
    for facts in units {
        let Some(answered) = facts.answered_at else {
            continue;
        };
        let held = newest.entry((&facts.key.connection, facts.unit.api)).or_insert(answered);
        *held = (*held).max(answered);
    }
    newest
}

/// The interval of each counted unit: the connection's base, slowed while the window is unseen
/// or the owner is away, stretched under the idle ceiling for `Favorite` and `Rest` units.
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
        let stretched = schedule.stretched(base, &units);
        for facts in units {
            let is_kept_rate = matches!(facts.unit.rank, Rank::Mine | Rank::Named);
            let interval = if is_kept_rate { base } else { stretched };
            intervals.insert(&facts.key, interval);
        }
    }
    intervals
}

/// Rules 1 to 7 of the module doc for one unit: a candidate, or why not.
fn unit<'a>(
    inputs: &Inputs<'_>,
    facts: &'a UnitFacts,
    woken: &HashMap<(&ConnectionStamp, Api), WallTime>,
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
    if !schedule.may_load(inputs.presence) {
        return Err(skip(Reason::NotVisible));
    }
    // While the window is not visible no lease counts as `Visible` (D10).
    let lease = if inputs.presence.visible { lease } else { lease.max(KEPT) };
    let candidate = |class, cause, since| Ok(Candidate { facts, class, cause, since });
    if let Some(error) = &facts.error
        && error.kind == ErrorKind::RateLimited
    {
        limit_wait(inputs, facts, error)?;
    }
    if let Some(pending) = facts.pending.filter(|pending| pending.want.by_user) {
        return candidate(0, Cause::Asked, pending.not_before);
    }
    if let Some(error) = &facts.error {
        let since = retry(inputs, facts, error, interval, woken)?;
        return candidate(lease, Cause::Retry, since);
    }
    if let Some(pending) = facts.pending {
        return candidate(lease.min(pending.want.class), Cause::Asked, pending.not_before);
    }
    let appeared = inputs.leased_at.get(&facts.key).copied();
    let Some(answered) = facts.answered_at else {
        return candidate(lease, Cause::Appeared, appeared.unwrap_or(now.wall));
    };
    if let Some(appeared) = appeared
        && answered.plus(schedule.on_lease) <= appeared
    {
        return candidate(lease, Cause::Appeared, appeared);
    }
    let spread = fraction(inputs.seed, facts, answered.unix_millis());
    let due = answered.plus(interval.mul_f64(1.0 + schedule.interval_jitter * spread));
    if answered > now.wall || due <= now.wall {
        return candidate(lease, Cause::Due, due.min(now.wall));
    }
    Err(Decision::Wait { until: due, reason: Reason::Fresh })
}

/// When a failed unit is due again (rule 6 of the module doc), or why it waits.
fn retry(
    inputs: &Inputs<'_>,
    facts: &UnitFacts,
    error: &UnitError,
    interval: Duration,
    woken: &HashMap<(&ConnectionStamp, Api), WallTime>,
) -> Result<WallTime, Decision> {
    let now = inputs.now.wall;
    let refusal = match error.kind {
        // No pause holds it any more (`limit_wait` checked it): the refused load goes again.
        ErrorKind::RateLimited => return Ok(error.at.plus(RETRY_DELAYS[0]).min(now)),
        ErrorKind::Network | ErrorKind::Server => {
            let at = error.at.plus(retry_delay(inputs, facts, interval));
            // A failure dated in the future (the wall clock was set back) is due now (D22).
            if is_woken(woken, facts, error) || error.at > now || at <= now {
                return Ok(at.min(now));
            }
            return Err(Decision::Wait { until: at, reason: Reason::RetryAt });
        }
        ErrorKind::Access => Refusal::SignIn,
        ErrorKind::NotFound => Refusal::NotFound,
        ErrorKind::Unsupported | ErrorKind::Decode => Refusal::Unsupported,
    };
    Err(Decision::Skip { reason: Reason::NotRetried(refusal) })
}

/// Rule 4 of the module doc for a unit whose last fetch met a limit: whether it waits now. It waits
/// while the gate's pause for its connection and API is in force, labelled with the host's time
/// while that lies ahead (the pause's end otherwise); an armed probe lets it on to the rules that
/// span units, which may make it the probe. With no pause in force it waits only for the first
/// retry step after the failure, so a host that answers "limited" without a pause at the gate is
/// asked at most once per step. A limit dated in the future (the wall clock was set back) waits for
/// the gate alone (D22).
fn limit_wait(inputs: &Inputs<'_>, facts: &UnitFacts, error: &UnitError) -> Result<(), Decision> {
    let now = inputs.now.wall;
    let gate = inputs.hosts.gate(&facts.key.connection, facts.unit.api);
    if let Some(pause) = gate.pause.filter(|pause| pause.until > now) {
        if pause.is_probing {
            return Ok(());
        }
        let until = limit_until(error, now).filter(|until| *until > now).unwrap_or(pause.until);
        return Err(Decision::Wait { until, reason: Reason::WaitingForHost });
    }
    let at = error.at.plus(RETRY_DELAYS[0]);
    if error.at > now || at <= now {
        return Ok(());
    }
    Err(Decision::Wait { until: at, reason: Reason::RetryAt })
}

/// The host's time a limit named. A limit dated in the future (the wall clock was set back) names
/// no time on this clock.
fn limit_until(error: &UnitError, now: WallTime) -> Option<WallTime> {
    if error.at > now {
        return None;
    }
    error.until()
}

/// Another unit of the same connection and API answered after `error`.
fn is_woken(
    woken: &HashMap<(&ConnectionStamp, Api), WallTime>,
    facts: &UnitFacts,
    error: &UnitError,
) -> bool {
    woken.get(&(&facts.key.connection, facts.unit.api)).is_some_and(|answered| *answered > error.at)
}

/// The wait after the unit's failures in a row: 5 s, 15 s, 60 s, then the interval, +-jitter.
fn retry_delay(inputs: &Inputs<'_>, facts: &UnitFacts, interval: Duration) -> Duration {
    let index = usize::try_from(facts.failures.saturating_sub(1)).unwrap_or(usize::MAX);
    let delay = RETRY_DELAYS.get(index).copied().unwrap_or(interval);
    let spread = 2.0 * fraction(inputs.seed, facts, i64::from(facts.failures)) - 1.0;
    delay.mul_f64(1.0 + inputs.schedule.retry_jitter * spread)
}

/// A number in [0, 1] from the seed, the unit and `salt`: the same inputs give the same number,
/// so a waiting unit's time does not move between ticks.
fn fraction(seed: u64, facts: &UnitFacts, salt: i64) -> f64 {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0100_0000_01b3;
    let bytes = facts
        .key
        .connection
        .id
        .bytes()
        .chain(facts.key.unit.as_str().bytes())
        .chain(salt.to_le_bytes())
        .chain(seed.to_le_bytes());
    let hash =
        bytes.fold(FNV_OFFSET, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(FNV_PRIME));
    // splitmix64's finaliser spreads the FNV hash over the high bits.
    let mut mixed = hash ^ (hash >> 30);
    mixed = mixed.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    mixed ^= mixed >> 27;
    mixed = mixed.wrapping_mul(0x94d0_49bb_1331_11eb);
    mixed ^= mixed >> 31;
    let high = u32::try_from(mixed >> 32).unwrap_or(u32::MAX);
    f64::from(high) / f64::from(u32::MAX)
}

/// The rules that span units, over the candidates in order (module doc).
fn cross(inputs: &Inputs<'_>, due: Vec<Candidate<'_>>) -> Vec<Decided> {
    let now = inputs.now;
    let mut flying: HashMap<(&ConnectionStamp, UnitKind), usize> = HashMap::new();
    let mut probing: HashSet<(&ConnectionStamp, Api)> = HashSet::new();
    for facts in inputs.units.iter().filter(|facts| inputs.in_flight.contains(&facts.key)) {
        *flying.entry((&facts.key.connection, facts.unit.kind)).or_default() += 1;
        probing.insert((&facts.key.connection, facts.unit.api));
    }
    let stagger = inputs.schedule.stagger;
    let mut next_paced = inputs.last_paced.map_or(now.mono, |last| (last + stagger).max(now.mono));
    let mut decided = Vec::with_capacity(due.len());
    for candidate in due {
        let facts = candidate.facts;
        let connection = &facts.key.connection;
        let gate = inputs.hosts.gate(connection, facts.unit.api);
        let mut cause = candidate.cause;
        let decision = 'decision: {
            if let Some(pause) = gate.pause.filter(|pause| pause.until > now.wall) {
                if !pause.is_probing || !probing.insert((connection, facts.unit.api)) {
                    let until = pause.until;
                    break 'decision Decision::Wait { until, reason: Reason::WaitingForHost };
                }
                cause = Cause::Probe;
            }
            if let Some(reset) = guarded(inputs, gate.quota, candidate.class) {
                break 'decision Decision::Wait { until: reset, reason: Reason::Slowed };
            }
            if cause == Cause::Due && next_paced > now.mono {
                let until = now.wall.plus(next_paced.saturating_sub(now.mono));
                next_paced += stagger;
                break 'decision Decision::Wait { until, reason: Reason::Staggered };
            }
            let provider = inputs.hosts.connection(connection).provider;
            if let Some(bound) = bound(provider, facts.unit.kind) {
                let count = flying.entry((connection, facts.unit.kind)).or_default();
                if *count >= bound {
                    break 'decision Decision::Skip { reason: Reason::BoundReached };
                }
                *count += 1;
            }
            if cause == Cause::Due {
                next_paced += stagger;
            }
            Decision::Load { class: class_of(candidate.class), mode: Mode::Full, cause }
        };
        decided.push(Decided { key: facts.key.clone(), decision });
    }
    decided
}

/// The reset a `Soon` or `Background` load waits for, when the quota guard holds it.
fn guarded(inputs: &Inputs<'_>, quota: Option<Quota>, class: u8) -> Option<WallTime> {
    let is_optional = class >= KEPT;
    if !inputs.schedule.quota_guard || !is_optional {
        return None;
    }
    let quota = quota?;
    let (limit, reset) = (quota.limit?, quota.reset?);
    let is_low = quota.remaining.saturating_mul(100) < limit.saturating_mul(QUOTA_GUARD_PERCENT);
    (is_low && reset > inputs.now.wall).then_some(reset)
}

/// Our in-flight bound for units of `kind` of one connection; `None`: the gate's own bound only.
fn bound(provider: ProviderKind, kind: UnitKind) -> Option<usize> {
    match (provider, kind) {
        (ProviderKind::AzureDevOps, UnitKind::Project) => Some(AZURE_PROJECTS_IN_FLIGHT),
        (_, UnitKind::Owner | UnitKind::Group | UnitKind::Project) => Some(UNITS_IN_FLIGHT),
        (_, UnitKind::Role | UnitKind::Reach | UnitKind::Repository) => None,
    }
}

#[cfg(test)]
#[path = "policy_tests.rs"]
mod tests;
