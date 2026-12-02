//! The rules that span units, over the due candidates in order (module doc of [`super`]): a paused
//! host's probe, the quota guard, the stagger of loads due by age (never between units that share
//! one request) and the in-flight bounds, which count requests: a unit that rides in a request
//! already let through costs none, so a batch goes out whole.

use std::collections::{HashMap, HashSet};

use review_core::http::Api;
use review_core::listing::{Mode, UnitKind};
use review_core::{ProviderKind, WallTime};

use super::{Candidate, Cause, Decided, Decision, Inputs, KEPT, Quota, Reason, class_of};
use crate::lists::entry::ConnectionStamp;

/// Our in-flight bound for requests of owner, group and project units of one connection (plan,
/// section 4); one request carries up to `ListUnit::batch` units.
const REQUESTS_IN_FLIGHT: usize = 3;
/// The same for Azure DevOps project requests: its documented budget is the tightest of the three
/// hosts (200 TSTU per five minutes), and a project listing is its heaviest request.
const AZURE_PROJECTS_IN_FLIGHT: usize = 2;

/// Below this share of a reported quota, in percent, `Soon` and `Background` loads wait for the
/// reset (D15). The plan's second step at 5 % stops the same two classes, so one bound covers it.
const QUOTA_GUARD_PERCENT: u64 = 20;

/// The rules that span units, over the candidates in order (module doc).
pub(super) fn cross(inputs: &Inputs<'_>, due: Vec<Candidate<'_>>) -> Vec<Decided> {
    let now = inputs.now;
    let mut probing: HashSet<(&ConnectionStamp, Api)> = HashSet::new();
    // The units in flight per request kind, with the room of one request.
    let mut in_flight: HashMap<(&ConnectionStamp, UnitKind, Api), (usize, usize)> = HashMap::new();
    for facts in inputs.units.iter().filter(|facts| inputs.in_flight.contains(&facts.key)) {
        let units = in_flight
            .entry((&facts.key.connection, facts.unit.kind, facts.unit.api))
            .or_insert((0, facts.unit.batch.max(1)));
        units.0 += 1;
        probing.insert((&facts.key.connection, facts.unit.api));
    }
    // The requests in flight per connection and kind: at least one per `batch` units.
    let mut flying: HashMap<(&ConnectionStamp, UnitKind), usize> = HashMap::new();
    for ((connection, kind, _), (units, room)) in in_flight {
        *flying.entry((connection, kind)).or_default() += units.div_ceil(room);
    }
    let stagger = inputs.schedule.stagger;
    let mut next_paced = inputs.last_paced.map_or(now.mono, |last| (last + stagger).max(now.mono));
    // The loads let through per request kind, in start order: the engine fills a request up to
    // `ListUnit::batch` units before it opens the next.
    let mut sent: HashMap<(&ConnectionStamp, UnitKind, Api), usize> = HashMap::new();
    let mut decided = Vec::with_capacity(due.len());
    for candidate in due {
        let facts = candidate.facts;
        let connection = &facts.key.connection;
        let gate = inputs.hosts.gate(connection, facts.unit.api);
        let mut cause = candidate.cause;
        let request = (connection, facts.unit.kind, facts.unit.api);
        let room = facts.unit.batch.max(1);
        let rides = sent.get(&request).is_some_and(|count| count % room != 0);
        let decision = 'decision: {
            if let Some(pause) = gate.pause.filter(|pause| pause.until > now.wall) {
                if !pause.is_armed || !probing.insert((connection, facts.unit.api)) {
                    let until = pause.until;
                    break 'decision Decision::Wait { until, reason: Reason::WaitingForHost };
                }
                cause = Cause::Probe;
            }
            if let Some(reset) = guarded(inputs, gate.quota, candidate.class) {
                break 'decision Decision::Wait { until: reset, reason: Reason::Slowed };
            }
            let is_paced = cause == Cause::Due && !rides;
            if is_paced && next_paced > now.mono {
                let until = now.wall.plus(next_paced.saturating_sub(now.mono));
                next_paced += stagger;
                break 'decision Decision::Wait { until, reason: Reason::Staggered };
            }
            let provider = inputs.hosts.connection(connection).provider;
            if let Some(bound) = bound(provider, facts.unit.kind).filter(|_| !rides) {
                let count = flying.entry((connection, facts.unit.kind)).or_default();
                if *count >= bound {
                    break 'decision Decision::Skip { reason: Reason::BoundReached };
                }
                *count += 1;
            }
            if is_paced {
                next_paced += stagger;
            }
            *sent.entry(request).or_default() += 1;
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

/// Our in-flight bound for requests of units of `kind` of one connection; `None`: the gate's own
/// bound only.
fn bound(provider: ProviderKind, kind: UnitKind) -> Option<usize> {
    match (provider, kind) {
        (ProviderKind::AzureDevOps, UnitKind::Project) => Some(AZURE_PROJECTS_IN_FLIGHT),
        (_, UnitKind::Owner | UnitKind::Group | UnitKind::Project) => Some(REQUESTS_IN_FLIGHT),
        (_, UnitKind::Role | UnitKind::Reach | UnitKind::Repository) => None,
    }
}
