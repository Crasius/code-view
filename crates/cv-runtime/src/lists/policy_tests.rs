//! The policy on plain facts and a manual clock: the rules of the module doc one by one, then
//! properties over generated cases from a seeded generator (no property-test dependency).

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use cv_testkit::clock::ManualClock;
use review_core::http::{Api, Class};
use review_core::listing::{ErrorKind, ListUnit, Mode, Rank, UnitKind};
use review_core::{Clock, ProviderError, ProviderKind, StateFilter, WallTime};

use super::{
    Cause, ConnectionFacts, Decided, Decision, Gate, Hosts, Inputs, KEPT, LIST_INTERVAL, Now,
    Paused, Presence, Quota, Reason, Refusal, SHOWN, Schedule, class_of, decide,
};
use crate::lists::fixture::{START, at, full, key, planned, row, stamp, store, unit, unit_key};
use crate::lists::{
    ConnectionStamp, Lease, ListStore, Origin, Pending, UnitError, UnitFacts, UnitKey, Want,
};

/// The time `seconds` after the start on both clocks.
fn now(seconds: u64) -> Now {
    Now { wall: at(seconds), mono: Duration::from_secs(seconds) }
}

/// A focused, visible window whose owner gave input at `now`.
fn seen(now: Now) -> Presence {
    Presence { visible: true, focused: true, last_input: now.mono }
}

/// The schedules without jitter, for exact times.
fn exact(schedule: &Schedule) -> Schedule {
    Schedule { interval_jitter: 0.0, retry_jitter: 0.0, ..schedule.clone() }
}

/// Unit `id`, leased by a shown card, answered at the start.
fn facts(id: &str) -> UnitFacts {
    UnitFacts {
        key: unit_key(id),
        unit: unit(id),
        class: Some(SHOWN),
        repositories: Vec::new(),
        asked_at: Some(at(0)),
        answered_at: Some(at(0)),
        full_at: Some(at(0)),
        error: None,
        failures: 0,
        pending: None,
        origin: Some(Origin::Answered),
        window: None,
        ask_window: None,
        page_size: None,
    }
}

fn failed(id: &str, error: ProviderError, failures: u32) -> UnitFacts {
    let kind = ErrorKind::of(&error);
    UnitFacts {
        error: Some(UnitError { kind, error, asked: at(0), at: at(0) }),
        failures,
        ..facts(id)
    }
}

fn user_want(not_before: WallTime) -> Pending {
    Pending { want: Want { by_user: true, class: 0 }, not_before }
}

/// Everything [`decide`] reads but the units and the time, as owned values.
struct Case {
    units: Vec<UnitFacts>,
    leased_at: HashMap<UnitKey, WallTime>,
    in_flight: HashSet<UnitKey>,
    hosts: Hosts,
    presence: Option<Presence>,
    last_paced: Option<Duration>,
    schedule: Schedule,
    seed: u64,
}

impl Case {
    /// `units`, each leased since the start, on today's schedule without jitter.
    fn new(units: Vec<UnitFacts>) -> Self {
        let leased_at = units.iter().map(|facts| (facts.key.clone(), at(0))).collect();
        Self {
            units,
            leased_at,
            in_flight: HashSet::new(),
            hosts: Hosts::default(),
            presence: None,
            last_paced: None,
            schedule: exact(&Schedule::today()),
            seed: 1,
        }
    }

    fn decide(&self, now: Now) -> Vec<Decided> {
        decide(&Inputs {
            units: &self.units,
            leased_at: &self.leased_at,
            in_flight: &self.in_flight,
            hosts: &self.hosts,
            presence: self.presence.unwrap_or_else(|| seen(now)),
            now,
            last_paced: self.last_paced,
            schedule: &self.schedule,
            seed: self.seed,
        })
    }

    fn of(&self, now: Now, id: &str) -> Decision {
        let key = unit_key(id);
        self.decide(now).into_iter().find(|decided| decided.key == key).expect("decided").decision
    }

    fn loads(&self, now: Now) -> Vec<(String, Class, Cause)> {
        self.decide(now)
            .into_iter()
            .filter_map(|decided| match decided.decision {
                Decision::Load { class, cause, .. } => {
                    Some((decided.key.unit.to_string(), class, cause))
                }
                _ => None,
            })
            .collect()
    }
}

fn load(class: Class, cause: Cause) -> Decision {
    Decision::Load { class, mode: Mode::Full, cause }
}

/// A store with `repo:a` planned, leased by a shown card and answered at the start.
fn leased_store() -> (ListStore, ManualClock) {
    let (store, clock) = store();
    let open = key(StateFilter::Open);
    planned(&store, &open, &["repo:a"]);
    store.set_leases("page", vec![Lease { key: open, class: SHOWN, repositories: Vec::new() }]);
    store.merge_answer(&unit_key("repo:a"), at(0), full(vec![row(1)]));
    (store, clock)
}

/// The store's one unit, decided at `now` on today's schedule.
fn decide_store(store: &ListStore, now: Now, in_flight: &[&str]) -> Decision {
    let mut case = Case::new(store.facts());
    case.in_flight = in_flight.iter().map(|id| unit_key(id)).collect();
    case.of(now, "repo:a")
}

#[test]
fn the_store_classes_map_to_request_classes() {
    let classes: Vec<Class> = (0..=4).map(class_of).collect();
    assert_eq!(
        classes,
        [Class::User, Class::Visible, Class::Soon, Class::Background, Class::Background]
    );
    assert_eq!(class_of(SHOWN), Class::Visible);
    assert_eq!(class_of(KEPT), Class::Soon);
}

/// Regression (refresh-swallowed-during-inflight-load): F5 while a load runs was cleared by that
/// load's landing. The want waits for the fetch and is served by the next one.
#[test]
fn a_pending_user_refresh_survives_a_running_fetch() {
    let (store, clock) = leased_store();
    clock.advance(Duration::from_secs(10));
    let sent = at(10);
    clock.advance(Duration::from_secs(5));
    store.want(&[key(StateFilter::Open)], Want { by_user: true, class: 0 }, at(15));

    let running = decide_store(&store, now(15), &["repo:a"]);
    assert_eq!(running, Decision::Skip { reason: Reason::InFlight });

    store.merge_answer(&unit_key("repo:a"), sent, full(vec![row(1)]));
    assert!(store.facts()[0].pending.is_some(), "the answer was asked before the refresh");
    assert_eq!(
        decide_store(&store, now(16), &[]),
        load(Class::User, Cause::Asked),
        "fresh as it is"
    );
}

