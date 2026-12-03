//! The policy on plain facts and a manual clock: the rules of the module doc one by one, then
//! properties over generated cases from a seeded generator (no property-test dependency).

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use cv_testkit::clock::ManualClock;
use review_core::http::{Api, Class};
use review_core::listing::{ErrorKind, ListUnit, Mode, Rank, UnitKind};
use review_core::{Clock, ProviderError, ProviderKind, StateFilter, WallTime};

use super::{
    BACKGROUND, Cause, ConnectionFacts, Decided, Decision, Gate, Hosts, Inputs, KEPT,
    LIST_INTERVAL, Now, Paused, Presence, Quota, Reason, Refusal, SHOWN, Schedule, UNSEEN_INTERVAL,
    class_of, decide,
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

/// The schedule without jitter, for exact times.
fn exact(schedule: &Schedule) -> Schedule {
    Schedule { interval_jitter: 0.0, retry_jitter: 0.0, ..schedule.clone() }
}

/// Unit `id`, leased by a shown card, answered at the start.
fn facts(id: &str) -> UnitFacts {
    UnitFacts {
        key: unit_key(id),
        unit: unit(id),
        class: Some(SHOWN),
        asked_at: Some(at(0)),
        answered_at: Some(at(0)),
        full_at: Some(at(0)),
        error: None,
        failures: 0,
        pending: None,
        origin: Some(Origin::Answered),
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
    /// The requests in flight per connection and kind, as the engine counts its started batches.
    requests: HashMap<(ConnectionStamp, UnitKind), usize>,
    hosts: Hosts,
    presence: Option<Presence>,
    last_paced: Option<Duration>,
    schedule: Schedule,
    seed: u64,
}

impl Case {
    /// `units`, each leased since the start, on the app's schedule without jitter.
    fn new(units: Vec<UnitFacts>) -> Self {
        let leased_at = units.iter().map(|facts| (facts.key.clone(), at(0))).collect();
        Self {
            units,
            leased_at,
            in_flight: HashSet::new(),
            requests: HashMap::new(),
            hosts: Hosts::default(),
            presence: None,
            last_paced: None,
            schedule: exact(&Schedule::unseen()),
            seed: 1,
        }
    }

    fn decide(&self, now: Now) -> Vec<Decided> {
        decide(&Inputs {
            units: &self.units,
            leased_at: &self.leased_at,
            in_flight: &self.in_flight,
            requests: &self.requests,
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

/// The store's one unit, decided at `now` on the app's schedule.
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
/// own units keep 120 s and the 90 others stretch to what the 1,000 an hour leave. Without a
/// background list they share all of it (345 s); a background list holds its tenth back, and the
/// 90 share 900 (386 s). With 20 others nothing stretches.
#[test]
fn the_idle_ceiling_stretches_favorite_and_rest_units() {
    let connection = |others: usize, background: bool| {
        let mut units = vec![
            UnitFacts { unit: ListUnit { rank: Rank::Mine, ..unit("mine:a") }, ..facts("mine:a") },
            UnitFacts { unit: ListUnit { rank: Rank::Mine, ..unit("mine:b") }, ..facts("mine:b") },
        ];
        for index in 0..others {
            let id = format!("repo:{index}");
            let rank = if index % 2 == 0 { Rank::Favorite } else { Rank::Rest };
            units.push(UnitFacts { unit: ListUnit { rank, ..unit(&id) }, ..facts(&id) });
        }
        if background {
            let id = "other:mine:a";
            let unit = ListUnit { rank: Rank::Mine, ..unit(id) };
            units.push(UnitFacts { unit, class: Some(BACKGROUND), ..facts(id) });
        }
        let mut case = Case::new(units);
        case.schedule = exact(&Schedule::unseen());
        case
    };
    let until = |case: &Case, id: &str| match case.of(now(1), id) {
        Decision::Wait { until, reason: Reason::Fresh } => until.since(at(0)),
        other => panic!("{id}: {other:?}"),
    };

    let crowded = connection(90, false);
    assert_eq!(until(&crowded, "mine:a"), Duration::from_secs(120));
    let stretched = until(&crowded, "repo:7");
    assert!((344_000..=346_000).contains(&stretched.as_millis()), "{stretched:?}");
    assert_eq!(until(&crowded, "repo:8"), stretched, "favorites alike");

    let with_background = connection(90, true);
    assert_eq!(until(&with_background, "mine:a"), Duration::from_secs(120));
    let stretched = until(&with_background, "repo:7");
    assert!((385_000..=387_000).contains(&stretched.as_millis()), "{stretched:?}");

    let small = connection(20, false);
    assert_eq!(until(&small, "repo:7"), Duration::from_secs(120));
}

/// Regression (review of prl-schedule's fix rounds, finding 4): once a connection's own units
/// alone used up the idle ceiling, the others got one request an hour between them (17 project
/// units of an Azure DevOps organization behind its 404: asked every 17 h in a visible window),
/// while the own units kept 120 s and sent more than the ceiling. The own units slow down too: the
/// others wait at most the longest away interval (900 s, ours) and the connection stays at or under
/// its room (1,000 an hour, 900 beside a background list). The one exception: where every seen
/// unit at that bound would exceed the room (more than 250 seen units at 1,000 an hour), every
/// seen unit shares the room evenly and waits longer than the bound. The own units never wait
/// longer than the others.
#[test]
fn own_units_past_the_ceiling_slow_too_and_the_others_stay_bounded() {
    let connection = |own: u32, others: u32, background: bool| {
        let ranked =
            |id: String, rank| UnitFacts { unit: ListUnit { rank, ..unit(&id) }, ..facts(&id) };
        let mut units: Vec<UnitFacts> =
            (0..own).map(|index| ranked(format!("mine:{index}"), Rank::Mine)).collect();
        units.extend((0..others).map(|index| ranked(format!("project:{index}"), Rank::Rest)));
        if background {
            let id = "other:mine:a";
            let unit = ListUnit { rank: Rank::Mine, ..unit(id) };
            units.push(UnitFacts { unit, class: Some(BACKGROUND), ..facts(id) });
        }
        Case::new(units)
    };
    let interval = |case: &Case, id: &str| match case.of(now(1), id) {
        Decision::Wait { until, reason: Reason::Fresh } => until.since(at(0)).as_secs_f64(),
        other => panic!("{id}: {other:?}"),
    };
    // Regression (review of prl-schedule-followups' fix round, entry 3): past 250 seen units (225
    // beside a background list) the own units got what the others left at 900 s, which made them
    // slower than the others (1,800 s against 900 s for 100 own and 200 others; 4,500 s for 5 own
    // and 249 others), and one unit more switched to the even share (918 s), a jump by a factor
    // of five. The rows from (2, 300) on lie past that edge (`None`: the even share), (5, 245) at
    // it. The rows before it pin the own and the other units' intervals in seconds (final review
    // of prl-schedule-followups, entry 1: the even share in place of the third region passed every
    // row): (5, 212) and (5, 213) lie on either side of the second region's end, (37, 17) gives the
    // doc's 143 s and 160 s beside a background list, and the first five rows the doc's slope near
    // the own units' saturation (entry 2): 32, 33 and 34 own units give one other unit 120 s, 360 s
    // and 900 s, and a background list moves three others from 120 s to 900 s.
    let cases = [
        (32, 1, false, 1_000.0, Some((120.0, 120.0))),
        (33, 1, false, 1_000.0, Some((120.0, 360.0))),
        (34, 1, false, 1_000.0, Some((122.892, 900.0))),
        (30, 3, false, 1_000.0, Some((120.0, 120.0))),
        (30, 3, true, 900.0, Some((121.622, 900.0))),
        (5, 212, false, 1_000.0, Some((120.0, 897.882))),
        (5, 213, false, 1_000.0, Some((121.622, 900.0))),
        (37, 17, false, 1_000.0, Some((142.918, 900.0))),
        (37, 17, true, 900.0, Some((160.096, 900.0))),
        (33, 15, true, 900.0, Some((141.429, 900.0))),
        (5, 244, false, 1_000.0, Some((750.0, 900.0))),
        (5, 245, false, 1_000.0, Some((900.0, 900.0))),
        (2, 300, false, 1_000.0, None),
        (100, 200, false, 1_000.0, None),
        (5, 246, false, 1_000.0, None),
        (5, 249, false, 1_000.0, None),
        (5, 250, false, 1_000.0, None),
        (2, 224, true, 900.0, None),
    ];
    let mut own_intervals = HashMap::new();
    for (own, others, background, room, expected) in cases {
        let case = connection(own, others, background);
        let (kept, stretched) = (interval(&case, "mine:0"), interval(&case, "project:0"));
        let row = format!("{own} own, {others} others, background {background}");
        // Whole milliseconds on both sides of one share.
        assert!(kept <= stretched + 0.002, "{row}: {kept} s, {stretched} s");
        if let Some((own_secs, others_secs)) = expected {
            // An interval counts whole milliseconds, the expected one is rounded to them.
            let near = |secs: f64, expected: f64| (secs - expected).abs() < 0.002;
            assert!(
                near(kept, own_secs) && near(stretched, others_secs),
                "{row}: {kept} s and {stretched} s, expected {own_secs} s and {others_secs} s"
            );
        } else {
            assert!((kept - stretched).abs() < 0.002, "{row}: {kept} s and {stretched} s");
        }
        let hourly = f64::from(own) * 3_600.0 / kept + f64::from(others) * 3_600.0 / stretched;
        // Due times count whole milliseconds: an interval may lie up to 1 ms short of its share.
        assert!(hourly <= room + 0.1, "{own} own every {kept} s: {hourly} requests an hour");
        own_intervals.insert((own, others, background), kept);
    }
    // One unit more or less on either side of an edge moves the own units' interval by less than
    // two per cent.
    for (fewer, more) in [(212, 213), (245, 246), (249, 250)] {
        let (before, after) = (own_intervals[&(5, fewer, false)], own_intervals[&(5, more, false)]);
        assert!((after - before).abs() < before * 0.02, "{fewer} to {more}: {before} s, {after} s");
    }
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
/// load as kept ones.
#[test]
fn a_window_that_is_not_visible_is_due_at_the_slow_interval() {
    assert_eq!(UNSEEN_INTERVAL, Duration::from_secs(300));
    let mut case = Case::new(vec![facts("repo:a")]);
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
}

/// A visible window counts as seen whether it has the focus or not: a shown card is due at its
/// interval, stretched by the jitter of up to 10 %, in class `Visible`. Before, an unfocused window
/// loaded nothing (finding unfocused-window-never-refreshes).
#[test]
fn a_visible_unfocused_window_is_due_at_the_interval() {
    for seed in 0..CASES {
        let mut case = Case::new(vec![facts("repo:a")]);
        case.schedule = Schedule::unseen();
        case.seed = seed;
        case.presence =
            Some(Presence { visible: true, focused: false, last_input: Duration::ZERO });
        let early = case.of(after_ms(119_999), "repo:a");
        assert!(matches!(early, Decision::Wait { reason: Reason::Fresh, .. }), "seed {seed}");
        let late = case.of(after_ms(132_001), "repo:a");
        assert_eq!(late, load(Class::Visible, Cause::Due), "seed {seed}");
    }
}

/// D9: a kept list (the overview behind another page, a repository list used last) is due at the
/// interval of a shown one, in class `Soon`. Before, a list no page showed was never refreshed
/// (finding hidden-lists-never-refresh).
#[test]
fn a_kept_list_is_due_at_the_foreground_interval() {
    let case = Case::new(vec![UnitFacts { class: Some(KEPT), ..facts("repo:kept") }]);
    let fresh = Decision::Wait { until: at(120), reason: Reason::Fresh };
    assert_eq!(case.of(after_ms(119_999), "repo:kept"), fresh);
    assert_eq!(case.of(now(120), "repo:kept"), load(Class::Soon, Cause::Due));
}

/// D28: the last-used other state filter stays current in class `Background`.
#[test]
fn the_last_used_other_state_is_kept_in_the_background() {
    let case = Case::new(vec![UnitFacts { class: Some(BACKGROUND), ..facts("repo:other") }]);
    assert_eq!(class_of(BACKGROUND), Class::Background);
    assert_eq!(case.of(now(120), "repo:other"), load(Class::Background, Cause::Due));
}

/// D15: a kept list the quota guard holds says why ("slowed") until the reset; shown, it loads in
/// class `Visible`, which the guard never refuses.
#[test]
fn a_slowed_list_loads_when_it_is_shown() {
    let mut case = Case::new(vec![UnitFacts { class: Some(KEPT), ..facts("repo:kept") }]);
    let low = Quota { remaining: 10, limit: Some(5_000), reset: Some(at(900)) };
    case.hosts.set_gate(stamp(), Api::Rest, Gate { pause: None, quota: Some(low) });
    let slowed = Decision::Wait { until: at(900), reason: Reason::Slowed };
    assert_eq!(case.of(now(200), "repo:kept"), slowed);
    case.units[0].class = Some(SHOWN);
    assert_eq!(case.of(now(200), "repo:kept"), load(Class::Visible, Cause::Due));
}

/// D8: after 30 min without input a unit loads every 300 s at most, after 2 h every 900 s; with
/// input it keeps 120 s.
#[test]
fn away_steps_stretch_the_interval() {
    let answered = |seconds| UnitFacts {
        asked_at: Some(at(seconds)),
        answered_at: Some(at(seconds)),
        ..facts("repo:a")
    };
    let idle = Presence { visible: true, focused: true, last_input: Duration::ZERO };
    let mut case = Case::new(vec![answered(1_800)]);
    case.presence = Some(idle);
    let fresh = |seconds| Decision::Wait { until: at(seconds), reason: Reason::Fresh };
    assert_eq!(case.of(now(2_000), "repo:a"), fresh(2_100));
    case.units = vec![answered(7_000)];
    assert_eq!(case.of(now(7_300), "repo:a"), fresh(7_900));

    case.presence = Some(Presence { last_input: Duration::from_secs(7_300), ..idle });
    assert_eq!(case.of(now(7_300), "repo:a"), load(Class::Visible, Cause::Due), "input again");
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
    case.requests.insert((stamp(), UnitKind::Owner), 1);
    assert_eq!(case.loads(now(0)).len(), 2, "one flies already");
}

/// Regression (review of the provider units, `prl-github-fix`): the bound counted units, so a batch
/// of 10 GitHub owners went out as searches of 3. It counts requests: 13 owners in batches of 10
/// are 2 searches, all 13 owners go out; 3 searches in flight hold the next one, and so do 3
/// requests of one owner each (the engine counts its started batches, `engine_tests.rs`).
#[test]
fn a_batch_goes_out_whole_under_the_in_flight_bound() {
    let owner = |index: usize| {
        let id = format!("owner:{index}");
        let unit = ListUnit { kind: UnitKind::Owner, batch: 10, ..unit(&id) };
        UnitFacts { unit, answered_at: None, ..facts(&id) }
    };
    let case = Case::new((0..13).map(owner).collect());
    assert_eq!(case.loads(now(0)).len(), 13, "two searches carry the 13 owners");

    let mut case = Case::new((0..31).map(owner).collect());
    for index in 0..21 {
        case.in_flight.insert(unit_key(&format!("owner:{index}")));
    }
    case.requests.insert((stamp(), UnitKind::Owner), 3);
    assert_eq!(case.loads(now(0)).len(), 0, "three searches fly, the bound is reached");
    case.in_flight.remove(&unit_key("owner:20"));
    case.requests.insert((stamp(), UnitKind::Owner), 2);
    assert_eq!(case.loads(now(0)).len(), 10, "two searches fly: one more of 10 goes out");
}

/// Regression (switch plan S3): the window rule was asked before the owner's want, so F5 or Retry
/// in an unfocused window loaded nothing. The owner's refresh goes out in any window in class
/// `User`; the schedule's loads go out in the class of the window.
#[test]
fn the_owners_refresh_loads_in_an_unfocused_window() {
    let asked = UnitFacts { pending: Some(user_want(at(10))), ..facts("repo:asked") };
    let mut case = Case::new(vec![asked, UnitFacts { answered_at: None, ..facts("repo:new") }]);
    for (visible, class) in [(true, Class::Visible), (false, Class::Soon)] {
        case.presence = Some(Presence { visible, focused: false, last_input: Duration::ZERO });
        let loads = case.loads(now(10));
        let expected = [
            ("repo:asked".to_owned(), Class::User, Cause::Asked),
            ("repo:new".to_owned(), class, Cause::Appeared),
        ];
        assert_eq!(loads, expected, "visible: {visible}");
    }
}

/// The shown card's interval with a token is our 120 s; the app's schedule stretches it by up to
/// 10 %, so the units of many lists drift apart.
#[test]
fn the_interval_is_ours_with_its_jitter() {
    assert_eq!(
        (Schedule::unseen().interval, LIST_INTERVAL),
        (LIST_INTERVAL, Duration::from_secs(120))
    );
    assert!(Schedule::unseen().interval_jitter > 0.0, "the schedule keeps its jitter");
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

/// Regression (prl-schedule, the app on the jittered schedule): each unit drew its own interval
/// jitter, so the units of one card, asked together and staggered 200 ms apart, came due up to
/// 12 s apart: the card's chip kept the oldest answer's age after its first unit refreshed, and a
/// neighbour's later answer woke a failed unit before its retry step. The jitter is the
/// connection's: units asked together come due together, and connections still drift apart.
#[test]
fn the_units_of_a_connection_draw_one_jitter() {
    let staggered = [("repo:a", 0), ("repo:b", 200), ("repo:c", 400)];
    let asked = |(id, millis): &(&str, u64)| {
        let at = Some(after_ms(*millis).wall);
        UnitFacts { asked_at: at, answered_at: at, full_at: at, ..facts(id) }
    };
    let mut case = Case::new(staggered.iter().map(asked).collect());
    case.schedule = Schedule::unseen();
    let waits: Vec<i64> = staggered
        .iter()
        .map(|(id, millis)| match case.of(now(1), id) {
            Decision::Wait { until, reason: Reason::Fresh } => {
                until.unix_millis() - after_ms(*millis).wall.unix_millis()
            }
            other => panic!("{id}: {other:?}"),
        })
        .collect();
    assert!(waits.iter().all(|wait| *wait == waits[0]), "one jitter: {waits:?}");
    assert!((120_000..=132_000).contains(&waits[0]), "{waits:?}");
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
    case.schedule = Schedule::unseen();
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
    case.schedule = Schedule::unseen();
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
        case.schedule = Schedule::unseen();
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
        case.schedule = Schedule::unseen();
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

/// While a host's pause holds, no load is decided, the owner's refresh and a limited unit's retry
/// included, except one armed probe: none while the pause is not armed, at most one load of cause
/// probe while it is, and none while a unit of that host is in flight.
#[test]
fn no_load_is_decided_while_a_pause_holds_except_one_armed_probe() {
    let mut probes = 0;
    for seed in 0..CASES {
        let mut draw = Gen(seed);
        let (mut case, now) = drawn_case(&mut draw);
        let until = now.wall.plus(Duration::from_secs(1 + draw.below(3_600)));
        let is_armed = draw.chance(50);
        let paused = Paused { until, is_armed };
        case.hosts.set_gate(stamp(), Api::Rest, Gate { pause: Some(paused), quota: None });
        let flies = draw.chance(30);
        if flies {
            let count = u64::try_from(case.units.len()).unwrap();
            let index = usize::try_from(draw.below(count)).unwrap();
            case.in_flight.insert(case.units[index].key.clone());
        }
        let loads = case.loads(now);
        let allowed = usize::from(is_armed && !flies);
        let what = format!("case {seed}, armed {is_armed}, in flight {flies}: {loads:?}");
        assert!(loads.len() <= allowed, "{what}");
        assert!(loads.iter().all(|(_, _, cause)| *cause == Cause::Probe), "{what}");
        probes += loads.len();
    }
    assert!(probes > 0, "an armed probe went in some case");
}

/// Regression (review of prl-schedule, finding 9): kept and background units shared the idle
/// ceiling with the shown ones, so one look at another state filter (its cards stay leased in the
/// background) slowed the shown Favorite and Rest units from 222 s to 439 s. The shown and kept units
/// share the ceiling among themselves, less the background's share (a tenth, ours) while a
/// background list exists; the background units take what is left. A connection without one keeps
/// the whole ceiling for the shown units: 198 s here, 222 s once a background list holds its tenth
/// back, never 439 s.
#[test]
fn background_units_do_not_slow_the_shown_ones() {
    let ranked = |id: &str, rank, class| UnitFacts {
        unit: ListUnit { rank, ..unit(id) },
        class: Some(class),
        ..facts(id)
    };
    let units = |prefix: &str, class| {
        let mine = (0..3).map(|index| (format!("{prefix}mine:{index}"), Rank::Mine));
        let rest = (0..10).map(|index| (format!("{prefix}owner:{index}"), Rank::Rest));
        let favorite = (0..40).map(|index| (format!("{prefix}repo:{index}"), Rank::Favorite));
        let all: Vec<(String, Rank)> = mine.chain(rest).chain(favorite).collect();
        all.into_iter().map(|(id, rank)| ranked(&id, rank, class)).collect::<Vec<_>>()
    };
    let interval = |case: &Case, id: &str| match case.of(now(1), id) {
        Decision::Wait { until, reason: Reason::Fresh } => until.since(at(0)),
        other => panic!("{id}: {other:?}"),
    };
    let shown = Case::new(units("", SHOWN));
    let mut both = Case::new(units("", SHOWN));
    both.units.extend(units("other:", BACKGROUND));
    both.leased_at = both.units.iter().map(|facts| (facts.key.clone(), at(0))).collect();

    let seconds = |case: &Case, id: &str| interval(case, id).as_secs_f64().round();
    for (id, alone, beside) in [("mine:0", 120.0, 120.0), ("owner:3", 198.0, 222.0)] {
        assert_eq!(seconds(&shown, id), alone, "{id} without a background list");
        assert_eq!(seconds(&both, id), beside, "{id} beside one");
    }
    assert_eq!(interval(&both, "repo:7"), interval(&both, "owner:3"), "favorites alike");
    let background = interval(&both, "other:repo:7");
    assert!(background > interval(&both, "repo:7"), "{background:?}");
    assert_eq!(interval(&both, "other:mine:0"), background, "the background shares one rate");
    let hourly: f64 = both
        .units
        .iter()
        .map(|facts| 3_600.0 / interval(&both, facts.key.unit.as_str()).as_secs_f64())
        .sum();
    // Due times count whole milliseconds: an interval may lie up to 1 ms short of its share.
    assert!(hourly <= 1_000.0 + 0.01, "{hourly} list requests an hour");
}
