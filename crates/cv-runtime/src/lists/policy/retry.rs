//! Rules 4 and 6 of the module doc of [`super`]: when a failed unit is due again.
//!
//! - A unit is woken by an answer of another unit of its connection and API once per failure
//!   streak: only after its first failure, and only by a request sent after that failure (an
//!   answer of its own batch that landed later proves nothing). A unit that failed again after it
//!   follows its retry steps, so one bad listing is not asked once per answer of its neighbours.
//!   A streak counts per cause: a network or server failure after undecodable answers starts at
//!   the first step and may be woken again; undecodable answers count among themselves.
//! - A refused sign-in waits for the owner, unless a want was made after the refused fetch was
//!   sent (its connection was saved again while it flew): one load serves that want.
//! - Units that failed in one request (one connection, one ask time, as many failures in a row)
//!   retry together: their retry counts from the last of their failures and draws its jitter per
//!   request, not per unit, so they come due at one tick and share a request again.
//! - An answer that could not be decoded is asked again one interval after its ask, never at the
//!   steps and never woken by a neighbour (`decode_retry`); a listing the host does not support
//!   waits for the owner.

use std::collections::HashMap;
use std::time::Duration;

use review_core::WallTime;
use review_core::http::Api;
use review_core::listing::ErrorKind;

use super::{Decision, Inputs, Reason, Refusal, spread};
use crate::lists::entry::ConnectionStamp;
use crate::lists::store::UnitFacts;
use crate::lists::units::UnitError;

/// The waits after the first, second and third network or server failure in a row (D11); from
/// the fourth on, the unit's interval.
const RETRY_DELAYS: [Duration; 3] =
    [Duration::from_secs(5), Duration::from_secs(15), Duration::from_secs(60)];

/// One failed request: its connection, its ask time and the failures in a row of its units.
type Request<'a> = (&'a ConnectionStamp, WallTime, u32);

/// Whether a request of units that hold `failures` failures in a row each is a retry at the
/// interval: the retry steps are used up.
pub(crate) fn is_past_the_steps(failures: u32) -> bool {
    usize::try_from(failures).is_ok_and(|failures| failures > RETRY_DELAYS.len())
}

/// What the other units tell about a failed one, read once per decision.
pub(super) struct Failures<'a> {
    /// The newest ask that was answered, per connection and API (the answer's arrival when no ask
    /// time is known): a failure before it was a passing problem. An answer to a request sent
    /// before the failure (a neighbour of its own batch) tells nothing.
    answered: HashMap<(&'a ConnectionStamp, Api), WallTime>,
    /// The last failure of each request that failed with a network or server error.
    failed: HashMap<Request<'a>, WallTime>,
}

impl<'a> Failures<'a> {
    pub(super) fn of(units: &'a [UnitFacts]) -> Self {
        let mut answered: HashMap<(&ConnectionStamp, Api), WallTime> = HashMap::new();
        let mut failed: HashMap<Request<'a>, WallTime> = HashMap::new();
        for facts in units {
            if let Some(at) = facts.answered_at.map(|at| facts.asked_at.unwrap_or(at)) {
                let held = answered.entry((&facts.key.connection, facts.unit.api)).or_insert(at);
                *held = (*held).max(at);
            }
            if let Some(error) = facts.error.as_ref().filter(|error| is_passing(error.kind)) {
                let request = (&facts.key.connection, error.asked, facts.failures);
                let held = failed.entry(request).or_insert(error.at);
                *held = (*held).max(error.at);
            }
        }
        Self { answered, failed }
    }

    /// Another unit of the same connection and API answered a request sent after `error`, and
    /// `error` is the first of the unit's streak.
    fn wakes(&self, facts: &UnitFacts, error: &UnitError) -> bool {
        let answered = self.answered.get(&(&facts.key.connection, facts.unit.api));
        facts.failures <= 1 && answered.is_some_and(|answered| *answered > error.at)
    }

    /// When the request `error` failed in ended: the last failure of its units.
    fn failed_at(&self, facts: &UnitFacts, error: &UnitError) -> WallTime {
        let request = (&facts.key.connection, error.asked, facts.failures);
        self.failed.get(&request).copied().unwrap_or(error.at)
    }
}

/// A network or server failure: retried on its own.
fn is_passing(kind: ErrorKind) -> bool {
    matches!(kind, ErrorKind::Network | ErrorKind::Server)
}