/// Regression (no-retry-policy): a failed list waited a full interval or for F5. A network failure
/// is retried after 5 s, 15 s and 60 s, then at the interval.
#[test]
fn a_network_failure_retries_after_5_15_60_seconds() {
    for (failures, delay) in [(1, 5), (2, 15), (3, 60), (4, 120), (9, 120)] {
        let case =
            Case::new(vec![failed("repo:a", ProviderError::Network("reset".into()), failures)]);
        let until = at(delay);
        assert_eq!(
            case.of(after_ms(delay * 1_000 - 1), "repo:a"),
            Decision::Wait { until, reason: Reason::RetryAt },
            "{failures} failures"
        );
        assert_eq!(case.of(now(delay), "repo:a"), load(Class::Visible, Cause::Retry));
    }
    let server = ProviderError::Status { status: 503, path: "/x".into(), body: String::new() };
    let case = Case::new(vec![failed("repo:a", server, 1)]);
    assert_eq!(case.of(now(5), "repo:a"), load(Class::Visible, Cause::Retry), "a 5xx alike");
}

/// A refused token waits for the owner however long; the owner's own refresh tries again.
#[test]
fn a_refused_token_is_not_retried() {
    let refused = ProviderError::Status { status: 401, path: "/x".into(), body: String::new() };
    let mut case = Case::new(vec![failed("repo:a", refused, 1)]);
    for later in [5, 600, 86_400] {
        assert_eq!(
            case.of(now(later), "repo:a"),
            Decision::Skip { reason: Reason::NotRetried(Refusal::SignIn) }
        );
    }
    let gone = ProviderError::Status { status: 404, path: "/x".into(), body: String::new() };
    let missing = Case::new(vec![failed("repo:a", gone, 1)]);
    assert_eq!(
        missing.of(now(86_400), "repo:a"),
        Decision::Skip { reason: Reason::NotRetried(Refusal::NotFound) }
    );

    case.units[0].pending = Some(user_want(at(700)));
    assert_eq!(case.of(now(700), "repo:a"), load(Class::User, Cause::Asked));
}

/// Regression: an answer that could not be decoded (a proxy's sign-in page, a body cut so it
/// still parsed) waited for the owner like a listing the host does not support. It is asked again
/// one interval after its ask, never at the retry steps, while an unsupported one still waits.
#[test]
fn an_undecodable_answer_is_asked_again_at_the_interval() {
    let shape = ProviderError::Decode("expected a list".into());
    let mut case = Case::new(vec![failed("repo:a", shape, 1)]);
    let until = at(LIST_INTERVAL.as_secs());
    for early in [now(5), now(60), after_ms(LIST_INTERVAL.as_secs() * 1_000 - 1)] {
        assert_eq!(case.of(early, "repo:a"), Decision::Wait { until, reason: Reason::RetryAt });
    }
    assert_eq!(case.of(now(LIST_INTERVAL.as_secs()), "repo:a"), load(Class::Visible, Cause::Retry));
    // Review of prl-gate-truth, finding 6: a slow answer fails after its ask; the interval counts
    // from the ask, not from the failure's arrival.
    let mut slow = failed("repo:a", ProviderError::Decode("expected a list".into()), 1);
    if let Some(error) = slow.error.as_mut() {
        error.at = at(30);
    }
    let slow = Case::new(vec![slow]);
    let last_early = after_ms(LIST_INTERVAL.as_secs() * 1_000 - 1);
    assert_eq!(slow.of(last_early, "repo:a"), Decision::Wait { until, reason: Reason::RetryAt });
    assert_eq!(
        slow.of(now(LIST_INTERVAL.as_secs()), "repo:a"),
        load(Class::Visible, Cause::Retry),
        "counted from the ask, not from the answer's arrival"
    );
    let mut neighbour = facts("repo:b");
    (neighbour.asked_at, neighbour.answered_at) = (Some(at(10)), Some(at(10)));
    case.units.push(neighbour);
    assert_eq!(
        case.of(now(11), "repo:a"),
        Decision::Wait { until, reason: Reason::RetryAt },
        "a neighbour's answer wakes no undecodable unit"
    );

    let mut set_back = failed("repo:a", ProviderError::Decode("expected a list".into()), 1);
    if let Some(error) = set_back.error.as_mut() {
        (error.asked, error.at) = (at(500), at(500));
    }
    assert_eq!(
        Case::new(vec![set_back]).of(now(10), "repo:a"),
        load(Class::Visible, Cause::Retry),
        "a failure dated after now (the clock was set back) is due now"
    );

    let unsupported = Case::new(vec![failed("repo:a", ProviderError::requires_token("x"), 1)]);
    assert_eq!(
        unsupported.of(now(86_400), "repo:a"),
        Decision::Skip { reason: Reason::NotRetried(Refusal::Unsupported) }
    );
}

/// Regression (review of prl-gate-truth, finding 5): undecodable answers, now asked again at the
/// interval, grew the failure streak, so a network failure after them skipped the retry steps and
/// the neighbour's wake and waited a whole interval. A streak counts per cause: the network
/// failure starts at the first step, and undecodable answers count among themselves.
#[test]
fn a_network_failure_after_undecodable_answers_starts_at_the_first_step() {
    let (store, clock) = leased_store();
    let shape = || ProviderError::Decode("expected a list".into());
    for round in 1..=4 {
        clock.advance(LIST_INTERVAL);
        store.fail_unit(&unit_key("repo:a"), at(round * LIST_INTERVAL.as_secs()), shape());
    }
    assert_eq!(store.facts()[0].failures, 4, "undecodable answers count among themselves");
    clock.advance(LIST_INTERVAL);
    let failed_at = 5 * LIST_INTERVAL.as_secs();
    store.fail_unit(&unit_key("repo:a"), at(failed_at), ProviderError::Network("reset".into()));
    let after_network = store.facts()[0].failures;

    let mut case = Case::new(store.facts());
    let waits = case.of(now(failed_at + 1), "repo:a");
    let mut neighbour = facts("repo:b");
    (neighbour.asked_at, neighbour.answered_at) =
        (Some(at(failed_at + 1)), Some(at(failed_at + 2)));
    case.units.push(neighbour);
    let woken = case.of(now(failed_at + 2), "repo:a");
    // (a new cause starts a new streak, the first step, a neighbour's later answer wakes it)
    assert_eq!(
        (after_network, waits, woken),
        (
            1,
            Decision::Wait { until: at(failed_at + 5), reason: Reason::RetryAt },
            load(Class::Visible, Cause::Retry)
        )
    );

    // A server failure continues the network streak; an undecodable answer after them starts its
    // own streak again (the reverse direction).
    clock.advance(Duration::from_secs(5));
    let server = ProviderError::Status { status: 502, path: "/x".into(), body: String::new() };
    store.fail_unit(&unit_key("repo:a"), at(failed_at + 5), server);
    let after_server = store.facts()[0].failures;
    clock.advance(LIST_INTERVAL);
    store.fail_unit(&unit_key("repo:a"), at(failed_at + 5 + LIST_INTERVAL.as_secs()), shape());
    assert_eq!(
        (after_server, store.facts()[0].failures),
        (2, 1),
        "network and server failures share a streak; an undecodable answer starts a new one"
    );
}

/// Regression (review of prl-policy-fix, finding 12's gap): a fetch sent with the old token landed
/// its 401 after the connection was saved again, and the unit waited for the owner after all. A
/// refusal of a fetch sent before the saved want loads once; the next refusal waits again.
#[test]
fn a_refusal_that_lands_after_the_sign_in_was_saved_loads_once() {
    let (store, clock) = leased_store();
    clock.advance(Duration::from_secs(10));
    let sent = at(10);
    clock.advance(Duration::from_secs(5));
    let saved = Want { by_user: false, class: KEPT };
    store.forget_refusals(&stamp(), &[unit_key("repo:a")], saved);
    let refused = || ProviderError::Status { status: 401, path: "/x".into(), body: String::new() };
    store.fail_unit(&unit_key("repo:a"), sent, refused());

    assert_eq!(decide_store(&store, now(15), &[]), load(Class::Visible, Cause::Retry));
    clock.advance(Duration::from_secs(1));
    store.fail_unit(&unit_key("repo:a"), at(16), refused());
    let waits = Decision::Skip { reason: Reason::NotRetried(Refusal::SignIn) };
    assert_eq!(decide_store(&store, now(600), &[]), waits, "refused with the new sign-in");
}

/// A want older than the refused fetch was there when the fetch was sent (a write's overlay asks
/// its units for an answer after its expiry, which may lie before a later refusal): the refusal
/// answered it, so the unit waits for the owner.
#[test]
fn a_want_older_than_the_refused_fetch_loads_nothing() {
    let refused = ProviderError::Status { status: 401, path: "/x".into(), body: String::new() };
    let error = UnitError { kind: ErrorKind::Access, error: refused, asked: at(20), at: at(21) };
    let older = Pending { want: Want { by_user: false, class: SHOWN }, not_before: at(15) };
    let case = Case::new(vec![UnitFacts {
        error: Some(error),
        failures: 1,
        pending: Some(older),
        ..facts("repo:a")
    }]);
    let waits = Decision::Skip { reason: Reason::NotRetried(Refusal::SignIn) };
    assert_eq!(case.of(now(30), "repo:a"), waits);
}

/// A refused unit no lease reaches when the sign-in is saved again loads once its lease appears.
#[test]
fn a_forgotten_refusal_without_a_lease_loads_when_its_lease_appears() {
    let (store, clock) = store();
    let open = key(StateFilter::Open);
    planned(&store, &open, &["repo:a"]);
    let refused = ProviderError::Status { status: 403, path: "/x".into(), body: String::new() };
    store.fail_unit(&unit_key("repo:a"), at(0), refused);
    clock.advance(Duration::from_secs(5));
    store.forget_refusals(&stamp(), &[], Want { by_user: false, class: KEPT });
    let not_leased = Decision::Skip { reason: Reason::NotLeased };
    assert_eq!(Case::new(store.facts()).of(now(5), "repo:a"), not_leased);

    store.set_leases("page", vec![Lease { key: open, class: SHOWN, repositories: Vec::new() }]);
    assert_eq!(Case::new(store.facts()).of(now(6), "repo:a"), load(Class::Visible, Cause::Asked));
}

/// While a host's pause holds nothing loads, the owner's refresh included; an armed probe lets one
/// load through, the most urgent, and none while a load of that host still flies.
#[test]
fn no_load_is_decided_while_the_pause_holds() {
    let asked = UnitFacts { pending: Some(user_want(at(100))), ..facts("repo:asked") };
    let new = UnitFacts { answered_at: None, ..facts("repo:new") };
    let mut case = Case::new(vec![facts("repo:old"), asked, new]);
    let pause = |is_armed| Gate { pause: Some(Paused { until: at(800), is_armed }), quota: None };
    case.hosts.set_gate(stamp(), Api::Rest, pause(false));

    let held = Decision::Wait { until: at(800), reason: Reason::WaitingForHost };
    assert!(case.decide(now(200)).iter().all(|decided| decided.decision == held));
    assert_eq!(case.loads(now(800)).len(), 3, "the pause is over");

    case.hosts.set_gate(stamp(), Api::Rest, pause(true));
    assert_eq!(case.loads(now(200)), [("repo:asked".to_owned(), Class::User, Cause::Probe)]);
    case.in_flight.insert(unit_key("repo:asked"));
    assert_eq!(case.loads(now(200)), [], "the probe flies");

    case.in_flight.clear();
    case.hosts.set_gate(stamp(), Api::GraphQl, pause(false));
    assert_eq!(case.loads(now(200)).len(), 1, "another API's pause holds nothing here");
}

/// A low quota holds kept and background lists until the reset; the owner's lists and the shown
/// ones load, and a kept list the owner returns to loads as shown.
#[test]
fn a_shown_list_is_never_refused_by_the_quota_guard() {
    let leased =
        |id: &str, class: u8| UnitFacts { class: Some(class), answered_at: None, ..facts(id) };
    let mut case = Case::new(vec![
        leased("repo:user", 0),
        leased("repo:shown", SHOWN),
        leased("repo:kept", KEPT),
        leased("repo:background", 3),
    ]);
    case.schedule = exact(&Schedule::unseen());
    let low = Quota { remaining: 10, limit: Some(5_000), reset: Some(at(600)) };
    case.hosts.set_gate(stamp(), Api::Rest, Gate { pause: None, quota: Some(low) });

    let loaded: Vec<String> = case.loads(now(0)).into_iter().map(|(id, ..)| id).collect();
    assert_eq!(loaded, ["repo:user", "repo:shown"]);
    let slowed = Decision::Wait { until: at(600), reason: Reason::Slowed };
    assert_eq!(
        (case.of(now(0), "repo:kept"), case.of(now(0), "repo:background")),
        (slowed, slowed)
    );

    case.units[2].class = Some(SHOWN);
    assert!(
        case.loads(now(0))
            .iter()
            .any(|(id, class, _)| id == "repo:kept" && *class == Class::Visible)
    );
    let plenty = Quota { remaining: 4_000, ..low };
    case.hosts.set_gate(stamp(), Api::Rest, Gate { pause: None, quota: Some(plenty) });
    assert_eq!(case.loads(now(0)).len(), 4);
    let unknown = Quota { limit: None, ..low };
    case.hosts.set_gate(stamp(), Api::Rest, Gate { pause: None, quota: Some(unknown) });
    assert_eq!(case.loads(now(0)).len(), 4, "a reading without a limit never holds a load");
}