/// When a failed unit is due again (rule 6 of the module doc), or why it waits.
pub(super) fn retry(
    inputs: &Inputs<'_>,
    facts: &UnitFacts,
    error: &UnitError,
    interval: Duration,
    failures: &Failures<'_>,
) -> Result<WallTime, Decision> {
    let now = inputs.now.wall;
    let refusal = match error.kind {
        // No pause holds it any more (`limit_wait` checked it): the refused load goes again.
        ErrorKind::RateLimited => return Ok(error.at.plus(RETRY_DELAYS[0]).min(now)),
        ErrorKind::Network | ErrorKind::Server => {
            let at =
                failures.failed_at(facts, error).plus(retry_delay(inputs, facts, error, interval));
            // A failure dated in the future (the wall clock was set back) is due now (D22).
            if failures.wakes(facts, error) || error.at > now || at <= now {
                return Ok(at.min(now));
            }
            return Err(Decision::Wait { until: at, reason: Reason::RetryAt });
        }
        // A want made after the refused fetch was sent (the sign-in was saved again while it
        // flew): one load; the next fetch serves the want, so a refusal again waits.
        ErrorKind::Access => match facts.pending {
            Some(pending) if pending.not_before > error.asked => {
                return Ok(pending.not_before.min(now));
            }
            _ => Refusal::SignIn,
        },
        ErrorKind::Decode => return decode_retry(now, error, interval),
        ErrorKind::NotFound => Refusal::NotFound,
        ErrorKind::Unsupported => Refusal::Unsupported,
    };
    Err(Decision::Skip { reason: Reason::NotRetried(refusal) })
}

/// When a unit whose answer could not be decoded is due again: one interval after its ask, with
/// no retry steps and no wake by a neighbour. The body came whole but in another shape (a proxy's
/// sign-in page, a cut answer that still parsed): that heals on its own, without a click, while a
/// host that keeps sending another shape costs one request per interval, plus one per unit of a
/// batch, since the engine asks the units of a batch that failed so again one by one. A body that
/// broke off on its way is no decode failure but a network one (`review_core::ProviderError`'s
/// `From`), retried at the steps. A failure dated in the future (the wall clock was set back) is
/// due now (D22).
fn decode_retry(
    now: WallTime,
    error: &UnitError,
    interval: Duration,
) -> Result<WallTime, Decision> {
    let at = error.asked.plus(interval);
    if error.at > now || at <= now {
        return Ok(at.min(now));
    }
    Err(Decision::Wait { until: at, reason: Reason::RetryAt })
}

/// Rule 4 of the module doc for a unit whose last fetch met a limit: whether it waits now. It waits
/// while the gate's pause for its connection and API is in force, labelled with the host's time
/// while that lies ahead (the pause's end otherwise); an armed probe lets it on to the rules that
/// span units, which may make it the probe. With no pause in force it waits only for the first
/// retry step after the failure, so a host that answers "limited" without a pause at the gate is
/// asked at most once per step. A limit dated in the future (the wall clock was set back) waits for
/// the gate alone (D22).
pub(super) fn limit_wait(
    inputs: &Inputs<'_>,
    facts: &UnitFacts,
    error: &UnitError,
) -> Result<(), Decision> {
    let now = inputs.now.wall;
    let gate = inputs.hosts.gate(&facts.key.connection, facts.unit.api);
    if let Some(pause) = gate.pause.filter(|pause| pause.until > now) {
        if pause.is_armed {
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

/// The wait after the unit's failures in a row: 5 s, 15 s, 60 s, then the interval, +-jitter drawn
/// per failed request, so the units of one request keep one time.
fn retry_delay(
    inputs: &Inputs<'_>,
    facts: &UnitFacts,
    error: &UnitError,
    interval: Duration,
) -> Duration {
    let index = usize::try_from(facts.failures.saturating_sub(1)).unwrap_or(usize::MAX);
    let delay = RETRY_DELAYS.get(index).copied().unwrap_or(interval);
    let request = facts.key.connection.id.bytes().chain(error.asked.unix_millis().to_le_bytes());
    let drawn = spread(inputs.seed, request.chain(facts.failures.to_le_bytes()));
    delay.mul_f64(1.0 + inputs.schedule.retry_jitter * (2.0 * drawn - 1.0))
}