/// D26's arithmetic: 2 own and 90 other units at 120 s would send 2,760 list requests an hour; the
/// 90 others stretch to 345 s, the own units keep 120 s. With 20 others nothing stretches.
#[test]
fn the_idle_ceiling_stretches_favorite_and_rest_units() {
    let connection = |others: usize| {
        let mut units = vec![
            UnitFacts { unit: ListUnit { rank: Rank::Mine, ..unit("mine:a") }, ..facts("mine:a") },
            UnitFacts { unit: ListUnit { rank: Rank::Mine, ..unit("mine:b") }, ..facts("mine:b") },
        ];
        for index in 0..others {
            let id = format!("repo:{index}");
            let rank = if index % 2 == 0 { Rank::Favorite } else { Rank::Rest };
            units.push(UnitFacts { unit: ListUnit { rank, ..unit(&id) }, ..facts(&id) });
        }
        let mut case = Case::new(units);
        case.schedule = exact(&Schedule::unseen());
        case
    };
    let until = |case: &Case, id: &str| match case.of(now(1), id) {
        Decision::Wait { until, reason: Reason::Fresh } => until.since(at(0)),
        other => panic!("{id}: {other:?}"),
    };

    let crowded = connection(90);
    assert_eq!(until(&crowded, "mine:a"), Duration::from_secs(120));
    let stretched = until(&crowded, "repo:7");
    assert!((344_000..=346_000).contains(&stretched.as_millis()), "{stretched:?}");
    assert_eq!(until(&crowded, "repo:8"), stretched, "favorites alike");

    let small = connection(20);
    assert_eq!(until(&small, "repo:7"), Duration::from_secs(120));
    let mut today = connection(90);
    today.schedule = exact(&Schedule::today());
    assert_eq!(
        until(&today, "repo:7"),
        Duration::from_secs(120),
        "today's schedule has no ceiling"
    );
}

/// Regression (rate-limit-hold-display-wrong): a limit read as a failure and as "loading". While
/// the gate's pause holds it waits, labelled with the host's time, counts no failure, and holds the
/// owner's refresh too.
#[test]
fn a_limit_waits_for_the_hosts_time_and_counts_no_failure() {
    let (store, clock) = leased_store();
    let limited = || ProviderError::RateLimited { host: "github.com".into(), retry_after_secs: 90 };
    clock.advance(Duration::from_secs(10));
    store.fail_unit(&unit_key("repo:a"), at(10), limited());
    assert_eq!(store.facts()[0].failures, 0);
    let decide = |now: Now, pause_until: Option<WallTime>| {
        let mut case = Case::new(store.facts());
        let pause = pause_until.map(|until| Paused { until, is_armed: false });
        case.hosts.set_gate(stamp(), Api::Rest, Gate { pause, quota: None });
        case.of(now, "repo:a")
    };

    let waiting = Decision::Wait { until: at(100), reason: Reason::WaitingForHost };
    assert_eq!(decide(now(99), Some(at(100))), waiting);
    store.want(&[key(StateFilter::Open)], Want { by_user: true, class: 0 }, at(50));
    assert_eq!(decide(now(99), Some(at(100))), waiting, "the owner's refresh waits too");
    assert_eq!(decide(now(100), None), load(Class::User, Cause::Asked));

    clock.advance(Duration::from_secs(90));
    store.fail_unit(&unit_key("repo:a"), at(100), limited());
    assert_eq!(store.facts()[0].failures, 0, "a second limit counts none either");
    assert_eq!(decide(now(105), None), load(Class::Visible, Cause::Retry));
}

/// Regression (review of prl-engine): the gate's pause ended another way than through a list
/// answer (a probe carried by a request that was no list request, the pause's own end), yet a unit
/// that failed with a limit kept "Waiting for host" until its stored time. It waits only while the
/// gate's pause holds.
#[test]
fn a_pause_that_ended_without_a_list_answer_frees_the_held_unit() {
    let limited = ProviderError::RateLimited { host: "github.com".into(), retry_after_secs: 3_000 };
    let mut case = Case::new(vec![failed("repo:a", limited, 0), facts("repo:b")]);
    let paused = Paused { until: at(3_000), is_armed: false };
    case.hosts.set_gate(stamp(), Api::Rest, Gate { pause: Some(paused), quota: None });
    let waiting = Decision::Wait { until: at(3_000), reason: Reason::WaitingForHost };
    assert_eq!(case.of(now(10), "repo:a"), waiting, "the pause holds it");

    case.hosts = Hosts::default();
    assert_eq!(case.of(now(10), "repo:a"), load(Class::Visible, Cause::Retry), "no list answered");
}

/// A provider that answers "limited" although the gate holds no pause is asked again once the
/// first retry step passed, and not sooner: at most once per step.
#[test]
fn a_limit_without_a_pause_at_the_gate_is_asked_once_per_retry_step() {
    let limited = ProviderError::RateLimited { host: "github.com".into(), retry_after_secs: 3_000 };
    let case = Case::new(vec![failed("repo:a", limited, 0)]);
    let early = Decision::Wait { until: at(5), reason: Reason::RetryAt };
    assert_eq!(case.of(after_ms(4_999), "repo:a"), early);
    assert_eq!(case.of(now(5), "repo:a"), load(Class::Visible, Cause::Retry));
}

/// While "Retry now" has armed the gate's probe, a unit held by a limit may carry it.
#[test]
fn a_limited_unit_carries_an_armed_probe() {
    let limited = ProviderError::RateLimited { host: "github.com".into(), retry_after_secs: 3_000 };
    let mut case = Case::new(vec![failed("repo:a", limited, 0)]);
    let probing = Paused { until: at(3_000), is_armed: true };
    case.hosts.set_gate(stamp(), Api::Rest, Gate { pause: Some(probing), quota: None });
    assert_eq!(case.of(now(10), "repo:a"), load(Class::Visible, Cause::Probe));
}

/// A wall clock set back leaves an answer dated in the future: due, not fresh for hours.
#[test]
fn an_answer_time_in_the_future_is_due() {
    let ahead = UnitFacts { answered_at: Some(at(3_600)), ..facts("repo:a") };
    let case = Case::new(vec![ahead]);
    assert_eq!(case.of(now(0), "repo:a"), load(Class::Visible, Cause::Due));
}

/// The clock set back while a load flew: the ask lies in the future, the answer in the past. The
/// due time counts from the ask, so without the guard it would wait for the set-back hour.
#[test]
fn an_ask_time_in_the_future_is_due() {
    let asked_ahead =
        UnitFacts { asked_at: Some(at(200)), answered_at: Some(at(5)), ..facts("repo:a") };
    let case = Case::new(vec![asked_ahead]);
    assert_eq!(case.of(now(10), "repo:a"), load(Class::Visible, Cause::Due));
}

/// `id` failed with `error` an hour after the start: the wall clock was set back since.
fn failed_in_the_future(id: &str, error: ProviderError) -> UnitFacts {
    let mut facts = failed(id, error, 1);
    let error = facts.error.as_mut().expect("failed");
    (error.asked, error.at) = (at(3_600), at(3_600));
    facts
}

/// The same for a failure: a network failure dated in the future is retried now, not in an hour.
#[test]
fn a_failure_time_in_the_future_is_due() {
    let network = ProviderError::Network("reset".into());
    let case = Case::new(vec![failed_in_the_future("repo:a", network)]);
    assert_eq!(case.of(now(0), "repo:a"), load(Class::Visible, Cause::Retry));
}

/// A limit dated in the future waits for the gate's pause alone, not for hours of a clock set back.
#[test]
fn a_limit_time_in_the_future_waits_for_the_gate_alone() {
    let limited = ProviderError::RateLimited { host: "github.com".into(), retry_after_secs: 90 };
    let mut limit = Case::new(vec![failed_in_the_future("repo:a", limited)]);
    assert_eq!(limit.of(now(0), "repo:a"), load(Class::Visible, Cause::Retry));
    let paused = Paused { until: at(90), is_armed: false };
    limit.hosts.set_gate(stamp(), Api::Rest, Gate { pause: Some(paused), quota: None });
    let waiting = Decision::Wait { until: at(90), reason: Reason::WaitingForHost };
    assert_eq!(limit.of(now(0), "repo:a"), waiting, "the host still waits");
}

/// Another unit of the same connection and API answered after a network failure: the failure
/// passed, and the failed unit loads now instead of after its 60 s.
#[test]
fn a_success_on_an_origin_wakes_its_failed_units() {
    let network = || ProviderError::Network("reset".into());
    let answered_later =
        UnitFacts { asked_at: Some(at(1)), answered_at: Some(at(2)), ..facts("repo:b") };
    let case = Case::new(vec![failed("repo:a", network(), 1), answered_later]);
    assert_eq!(case.of(now(2), "repo:a"), load(Class::Visible, Cause::Retry));

    let case = Case::new(vec![failed("repo:a", network(), 1), facts("repo:b")]);
    assert_eq!(case.of(now(2), "repo:a"), Decision::Wait { until: at(5), reason: Reason::RetryAt });
    let other_api = UnitFacts {
        unit: ListUnit { api: Api::GraphQl, ..unit("repo:b") },
        answered_at: Some(at(2)),
        ..facts("repo:b")
    };
    let case = Case::new(vec![failed("repo:a", network(), 1), other_api]);
    assert_eq!(case.of(now(2), "repo:a"), Decision::Wait { until: at(5), reason: Reason::RetryAt });
}

/// Regression (review of prl-switch, finding 10): a unit that kept failing was woken by every
/// answer of another unit of its connection and API, so it was asked once per such answer. The
/// wake comes once per failure streak; a unit that failed again after it waits for its steps.
#[test]
fn a_woken_unit_that_fails_again_waits_for_its_step() {
    let network = || ProviderError::Network("reset".into());
    let mut case = Case::new(vec![failed("repo:a", network(), 1), facts("repo:b")]);
    let mut loads = Vec::new();
    for second in 1..=120 {
        // Another unit of the connection and API is asked and answers every second.
        (case.units[1].asked_at, case.units[1].answered_at) = (Some(at(second)), Some(at(second)));
        if matches!(case.of(now(second), "repo:a"), Decision::Load { .. }) {
            loads.push(second);
            let failing = &mut case.units[0];
            failing.failures += 1;
            let (asked, kind) = (at(second), ErrorKind::Network);
            failing.error = Some(UnitError { kind, error: network(), asked, at: asked });
        }
    }
    assert_eq!(loads, [1, 16, 76], "woken once, then after 15 s and 60 s");
}

/// Regression (review of prl-policy-fix): in a batch that failed in part the failed unit is asked
/// again alone, and the units after it land later, so their answers arrived after its failure and
/// woke it at once: a third request for the bad repository without the 5 s step. Only an answer
/// to a request sent after the failure wakes it.
#[test]
fn an_answer_of_the_failed_units_own_batch_does_not_wake_it() {
    let network = || ProviderError::Network("reset".into());
    let mut failing = failed("repo:a", network(), 1);
    let error = failing.error.as_mut().expect("failed");
    (error.asked, error.at) = (at(10), at(11));
    let same_batch =
        UnitFacts { asked_at: Some(at(10)), answered_at: Some(at(12)), ..facts("repo:b") };
    let case = Case::new(vec![failing, same_batch]);
    let step = Decision::Wait { until: at(16), reason: Reason::RetryAt };
    assert_eq!(case.of(now(12), "repo:a"), step);
}

/// D10: a window that is not visible keeps its lists current at 300 s, and a shown card's units
/// load as kept ones; today's schedule loads nothing then.
#[test]
fn a_window_that_is_not_visible_is_due_at_the_slow_interval() {
    let mut case = Case::new(vec![facts("repo:a")]);
    case.schedule = exact(&Schedule::unseen());
    let hidden = |now: Now| Presence { visible: false, focused: false, last_input: now.mono };
    case.presence = Some(hidden(now(299)));
    assert_eq!(
        case.of(now(299), "repo:a"),
        Decision::Wait { until: at(300), reason: Reason::Fresh }
    );
    case.presence = Some(hidden(now(300)));
    assert_eq!(case.of(now(300), "repo:a"), load(Class::Soon, Cause::Due), "not Visible");

    case.presence =
        Some(Presence { visible: true, focused: false, last_input: Duration::from_secs(300) });
    assert_eq!(case.of(now(300), "repo:a"), load(Class::Visible, Cause::Due), "visible, unfocused");

    case.schedule = exact(&Schedule::today());
    case.presence = Some(hidden(now(300)));
    assert_eq!(case.of(now(300), "repo:a"), Decision::Skip { reason: Reason::NotVisible });
}

/// D8: after 30 min without input a unit loads every 300 s at most, after 2 h every 900 s; today's
/// schedule keeps 120 s.
#[test]
fn the_away_steps_slow_an_idle_window() {
    let answered = |seconds| UnitFacts {
        asked_at: Some(at(seconds)),
        answered_at: Some(at(seconds)),
        ..facts("repo:a")
    };
    let idle = Presence { visible: true, focused: true, last_input: Duration::ZERO };
    let mut case = Case::new(vec![answered(1_800)]);
    case.schedule = exact(&Schedule::unseen());
    case.presence = Some(idle);
    let fresh = |seconds| Decision::Wait { until: at(seconds), reason: Reason::Fresh };
    assert_eq!(case.of(now(2_000), "repo:a"), fresh(2_100));
    case.units = vec![answered(7_000)];
    assert_eq!(case.of(now(7_300), "repo:a"), fresh(7_900));

    case.schedule = exact(&Schedule::today());
    assert_eq!(case.of(now(7_300), "repo:a"), load(Class::Visible, Cause::Due));
}

/// Units due by age start [`Schedule::stagger`] apart, so a return after a while sends no burst.
#[test]
fn loads_due_by_age_start_staggered() {
    let mut case = Case::new(vec![facts("repo:a"), facts("repo:b"), facts("repo:c")]);
    let at_ms = |millis| WallTime::from_unix_millis(at(200).unix_millis() + millis);
    let staggered = |millis| Decision::Wait { until: at_ms(millis), reason: Reason::Staggered };
    assert_eq!(case.of(now(200), "repo:a"), load(Class::Visible, Cause::Due));
    let (b, c) = (case.of(now(200), "repo:b"), case.of(now(200), "repo:c"));
    assert_eq!((b, c), (staggered(200), staggered(400)));

    case.last_paced = Some(Duration::from_secs(200));
    assert_eq!(case.of(now(200), "repo:a"), staggered(200), "one just started");
}

/// Regression (renewal-valid-token-flaky): units of two connections with the same unit id, class,
/// rank and times tied in the order, and the store hands them out in a hash map's order, so the
/// stagger let a different one through per process. The connection's id, then its digest, break
/// the tie: the same units decide the same in any order.
#[test]
fn tied_units_decide_the_same_in_any_order() {
    let on = |id: &str, digest: &str| {
        let key = UnitKey { connection: ConnectionStamp::new(id, digest), ..unit_key("repo:a") };
        UnitFacts { key, ..facts("repo:a") }
    };
    let units = vec![on("gh", "two"), on("gh", "one"), on("ado", "one")];
    let decisions = |units: Vec<UnitFacts>| -> HashMap<UnitKey, Decision> {
        let decided = Case::new(units).decide(now(200));
        decided.into_iter().map(|decided| (decided.key, decided.decision)).collect()
    };
    let forward = decisions(units.clone());
    let backward = decisions(units.iter().rev().cloned().collect());
    assert_eq!(forward, backward);

    let at_ms = |millis| WallTime::from_unix_millis(at(200).unix_millis() + millis);
    let staggered = |millis| Decision::Wait { until: at_ms(millis), reason: Reason::Staggered };
    let of = |id, digest| forward[&on(id, digest).key];
    assert_eq!(
        [of("ado", "one"), of("gh", "one"), of("gh", "two")],
        [load(Class::Visible, Cause::Due), staggered(200), staggered(400)]
    );
}

/// Our in-flight bounds: three owner, group or project units of a connection, two Azure DevOps
/// projects; repositories are bounded by the gate alone.
#[test]
fn the_in_flight_bound_counts_per_connection_and_kind() {
    let of_kind = |id: &str, kind| UnitFacts {
        unit: ListUnit { kind, ..unit(id) },
        answered_at: None,
        ..facts(id)
    };
    let units = |kind| (0..5).map(|index| of_kind(&format!("u:{index}"), kind)).collect();
    let loads = |kind, provider| {
        let mut case = Case::new(units(kind));
        let facts = ConnectionFacts { has_token: true, provider, is_held: false };
        case.hosts.set_connection(stamp(), facts);
        case.loads(now(0)).len()
    };
    assert_eq!(loads(UnitKind::Owner, ProviderKind::GitHub), 3);
    assert_eq!(loads(UnitKind::Group, ProviderKind::GitLab), 3);
    assert_eq!(loads(UnitKind::Project, ProviderKind::GitLab), 3);
    assert_eq!(loads(UnitKind::Project, ProviderKind::AzureDevOps), 2);
    assert_eq!(loads(UnitKind::Repository, ProviderKind::GitHub), 5);

    let mut case = Case::new(units(UnitKind::Owner));
    case.in_flight.insert(unit_key("u:0"));
    assert_eq!(case.loads(now(0)).len(), 2, "one flies already");
}

/// Regression (switch plan S3): the window rule was asked before the owner's want, so F5 or Retry
/// in an unfocused window loaded nothing. The owner's refresh goes out in any window, as the pages'
/// own loads did; the schedule's loads still wait for a focused, visible window.
#[test]
fn the_owners_refresh_loads_in_an_unfocused_window() {
    let asked = UnitFacts { pending: Some(user_want(at(10))), ..facts("repo:asked") };
    let mut case = Case::new(vec![asked, UnitFacts { answered_at: None, ..facts("repo:new") }]);
    for (visible, focused) in [(true, false), (false, false)] {
        case.presence = Some(Presence { visible, focused, last_input: Duration::ZERO });
        let loads = case.loads(now(10));
        assert_eq!(loads, [("repo:asked".to_owned(), Class::User, Cause::Asked)], "{visible}");
        let skipped = Decision::Skip { reason: Reason::NotVisible };
        assert_eq!(case.of(now(10), "repo:new"), skipped, "the schedule's load waits");
    }
}

/// Regression (switch plan S4): today's schedule stretched the interval by up to 10 %, so a list
/// shown for exactly one interval was not loaded again. Today's beat has no jitter; wave 4's
/// schedule keeps its own.
#[test]
fn todays_schedule_is_due_exactly_at_the_interval() {
    assert_eq!(
        (Schedule::today().interval, LIST_INTERVAL),
        (LIST_INTERVAL, Duration::from_secs(120))
    );
    assert!(Schedule::unseen().interval_jitter > 0.0, "wave 4 keeps its jitter");
    for seed in 0..CASES {
        let mut case = Case::new(vec![facts("repo:a")]);
        case.schedule = Schedule::today();
        case.seed = seed;
        let fresh = Decision::Wait { until: at(120), reason: Reason::Fresh };
        assert_eq!(case.of(after_ms(119_999), "repo:a"), fresh, "seed {seed}");
        assert_eq!(case.of(now(120), "repo:a"), load(Class::Visible, Cause::Due), "seed {seed}");
    }
}

/// Regression (switch plan S5): the interval counted from each answer's arrival, so units asked in
/// one request but landed milliseconds apart came due in different ticks and the batch split into
/// single requests. It counts from the ask; the 20 s rule of a lease that appears keeps counting
/// from the arrival.
#[test]
fn the_units_of_a_batch_come_due_together() {
    let landed =
        |id: &str, millis| UnitFacts { answered_at: Some(after_ms(millis).wall), ..facts(id) };
    let slow = UnitFacts { answered_at: Some(at(25)), ..facts("repo:slow") };
    let mut case = Case::new(vec![landed("repo:a", 3), landed("repo:b", 7), slow]);
    let fresh = Decision::Wait { until: at(120), reason: Reason::Fresh };
    for id in ["repo:a", "repo:b"] {
        assert_eq!(case.of(after_ms(119_000), id), fresh, "{id}");
    }
    assert_eq!(case.of(now(120), "repo:a"), load(Class::Visible, Cause::Due));

    case.leased_at.insert(unit_key("repo:slow"), at(30));
    assert_eq!(case.of(now(30), "repo:slow"), fresh, "answered 5 s before the lease appeared");
}

/// Regression (review of prl-switch, finding 11): the units of a request that failed as a whole
/// each drew their own retry jitter from their own failure time, milliseconds apart, so their
/// retries came due in different ticks and went out as single requests. Units that failed in one
/// request retry together.
#[test]
fn units_that_failed_in_one_request_retry_together() {
    let landed = |id: &str, millis| {
        let mut facts = failed(id, ProviderError::Network("reset".into()), 1);
        facts.error.as_mut().expect("failed").at = after_ms(millis).wall;
        facts
    };
    let mut case = Case::new(vec![landed("repo:a", 3), landed("repo:b", 7), landed("repo:c", 900)]);
    case.schedule = Schedule::today();
    let decided: Vec<Decision> =
        ["repo:a", "repo:b", "repo:c"].iter().map(|id| case.of(now(1), id)).collect();
    assert!(matches!(decided[0], Decision::Wait { reason: Reason::RetryAt, .. }), "{decided:?}");
    assert!(decided.iter().all(|decision| *decision == decided[0]), "{decided:?}");
}

/// Regression (switch plan S6): loads due by age started 200 ms apart one unit each, so ten starred
/// repositories became ten searches where one search covers ten. Units that share a request ride
/// along while it has room; the next request is staggered again.
#[test]
fn units_that_share_a_request_are_not_staggered_apart() {
    let shared =
        |id: &str, api| UnitFacts { unit: ListUnit { api, batch: 2, ..unit(id) }, ..facts(id) };
    let case = Case::new(vec![
        shared("repo:a", Api::Rest),
        shared("repo:b", Api::Rest),
        shared("repo:c", Api::Rest),
        shared("repo:d", Api::GraphQl),
    ]);
    let at_ms = |millis| WallTime::from_unix_millis(at(200).unix_millis() + millis);
    let staggered = |millis| Decision::Wait { until: at_ms(millis), reason: Reason::Staggered };
    let decided: Vec<Decision> =
        ["repo:a", "repo:b", "repo:c", "repo:d"].iter().map(|id| case.of(now(200), id)).collect();
    let due = load(Class::Visible, Cause::Due);
    assert_eq!(decided, [due, due, staggered(200), staggered(400)]);
}

/// Regression (switch plan S7): a saved copy younger than 20 s was not loaded when its list came on
/// screen; the pages always loaded a saved copy then. A lease that appears loads it whatever its
/// age; an answer of this run of the same age stays fresh.
#[test]
fn a_saved_copy_loads_when_its_lease_appears() {
    let saved = UnitFacts { origin: Some(Origin::Restored), asked_at: None, ..facts("repo:saved") };
    let mut case = Case::new(vec![saved, facts("repo:answered")]);
    for id in ["repo:saved", "repo:answered"] {
        case.leased_at.insert(unit_key(id), at(5));
    }
    assert_eq!(case.of(now(5), "repo:saved"), load(Class::Visible, Cause::Appeared));
    let fresh = Decision::Wait { until: at(120), reason: Reason::Fresh };
    assert_eq!(case.of(now(5), "repo:answered"), fresh);
}

/// The property tests' cases: the same on every run.
const CASES: u64 = 400;

/// splitmix64: a seeded generator of cases.
struct Gen(u64);

impl Gen {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        mixed ^ (mixed >> 31)
    }

    fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }

    fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        let index = self.below(u64::try_from(items.len()).unwrap());
        items[usize::try_from(index).unwrap()]
    }

    fn class(&mut self) -> u8 {
        u8::try_from(self.below(4)).unwrap()
    }
}

/// `millis` after the start on both clocks.
fn after_ms(millis: u64) -> Now {
    let wall = WallTime::from_unix_millis(START.unix_millis() + i64::try_from(millis).unwrap());
    Now { wall, mono: Duration::from_millis(millis) }
}

/// A unit with every fact drawn: lease, rank, kind, answer, want and failure.
fn drawn(draw: &mut Gen, id: &str) -> UnitFacts {
    let class = (!draw.chance(20)).then(|| draw.class());
    let rank = draw.pick(&[Rank::Mine, Rank::Named, Rank::Favorite, Rank::Rest]);
    let kind = draw.pick(&[UnitKind::Repository, UnitKind::Owner, UnitKind::Project]);
    let answered_at = (!draw.chance(20)).then(|| at(draw.below(600)));
    let pending = draw.chance(20).then(|| Pending {
        want: Want { by_user: draw.chance(50), class: draw.class() },
        not_before: at(draw.below(600)),
    });
    let facts = UnitFacts {
        unit: ListUnit { rank, kind, ..unit(id) },
        class,
        answered_at,
        pending,
        ..facts(id)
    };
    if !draw.chance(20) {
        return facts;
    }
    let error = match draw.pick(&[0, 401, 404, 429]) {
        0 => ProviderError::Network("reset".into()),
        429 => {
            let retry_after_secs = draw.below(300);
            ProviderError::RateLimited { host: "github.com".into(), retry_after_secs }
        }
        status => ProviderError::Status { status, path: "/x".into(), body: String::new() },
    };
    let failures = u32::try_from(1 + draw.below(5)).unwrap();
    UnitFacts { error: failed(id, error, failures).error, failures, ..facts }
}

/// A case of 1 to 12 drawn units at a drawn time, window and schedule, with jitter.
fn drawn_case(draw: &mut Gen) -> (Case, Now) {
    let count = 1 + draw.below(12);
    let units = (0..count).map(|index| drawn(draw, &format!("repo:{index}"))).collect();
    let mut case = Case::new(units);
    case.schedule = if draw.chance(50) { Schedule::today() } else { Schedule::unseen() };
    case.seed = draw.next();
    let now = now(600 + draw.below(600));
    let (visible, focused) = (draw.chance(70), draw.chance(70));
    case.presence = Some(Presence { visible, focused, last_input: now.mono });
    (case, now)
}

#[test]
fn no_unit_without_a_lease_is_ever_loaded() {
    for seed in 0..CASES {
        let mut draw = Gen(seed);
        let (case, now) = drawn_case(&mut draw);
        for decided in case.decide(now) {
            let facts = case.units.iter().find(|facts| facts.key == decided.key).unwrap();
            let is_leased = facts.class.is_some_and(|class| case.schedule.counts(class));
            let is_load = matches!(decided.decision, Decision::Load { .. });
            assert!(is_leased || !is_load, "case {seed}: {facts:?} loads without a lease");
        }
    }
}

/// Loads come class first, inside a class by rank; a unit the bound held is never more urgent than
/// a load of its kind that went.
#[test]
fn rank_orders_loads_inside_a_class_only() {
    for seed in 0..CASES {
        let mut draw = Gen(seed);
        let (mut case, now) = drawn_case(&mut draw);
        for facts in &mut case.units {
            (facts.pending, facts.error, facts.failures) = (None, None, 0);
        }
        let visible = case.presence.is_some_and(|presence| presence.visible);
        let class = |facts: &UnitFacts| {
            let lease = facts.class.unwrap_or(u8::MAX);
            class_of(if visible { lease } else { lease.max(KEPT) })
        };
        let facts_of = |key: &UnitKey| case.units.iter().find(|facts| facts.key == *key).unwrap();
        let decided = case.decide(now);
        let loads: Vec<(Class, &UnitFacts)> = decided
            .iter()
            .filter_map(|decided| match decided.decision {
                Decision::Load { class, .. } => Some((class, facts_of(&decided.key))),
                _ => None,
            })
            .collect();
        for pair in loads.windows(2) {
            let ((class_a, a), (class_b, b)) = (pair[0], pair[1]);
            let is_ordered =
                class_a > class_b || (class_a == class_b && a.unit.rank <= b.unit.rank);
            assert!(is_ordered, "case {seed}: {a:?} before {b:?}");
        }
        let bound = Decision::Skip { reason: Reason::BoundReached };
        for held in decided.iter().filter(|decided| decided.decision == bound) {
            let facts = facts_of(&held.key);
            for (load_class, load) in &loads {
                let is_same_kind = load.unit.kind == facts.unit.kind;
                assert!(!is_same_kind || *load_class >= class(facts), "case {seed}: {load:?}");
            }
        }
    }
}

/// Wants, fetches, landings and time in any order: an owner's refresh is served only by a fetch
/// sent at or after it, and whenever none flies while it waits, it loads.
#[test]
fn a_pending_refresh_is_never_dropped() {
    let open = key(StateFilter::Open);
    let wanted_by_user = Want { by_user: true, class: 0 };
    for seed in 0..CASES {
        let mut draw = Gen(seed);
        let (store, clock) = leased_store();
        let (mut flying, mut wanted): (Option<WallTime>, Option<WallTime>) = (None, None);
        for step in 0..40 {
            let now = Now { wall: clock.wall(), mono: clock.mono() };
            match draw.below(4) {
                0 => {
                    store.want(std::slice::from_ref(&open), wanted_by_user, now.wall);
                    wanted = Some(now.wall);
                }
                1 if flying.is_none() => {
                    let decision = decide_store(&store, now, &[]);
                    if matches!(decision, Decision::Load { .. }) {
                        flying = Some(now.wall);
                    }
                }
                2 => {
                    let Some(asked) = flying.take() else {
                        continue;
                    };
                    let unit = unit_key("repo:a");
                    if draw.chance(30) {
                        store.fail_unit(&unit, asked, ProviderError::Network("reset".into()));
                    } else {
                        store.merge_answer(&unit, asked, full(vec![row(1)]));
                    }
                    let is_later = wanted.is_some_and(|wanted| wanted > asked);
                    let pending = store.facts()[0].pending;
                    assert!(!is_later || pending.is_some(), "case {seed}, step {step}: swallowed");
                }
                _ => clock.advance(Duration::from_millis(draw.below(30_000))),
            }
            if flying.is_none() && store.facts()[0].pending.is_some() {
                let decision = decide_store(&store, now, &[]);
                let is_asked = matches!(decision, Decision::Load { cause: Cause::Asked, .. });
                assert!(is_asked, "case {seed}, step {step}: {decision:?}");
            }
        }
    }
}

/// Without the owner's refresh, a unit never loads sooner than its interval after its answer.
#[test]
fn a_units_load_rate_never_exceeds_its_interval_outside_a_user_refresh() {
    const SPAN_MS: u64 = 3 * 3_600 * 1_000;
    for seed in 0..CASES {
        let mut draw = Gen(seed);
        let mut case = Case::new(vec![facts("repo:a")]);
        case.schedule = if draw.chance(50) { Schedule::today() } else { Schedule::unseen() };
        case.seed = draw.next();
        let mut millis = 0;
        while millis < SPAN_MS {
            millis += draw.below(40_000);
            let now = after_ms(millis);
            let (visible, focused) = (draw.chance(80), draw.chance(80));
            case.presence = Some(Presence { visible, focused, last_input: now.mono });
            let Decision::Load { cause, .. } = case.of(now, "repo:a") else {
                continue;
            };
            let answered = case.units[0].answered_at.unwrap();
            assert_ne!(cause, Cause::Asked, "case {seed}");
            let age = now.wall.since(answered);
            assert!(age >= Duration::from_secs(120), "case {seed}: {cause:?} at {millis} ms");
            (case.units[0].asked_at, case.units[0].answered_at) = (Some(now.wall), Some(now.wall));
            if cause == Cause::Due {
                case.last_paced = Some(now.mono);
            }
        }
    }
}

/// A network failure is retried no later than its delay plus 20 % and no sooner than its delay
/// less 20 %: 5 s, 15 s, 60 s, then the interval.
#[test]
fn a_failed_unit_is_retried_within_its_bound() {
    for seed in 0..CASES {
        let mut draw = Gen(seed);
        let failures = u32::try_from(1 + draw.below(8)).unwrap();
        let network = ProviderError::Network("reset".into());
        let mut case = Case::new(vec![failed("repo:a", network, failures)]);
        case.schedule = Schedule::today();
        case.seed = draw.next();
        let index = usize::try_from(failures - 1).unwrap();
        let delay_ms = [5_000, 15_000, 60_000].get(index).copied().unwrap_or(120_000);
        let latest = after_ms(delay_ms * 12 / 10 + 1);
        let retried = case.of(latest, "repo:a");
        assert_eq!(retried, load(Class::Visible, Cause::Retry), "case {seed}, {failures} failures");
        let early = case.of(after_ms(delay_ms * 8 / 10 - 5), "repo:a");
        let is_waiting = matches!(early, Decision::Wait { reason: Reason::RetryAt, .. });
        assert!(is_waiting, "case {seed}, {failures} failures: {early:?}");
    }
}
