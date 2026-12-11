//! Tests of the gate: the rooms and their order, the pause decided twice, and the probe's life.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use reqwest::Client;
use tokio::task::JoinHandle;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::{DEFAULT_LIMITED_WAIT, Gate, Pass, Slot};
use crate::error::ProviderError;
use crate::http;
use crate::http::budget::test_host::{TestHost, Then};
use crate::http::budget::{self, Api, Class, Priority, ProbeState};

fn gate() -> Arc<Gate> {
    Arc::new(Gate::new("https://gate.test", Api::Rest))
}

/// Takes `count` slots of `class` at once.
async fn hold(gate: &Arc<Gate>, class: Class, count: usize) -> Vec<Slot> {
    let mut slots = Vec::new();
    for _ in 0..count {
        slots.push(gate.slot(&Priority::new(class)).await);
    }
    slots
}

/// A request of `class` that queues for a slot, then holds it until the test ends it; `order`
/// counts the slots handed out, so each task knows its turn.
fn queue(gate: &Arc<Gate>, class: Class, order: &Arc<AtomicUsize>) -> JoinHandle<(usize, Slot)> {
    let gate = gate.clone();
    let order = order.clone();
    tokio::spawn(async move {
        let slot = gate.slot(&Priority::new(class)).await;
        (order.fetch_add(1, Ordering::SeqCst), slot)
    })
}

async fn settle() {
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
}

fn held(gate: &Gate) -> [usize; Class::COUNT] {
    gate.lock().held
}

#[tokio::test(start_paused = true)]
async fn a_user_request_passes_queued_background_requests() {
    let gate = gate();
    let busy = hold(&gate, Class::Visible, 6).await;
    let order = Arc::new(AtomicUsize::new(0));
    let background = queue(&gate, Class::Background, &order);
    settle().await;
    let user = queue(&gate, Class::User, &order);
    settle().await;
    let mut busy = busy.into_iter();
    drop(busy.next());
    let (turn, _user_slot) = user.await.expect("the user request ran");
    assert_eq!(turn, 0, "the user request took the first free slot");
    assert!(!background.is_finished(), "the earlier background request still waits");
    drop(busy.next());
    let (turn, _slot) = background.await.expect("then the background request");
    assert_eq!(turn, 1);
}

#[tokio::test(start_paused = true)]
async fn background_holds_at_most_two_slots() {
    let gate = gate();
    let order = Arc::new(AtomicUsize::new(0));
    let tasks: Vec<_> = (0..4).map(|_| queue(&gate, Class::Background, &order)).collect();
    settle().await;
    assert_eq!(held(&gate), [2, 0, 0, 0], "two slots, although four are free");
    let visible = hold(&gate, Class::Visible, 4).await;
    assert_eq!(held(&gate), [2, 0, 4, 0], "the other four stay for the classes above");
    drop(visible);
    assert_eq!(held(&gate), [2, 0, 0, 0], "free slots change nothing for the room");
    for task in tasks {
        task.abort();
    }
}

#[tokio::test(start_paused = true)]
async fn soon_and_background_hold_at_most_four_slots() {
    let gate = gate();
    let order = Arc::new(AtomicUsize::new(0));
    let background: Vec<_> = (0..2).map(|_| queue(&gate, Class::Background, &order)).collect();
    let soon: Vec<_> = (0..4).map(|_| queue(&gate, Class::Soon, &order)).collect();
    settle().await;
    assert_eq!(held(&gate), [2, 2, 0, 0], "four slots below Visible");
    let visible = hold(&gate, Class::Visible, 2).await;
    assert_eq!(held(&gate), [2, 2, 2, 0], "two slots are kept for Visible and User");
    drop(visible);
    for task in background.into_iter().chain(soon) {
        task.abort();
    }
}

/// Regression for an aging rule that lifts a request into a higher class: it would take a slot
/// the rooms keep for the classes above it.
#[tokio::test(start_paused = true)]
async fn an_aged_background_request_never_takes_a_reserved_foreground_slot() {
    let gate = gate();
    let background = hold(&gate, Class::Background, 2).await;
    let user = hold(&gate, Class::User, 4).await;
    let order = Arc::new(AtomicUsize::new(0));
    let aged = queue(&gate, Class::Background, &order);
    settle().await;
    tokio::time::advance(Duration::from_secs(60)).await;
    drop(user);
    settle().await;
    assert!(!aged.is_finished(), "four free slots, none in the background room");
    assert_eq!(held(&gate), [2, 0, 0, 0]);
    drop(background);
    let (_, _slot) = aged.await.expect("a background slot");
}

#[tokio::test(start_paused = true)]
async fn a_background_request_goes_first_in_its_own_room_after_the_aging_bound() {
    let gate = gate();
    let busy = hold(&gate, Class::Visible, 5).await;
    let background_busy = hold(&gate, Class::Background, 1).await;
    let order = Arc::new(AtomicUsize::new(0));
    let background = queue(&gate, Class::Background, &order);
    settle().await;
    tokio::time::advance(Duration::from_secs(9)).await;
    let young = queue(&gate, Class::Visible, &order);
    settle().await;
    // Before the bound the higher class goes first.
    drop(background_busy);
    let (turn, young_slot) = young.await.expect("the visible request");
    assert_eq!(turn, 0);
    let early = queue(&gate, Class::Visible, &order);
    settle().await;
    tokio::time::advance(Duration::from_secs(1)).await;
    let later = queue(&gate, Class::Visible, &order);
    settle().await;
    drop(young_slot);
    let (turn, _slot) = background.await.expect("the aged background request");
    assert_eq!(turn, 1, "after 10 s it passes the younger visible requests");
    drop(busy);
    early.await.expect("the earlier visible request");
    later.await.expect("the later visible request");
}

/// The aging is a field of each gate, which the test seam `budget::set_aging` sets for one host
/// and API: switched off, a visible request that waited 11 s does not pass a new user request; at
/// the default it does.
#[tokio::test(start_paused = true)]
async fn aging_switched_off_keeps_the_order_of_classes() {
    let cases = [
        ("https://aging-default.test", None, Class::Visible),
        ("https://aging-off.test", Some(Duration::MAX), Class::User),
    ];
    for (origin, aging, first) in cases {
        if let Some(aging) = aging {
            budget::set_aging(origin, Api::Rest, aging);
        }
        let gate = super::of(origin, Api::Rest);
        let busy = hold(&gate, Class::Visible, 6).await;
        let order = Arc::new(AtomicUsize::new(0));
        let visible = queue(&gate, Class::Visible, &order);
        settle().await;
        tokio::time::advance(Duration::from_secs(11)).await;
        let user = queue(&gate, Class::User, &order);
        settle().await;
        let mut busy = busy.into_iter();
        drop(busy.next());
        settle().await;
        drop(busy);
        let (visible_turn, _visible) = visible.await.expect("the visible request");
        let (user_turn, _user) = user.await.expect("the user request");
        let turn = if first == Class::User { user_turn } else { visible_turn };
        assert_eq!(turn, 0, "{origin}: the {first:?} request takes the first free slot");
    }
}

#[tokio::test(start_paused = true)]
async fn retry_now_sends_one_probe_and_keeps_the_pause_on_a_limit_answer() {
    let gate = gate();
    gate.pause(Duration::from_mins(40), Some("c1"));
    let waiters: Vec<_> = (0..3)
        .map(|_| {
            let gate = gate.clone();
            tokio::spawn(async move { gate.wait_open().await })
        })
        .collect();
    settle().await;
    assert_eq!(gate.pass_without_waiting(), Err(Duration::from_mins(40)));
    gate.probe();
    settle().await;
    let mut waiters = waiters;
    let passed: Vec<_> = waiters.iter().filter(|waiter| waiter.is_finished()).collect();
    assert_eq!(passed.len(), 1, "one probe");
    let index = waiters.iter().position(JoinHandle::is_finished).expect("the probe");
    let Pass::Probe(probe) = waiters.swap_remove(index).await.expect("ran") else {
        panic!("the waiter passed as the probe");
    };
    assert_eq!(gate.pause_reading().expect("still paused").probe, ProbeState::Out);
    assert!(gate.pass_without_waiting().is_err(), "an optional request does not pass too");
    // The probe met the limit again: the host's new time holds, with no probe.
    gate.pause(Duration::from_mins(50), None);
    gate.spend_probe(probe);
    let pause = gate.pause_reading().expect("still paused");
    assert_eq!(pause.probe, ProbeState::None);
    assert_eq!(pause.resumes_in, Duration::from_mins(50));
    settle().await;
    assert!(!waiters.iter().any(JoinHandle::is_finished));
    // With no one waiting, the next optional request probes.
    for waiter in waiters {
        waiter.abort();
    }
    settle().await;
    gate.probe();
    let Ok(Pass::Probe(probe)) = gate.pass_without_waiting() else {
        panic!("the optional request probes");
    };
    assert!(gate.pass_without_waiting().is_err(), "one probe only");
    // A probe that failed without a limit keeps the pause too, with no probe left.
    gate.end_probe(probe, false);
    assert!(gate.pause_reading().is_some_and(|pause| pause.probe == ProbeState::None));
    assert!(gate.pass_without_waiting().is_err());
}

/// Regression: "trying one request now" showed as soon as "Retry now" armed the probe, also
/// when no request was there to carry it, so the banner claimed a request that never went out.
#[tokio::test(start_paused = true)]
async fn a_probe_reads_armed_until_a_request_carries_it() {
    let gate = gate();
    gate.pause(Duration::from_mins(40), None);
    gate.probe();
    assert_eq!(gate.pause_reading().expect("paused").probe, ProbeState::Armed);
    assert!(matches!(gate.pass_without_waiting(), Ok(Pass::Probe(_))));
    assert_eq!(gate.pause_reading().expect("paused").probe, ProbeState::Out);
}

/// Two pauses, each with a probe out: probe `a` through a 5 s pause that ran out, probe `b`
/// through a later 40 minute one.
async fn a_late_probe_and_a_current_one() -> (Arc<Gate>, u64, u64) {
    let gate = gate();
    let probe = || {
        gate.probe();
        match gate.pass_without_waiting() {
            Ok(Pass::Probe(number)) => number,
            other => panic!("a probe passes: {other:?}"),
        }
    };
    gate.pause(Duration::from_secs(5), None);
    let a = probe();
    tokio::time::advance(Duration::from_secs(6)).await;
    gate.pause(Duration::from_mins(40), None);
    let b = probe();
    (gate, a, b)
}

/// Regression: a verdict did not name its probe, so a slow probe's answer, arriving after its
/// pause ran out, decided a later pause's probe: its success lifted that pause with its own
/// probe unanswered, its failure left the later probe's success without effect, and its drop
/// sent a second probe beside the later one.
#[tokio::test(start_paused = true)]
async fn a_late_probe_verdict_leaves_a_later_pauses_probe_alone() {
    let (gate, a, _) = a_late_probe_and_a_current_one().await;
    gate.probe_succeeded(a);
    let pause = gate.pause_reading().expect("the later pause holds");
    assert_eq!(pause.probe, ProbeState::Out, "its own probe is still out");

    let (gate, a, b) = a_late_probe_and_a_current_one().await;
    gate.end_probe(a, false);
    gate.probe_succeeded(b);
    assert!(gate.pause_reading().is_none(), "the later probe's success ends its pause");

    let (gate, a, _) = a_late_probe_and_a_current_one().await;
    gate.end_probe(a, true);
    assert!(gate.pass_without_waiting().is_err(), "no second probe beside the later one");
}

/// Regression: every wait was cut to an hour, also the `Retry-After` a host sent.
#[tokio::test(start_paused = true)]
async fn a_pause_keeps_a_wait_longer_than_an_hour() {
    let gate = gate();
    gate.pause(Duration::from_mins(90), None);
    assert_eq!(gate.pass_without_waiting(), Err(Duration::from_mins(90)));
}

/// Regression: any limit answer cleared the probe in flight, so the probe read as answered
/// while it was still out, and when its request went away no other request probed instead.
#[tokio::test(start_paused = true)]
async fn another_requests_limit_leaves_the_probe_out() {
    let gate = gate();
    gate.pause(Duration::from_mins(40), None);
    gate.probe();
    let Ok(Pass::Probe(probe)) = gate.pass_without_waiting() else {
        panic!("the request probes");
    };
    gate.pause(Duration::from_mins(45), None);
    let pause = gate.pause_reading().expect("still paused");
    assert_eq!(pause.probe, ProbeState::Out, "the probe is still out");
    assert_eq!(pause.resumes_in, Duration::from_mins(45), "the host's new time holds");
    gate.end_probe(probe, true);
    assert!(
        matches!(gate.pass_without_waiting(), Ok(Pass::Probe(_))),
        "its request went away: the next one probes"
    );
}

/// A request waiting out the pause goes on when the pause ends by hand, and on its own once
/// the host's time is up.
#[tokio::test(start_paused = true)]
async fn a_paused_gate_waits_until_resume_or_the_hosts_time() {
    let gate = gate();
    let wait = |gate: &Arc<Gate>| {
        let gate = gate.clone();
        tokio::spawn(async move { gate.wait_open().await })
    };
    gate.pause(Duration::from_secs(30), Some("c1"));
    let first = wait(&gate);
    settle().await;
    assert!(!first.is_finished(), "the pause holds it");
    gate.resume();
    assert_eq!(first.await.expect("woken"), Pass::Open);
    assert!(gate.pause_reading().is_none());

    gate.pause(Duration::from_secs(30), None);
    let second = wait(&gate);
    settle().await;
    tokio::time::advance(Duration::from_secs(29)).await;
    settle().await;
    assert!(!second.is_finished(), "the host's time is not up");
    tokio::time::advance(Duration::from_secs(1)).await;
    assert_eq!(second.await.expect("woken"), Pass::Open);
    assert!(gate.pause_reading().is_none());
}

/// A limit a success answer's body reports ([`Gate::report_limit`]) on tokio's paused clock: the
/// wait it returns and the time the pause has left, both exact.
fn reported(gate: &Gate) -> (Duration, Duration) {
    let wait = gate.report_limit(None);
    (wait, gate.pause_reading().expect("paused").resumes_in)
}

/// Regression: a `RATE_LIMITED` body raised the pause its answer's headers named to our default,
/// so a reset 2 s away was waited out for a minute.
#[tokio::test(start_paused = true)]
async fn a_reported_limit_keeps_the_reset_its_pause_named() {
    let gate = gate();
    gate.pause_named(Duration::from_secs(2), None);
    assert_eq!(reported(&gate), (Duration::from_secs(2), Duration::from_secs(2)));
}

/// A pause that names no time (ours, or a limited status) is renewed to our default.
#[tokio::test(start_paused = true)]
async fn a_reported_limit_renews_a_default_pause_to_the_default() {
    let gate = gate();
    gate.pause(Duration::from_secs(30), None);
    assert_eq!(reported(&gate), (DEFAULT_LIMITED_WAIT, DEFAULT_LIMITED_WAIT));
}

/// A reset an earlier answer of the same pause named stands while it lies ahead, also for the
/// probe "Retry now" sent through that pause: 20 s, not the default's 60 s.
#[tokio::test(start_paused = true)]
async fn a_reported_limit_keeps_a_reset_an_earlier_answer_named() {
    let gate = gate();
    gate.pause_named(Duration::from_secs(20), None);
    gate.probe();
    let Ok(Pass::Probe(probe)) = gate.pass_without_waiting() else {
        panic!("the request probes");
    };
    assert_eq!(reported(&gate), (Duration::from_secs(20), Duration::from_secs(20)));
    gate.spend_probe(probe);
}

/// A later, shorter pause leaves the reset an earlier answer named: the limit keeps 40 s. The named
/// time lies under the default, so a pause that forgot it would wait the default's 60 s.
#[tokio::test(start_paused = true)]
async fn a_reported_limit_keeps_a_named_reset_through_a_shorter_pause() {
    let gate = gate();
    gate.pause_named(Duration::from_secs(40), None);
    gate.pause(Duration::from_secs(30), None);
    assert_eq!(reported(&gate), (Duration::from_secs(40), Duration::from_secs(40)));
}

/// A named time that passed does not stand: the pause that outlived it is renewed to the default.
#[tokio::test(start_paused = true)]
async fn a_reported_limit_after_its_named_reset_passed_waits_the_default() {
    let gate = gate();
    gate.pause(Duration::from_secs(30), None);
    gate.pause_named(Duration::from_secs(2), None);
    tokio::time::advance(Duration::from_secs(3)).await;
    assert_eq!(reported(&gate), (DEFAULT_LIMITED_WAIT, DEFAULT_LIMITED_WAIT));
}

/// A named time ends with its pause, whether "resume" ended it or the probe's success: a later
/// limit with no time of its own waits the default, not the old 10 minutes. The named time ends
/// because it lives in the pause (`Hold`); this guards that layout and fails once it is kept
/// outside it.
#[tokio::test(start_paused = true)]
async fn a_named_reset_ends_with_its_pause() {
    let resumed = gate();
    resumed.pause_named(Duration::from_mins(10), None);
    resumed.resume();
    assert_eq!(reported(&resumed), (DEFAULT_LIMITED_WAIT, DEFAULT_LIMITED_WAIT), "resumed");

    let probed = gate();
    probed.pause_named(Duration::from_mins(10), None);
    probed.probe();
    let Ok(Pass::Probe(probe)) = probed.pass_without_waiting() else {
        panic!("the request probes");
    };
    probed.probe_succeeded(probe);
    assert_eq!(reported(&probed), (DEFAULT_LIMITED_WAIT, DEFAULT_LIMITED_WAIT), "probed");
}

/// A limit a body reports inside a connection's work names that connection in the pause.
#[tokio::test(start_paused = true)]
async fn a_reported_limit_names_its_connection() {
    let origin = "https://reported-connection.test";
    budget::resume(origin);
    let url = format!("{origin}/api/graphql");
    let error = http::for_connection("c1", async { budget::report_limit(&url) }).await;
    assert!(matches!(error, ProviderError::RateLimited { .. }), "{error:?}");
    let pause = super::of(origin, Api::GraphQl).pause_reading().expect("paused");
    assert_eq!(pause.connections, ["c1"]);
    budget::resume(origin);
}

/// Through the real send path, on real time: the host answers, so it is not the tokio clock
/// that decides when. The pause is 40 minutes; nothing here waits it out.
#[tokio::test]
async fn a_probe_that_succeeds_lifts_the_pause() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_string("ok"))
        .mount(&server)
        .await;
    let origin = server.uri();
    budget::resume(&origin);
    let gate = super::of(&origin, Api::Rest);
    gate.pause(Duration::from_mins(40), None);
    let get = |path: &str| {
        let request = Client::new().get(format!("{origin}{path}")).build().expect("request");
        tokio::spawn(async move { budget::execute(&Client::new(), request).await })
    };
    let (first, second) = (get("/a"), get("/b"));
    let started = std::time::Instant::now();
    while gate.lock().waiting_open < 2 {
        assert!(started.elapsed() < Duration::from_secs(10), "both wait out the pause");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(server.received_requests().await.unwrap_or_default().is_empty());

    budget::probe(&origin);
    for request in [first, second] {
        let answer = tokio::time::timeout(Duration::from_secs(10), request)
            .await
            .expect("the probe's success let both go")
            .expect("ran");
        answer.expect("answered");
    }
    assert_eq!(server.received_requests().await.unwrap_or_default().len(), 2);
    assert!(budget::pause_of(&origin, Api::Rest).is_none(), "the pause is over");
}

/// A host whose `/low` answers a REST quota of 10 of 60 and whose `/high` answers 4,900 of 5,000,
/// both resetting in 50 minutes. A server of its own, outside wiremock's pool: a pooled server
/// comes back with its port, and so with the readings an earlier test left on its origin's gate.
async fn quota_host() -> MockServer {
    let server = MockServer::builder().start().await;
    let reset = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("after the epoch")
        .as_secs()
        + 3_000;
    for (path, limit, remaining) in [("/low", 60, 10), ("/high", 5_000, 4_900)] {
        let answer = ResponseTemplate::new(200)
            .insert_header("x-ratelimit-limit", limit.to_string())
            .insert_header("x-ratelimit-remaining", remaining.to_string())
            .insert_header("x-ratelimit-reset", reset.to_string())
            .insert_header("x-ratelimit-resource", "core");
        Mock::given(wiremock::matchers::path(path)).respond_with(answer).mount(&server).await;
    }
    server
}

/// Regression: the gate kept one quota reading per host and API, whichever connection's answer
/// came last, so a connection's quota guard read another token's quota. Each connection keeps
/// the reading its own answers brought, in either order of the answers.
#[tokio::test]
async fn a_quota_reading_belongs_to_the_connection_that_got_it() {
    for low_last in [true, false] {
        let server = quota_host().await;
        let origin = server.uri();
        let get = |connection: &'static str, path: &'static str| {
            let request = Client::new().get(format!("{origin}{path}")).build().expect("request");
            http::for_connection(connection, async move {
                budget::execute(&Client::new(), request).await.map(drop)
            })
        };
        let order = if low_last {
            [("high", "/high"), ("low", "/low")]
        } else {
            [("low", "/low"), ("high", "/high")]
        };
        for (connection, path) in order {
            get(connection, path).await.expect("answered");
        }
        let remaining = |connection| {
            budget::quota(&origin, Api::Rest, connection).map(|reading| reading.remaining)
        };
        assert_eq!(remaining(Some("low")), Some(10), "low last: {low_last}");
        assert_eq!(remaining(Some("high")), Some(4_900), "low last: {low_last}");
        assert_eq!(remaining(None), None, "no request went out without a connection");
        let low = budget::quota(&origin, Api::Rest, Some("low")).expect("a reading");
        assert_eq!(low.limit, Some(60));
    }
}

/// A request outside any connection keeps its reading under `None`, beside a connection's own.
#[tokio::test]
async fn a_reading_outside_a_connection_is_kept_under_none() {
    let server = quota_host().await;
    let origin = server.uri();
    let request =
        |path: &str| Client::new().get(format!("{origin}{path}")).build().expect("request");
    let low = request("/low");
    http::for_connection(
        "low",
        async move { budget::execute(&Client::new(), low).await.map(drop) },
    )
    .await
    .expect("answered");
    budget::execute(&Client::new(), request("/high")).await.expect("answered");

    let remaining =
        |connection| budget::quota(&origin, Api::Rest, connection).map(|reading| reading.remaining);
    assert_eq!(remaining(None), Some(4_900), "the request outside a connection");
    assert_eq!(remaining(Some("low")), Some(10), "the connection keeps its own");
}

/// A reading whose window reset since leaves the gate when the next reading is kept, so readings
/// of connections that are gone do not pile up.
#[tokio::test(start_paused = true)]
async fn a_reading_whose_window_reset_leaves_the_gate() {
    let gate = gate();
    let reading = super::QuotaReading {
        remaining: 10,
        limit: Some(60),
        resets_in: Some(Duration::from_secs(60)),
    };
    gate.keep_quota(Some("a"), reading);
    tokio::time::advance(Duration::from_secs(61)).await;
    gate.keep_quota(Some("b"), reading);

    let kept: Vec<Option<String>> = gate.lock().quota.keys().cloned().collect();
    assert_eq!(kept, [Some("b".to_owned())]);
}

/// Waits in real time until `count` requests wait out `gate`'s pause.
async fn waiting_open(gate: &Gate, count: usize) {
    let started = std::time::Instant::now();
    while gate.lock().waiting_open != count {
        assert!(started.elapsed() < Duration::from_secs(10), "{count} wait out the pause");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// What a GraphQL reader does (`provider-github`'s `graphql.rs`): a `RATE_LIMITED` body is
/// reported as the limit it is. Only the body decides a GraphQL probe, so the pause is still in
/// force, with the probe out, while the body is read.
async fn read_graphql(origin: String) -> crate::error::Result<()> {
    let url = format!("{origin}/api/graphql");
    let query = Client::new().post(&url).body(r#"{"query":"query { viewer { id } }"}"#);
    http::read_checked(query, |_, body| {
        let pause = budget::pause_of(&origin, Api::GraphQl);
        assert!(pause.is_some_and(|pause| pause.probe == ProbeState::Out), "{pause:?}");
        if String::from_utf8_lossy(body).contains("RATE_LIMITED") {
            return Err(budget::report_limit(&url));
        }
        Ok(())
    })
    .await
}

/// Regression: a GraphQL probe answered `200` with a `RATE_LIMITED` body (GitHub's spent
/// quota, here without a header) ended the pause on its status, before its body was read, and
/// every request waiting the pause out went to the limited host. Real time, as above.
#[tokio::test]
async fn a_graphql_probe_answered_rate_limited_keeps_the_pause() {
    let server = MockServer::start().await;
    let limited =
        r#"{"data":null,"errors":[{"type":"RATE_LIMITED","message":"API rate limit exceeded"}]}"#;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_string(limited))
        .mount(&server)
        .await;
    let origin = server.uri();
    budget::resume(&origin);
    let gate = super::of(&origin, Api::GraphQl);
    gate.pause(Duration::from_mins(40), None);
    let ask = || tokio::spawn(read_graphql(origin.clone()));
    let mut waiters = vec![ask(), ask()];
    waiting_open(&gate, 2).await;

    budget::probe(&origin);
    let started = std::time::Instant::now();
    let probe = loop {
        if let Some(index) = waiters.iter().position(JoinHandle::is_finished) {
            break waiters.swap_remove(index);
        }
        assert!(started.elapsed() < Duration::from_secs(10), "the probe is answered");
        tokio::time::sleep(Duration::from_millis(5)).await;
    };
    let answer = probe.await.expect("the probe's reader ran");
    assert!(matches!(answer, Err(ProviderError::RateLimited { .. })), "{answer:?}");
    settle().await;
    assert!(!waiters.iter().any(JoinHandle::is_finished), "the other request still waits");
    assert_eq!(gate.lock().waiting_open, 1);
    assert_eq!(server.received_requests().await.unwrap_or_default().len(), 1, "one probe");
    let pause = budget::pause_of(&origin, Api::GraphQl).expect("the pause holds");
    assert_eq!(pause.probe, ProbeState::None, "the limit answered the probe");
    for waiter in waiters {
        waiter.abort();
    }
    budget::resume(&origin);
}

/// A GraphQL probe whose body says nothing of a limit ends the pause. Real time, as above.
#[tokio::test]
async fn a_graphql_probe_with_a_readable_body_lifts_the_pause() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"data":{}}"#))
        .mount(&server)
        .await;
    let origin = server.uri();
    let gate = super::of(&origin, Api::GraphQl);
    gate.pause(Duration::from_mins(40), None);
    budget::probe(&origin);
    read_graphql(origin.clone()).await.expect("answered");
    assert!(budget::pause_of(&origin, Api::GraphQl).is_none(), "the pause is over");
}

/// Waits in real time until `done` holds.
async fn until(what: &str, done: impl Fn() -> bool) {
    let started = std::time::Instant::now();
    while !done() {
        assert!(started.elapsed() < Duration::from_secs(10), "{what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// A GraphQL read through `origin`'s paused gate with its probe armed, as "Retry now" leaves
/// it; the reader decodes the body as JSON.
fn probe_graphql(origin: &str) -> JoinHandle<crate::error::Result<serde_json::Value>> {
    super::of(origin, Api::GraphQl).pause(Duration::from_mins(40), None);
    budget::probe(origin);
    let query = Client::new().post(format!("{origin}/api/graphql")).body("{}");
    tokio::spawn(http::read_checked(query, |_, body| Ok(serde_json::from_slice(body)?)))
}

fn probe_of(origin: &str) -> Option<ProbeState> {
    budget::pause_of(origin, Api::GraphQl).map(|pause| pause.probe)
}

/// Regression: a GraphQL probe whose body never arrived whole, or did not decode, counted as a
/// success: the pause ended although only the body tells whether GitHub still limits, and
/// every request waiting the pause out went to the host.
#[tokio::test]
async fn a_graphql_probe_without_a_readable_body_keeps_the_pause() {
    let cut = "HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\n{\"data\":";
    let host = TestHost::start(cut, Then::Close);
    host.release();
    let answer = probe_graphql(&host.origin).await.expect("ran");
    assert!(answer.is_err(), "the body broke off: {answer:?}");
    assert_eq!(probe_of(&host.origin), Some(ProbeState::Armed), "paused, probe armed again");

    let proxy =
        "HTTP/1.1 200 OK\r\nContent-Length: 18\r\nConnection: close\r\n\r\n<html>proxy</html>";
    let host = TestHost::start(proxy, Then::Close);
    host.release();
    let answer = probe_graphql(&host.origin).await.expect("ran");
    assert!(matches!(answer, Err(ProviderError::Decode(_))), "{answer:?}");
    assert_eq!(probe_of(&host.origin), Some(ProbeState::Armed), "paused, probe armed again");
}

/// Regression: a GraphQL probe whose read went away during the body (its screen closed)
/// counted as a success and ended the pause.
#[tokio::test]
async fn a_graphql_probe_cancelled_during_its_body_is_armed_again() {
    let half = "HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{\"data\":";
    let host = TestHost::start(half, Then::Hold);
    let read = probe_graphql(&host.origin);
    until("the probe reaches the host", || host.received() == 1).await;
    host.release();
    // The slot is let go once the headers are in: the read is in the body now.
    until("the headers arrive", || budget::slots(&host.origin, Api::GraphQl).held == [0; 4]).await;
    read.abort();
    assert!(read.await.is_err_and(|error| error.is_cancelled()));
    assert_eq!(probe_of(&host.origin), Some(ProbeState::Armed), "paused, probe armed again");
}

/// Regression: the pause was read only before a request queued for its slot, so the requests
/// queued behind six limited ones went out into the pause their answers began, one per freed
/// slot: twice the backlog against a host that said "limited".
#[tokio::test]
async fn queued_requests_are_not_sent_into_a_pause() {
    let limited = "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 2400\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    for may_wait in [false, true] {
        let host = TestHost::start(limited, Then::Close);
        let origin = host.origin.clone();
        let client = Client::new();
        let requests: Vec<_> = (0..9)
            .map(|number| {
                let request = client.get(format!("{origin}/{number}")).build().expect("request");
                let client = client.clone();
                let send = async move { budget::execute(&client, request).await.map(drop) };
                if may_wait {
                    tokio::spawn(send)
                } else {
                    tokio::spawn(budget::without_waiting(send))
                }
            })
            .collect();
        until("six at the host, three queued", || {
            host.received() == 6 && budget::slots(&origin, Api::Rest).queued == 3
        })
        .await;
        host.release();
        if may_wait {
            let gate = super::of(&origin, Api::Rest);
            until("all nine wait out the pause", || gate.lock().waiting_open == 9).await;
            for request in requests {
                request.abort();
            }
        } else {
            for request in requests {
                let answer = request.await.expect("ran");
                assert!(matches!(answer, Err(ProviderError::RateLimited { .. })), "{answer:?}");
            }
        }
        assert_eq!(host.received(), 6, "nothing more went out into the pause");
        assert!(budget::pause_of(&origin, Api::Rest).is_some());
        budget::resume(&origin);
    }
}

/// Regression: an error answer held its slot while its body was read, also where the body cannot
/// make it a limit (only a 403 or 429 can be one), so a slow error body kept one of six slots for
/// nothing, up to the client's timeout.
#[tokio::test]
async fn an_error_answer_frees_its_slot_before_its_body() {
    let half = "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 100\r\n\r\n{\"error\":";
    let host = TestHost::start(half, Then::Hold);
    let request = Client::new().get(format!("{}/broken", host.origin)).build().expect("request");
    let send =
        tokio::spawn(async move { budget::execute(&Client::new(), request).await.map(drop) });
    let slots = || budget::slots(&host.origin, Api::Rest);
    until("the request at the host", || host.received() == 1 && slots().held == [0, 0, 0, 1]).await;
    host.release();
    until("the slot freed at the headers", || slots().held == [0; 4]).await;
    assert!(!send.is_finished(), "the body is still on its way");
    send.abort();
}

/// GitHub GraphQL's spent quota: 200 with a `RATE_LIMITED` error (documented).
const RATE_LIMITED: &str =
    r#"{"data":null,"errors":[{"type":"RATE_LIMITED","message":"API rate limit exceeded"}]}"#;

/// The `graphql` quota spent until `reset_in` from now, as GitHub's headers name it (documented).
fn spent_for(reset_in: Duration) -> Vec<(&'static str, String)> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("after the epoch");
    vec![
        ("x-ratelimit-limit", "5000".to_owned()),
        ("x-ratelimit-remaining", "0".to_owned()),
        ("x-ratelimit-reset", (now + reset_in).as_secs().to_string()),
        ("x-ratelimit-resource", "graphql".to_owned()),
    ]
}

/// A host whose GraphQL answers 200 with a `RATE_LIMITED` body and the headers of a quota spent
/// until `reset_in` from now ([`spent_for`], built here so the time does not run down before the
/// request). A server of its own, outside wiremock's pool, and its origin's gate resumed: the OS
/// may hand it a port an earlier test used, and gates are kept per origin, so a pause left there
/// would otherwise be waited out.
async fn limited_graphql(reset_in: Duration) -> (MockServer, String) {
    let server = MockServer::builder().start().await;
    let origin = server.uri();
    budget::resume(&origin);
    let mut answer = ResponseTemplate::new(200).set_body_string(RATE_LIMITED);
    for (name, value) in spent_for(reset_in) {
        answer = answer.insert_header(name, value.as_str());
    }
    Mock::given(method("POST")).respond_with(answer).mount(&server).await;
    (server, origin)
}

/// One GraphQL read of `origin` as `provider-github`'s `graphql.rs` reads: the `RATE_LIMITED`
/// body is reported through `report_limit`. Returns the error and the pause it left.
async fn report_limited(origin: &str) -> (ProviderError, budget::Pause) {
    let url = format!("{origin}/api/graphql");
    let query = Client::new().post(&url).body("{}");
    let answer = http::read_checked(query, |_, body| {
        if String::from_utf8_lossy(body).contains("RATE_LIMITED") {
            return Err(budget::report_limit(&url));
        }
        Ok(())
    })
    .await;
    let error = answer.expect_err("the body says limited");
    let pause = budget::pause_of(origin, Api::GraphQl).expect("a pause");
    (error, pause)
}

/// The seconds `error` tells the caller to wait, if it is a limit.
fn told(error: &ProviderError) -> Option<u64> {
    match error {
        ProviderError::RateLimited { retry_after_secs, .. } => Some(*retry_after_secs),
        _ => None,
    }
}

/// The whole seconds `pause` has left, rounded.
fn seconds_left(pause: budget::Pause) -> u64 {
    (pause.resumes_in + Duration::from_millis(500)).as_secs()
}

/// The whole path through a host, on real time: the headers' reset, then a `RATE_LIMITED` body,
/// keeps the reset instead of our default (60 s). The rule itself and its regression are pinned
/// exactly on the paused clock (the `a_reported_limit_*` tests). The headers name a reset 10 s away, read against the answer's `Date` in whole seconds:
/// each second boundary between building the header and the answer takes a second off, and the
/// error floors what is left. 5 to 10 s allow about four seconds of a stalled machine and still
/// tell the named reset from the regression's 60 s.
#[tokio::test]
async fn a_graphql_limit_waits_for_the_reset_its_headers_name() {
    let (_server, origin) = limited_graphql(Duration::from_secs(10)).await;
    let (error, pause) = report_limited(&origin).await;
    let expected = 5..=10;
    assert!(expected.contains(&seconds_left(pause)), "paused for {:?}", pause.resumes_in);
    assert!(
        told(&error).is_some_and(|secs| expected.contains(&secs)),
        "the error names the wait: {error:?}"
    );
    assert!(budget::pause_of(&origin, Api::Rest).is_none(), "REST goes on");
    budget::resume(&origin);
}

/// A probe ("Retry now") through an older default pause of 30 s, answered with a reset 10 s away
/// in its headers and the limit in its body: the older pause stays as it is (a pause never
/// shortens) and the limit spends the probe. Through a host, on real time; the other orders of
/// pauses are pinned exactly on the paused clock (the `a_reported_limit_*` tests). 25 to 30 s
/// allow about four seconds from the older pause to the reading on a stalled machine and still
/// tell the older pause from the default's 60 s and the reset's 10 s.
#[tokio::test]
async fn a_probes_reported_limit_keeps_the_older_pause() {
    let (server, origin) = limited_graphql(Duration::from_secs(10)).await;
    super::of(&origin, Api::GraphQl).pause(Duration::from_secs(30), None);
    budget::probe(&origin);
    let (error, pause) = report_limited(&origin).await;
    let expected = 25..=30;
    assert!(expected.contains(&seconds_left(pause)), "paused for {:?}", pause.resumes_in);
    assert!(told(&error).is_some_and(|secs| expected.contains(&secs)), "{error:?}");
    assert_eq!(pause.probe, ProbeState::None, "the limit spent the probe");
    assert_eq!(server.received_requests().await.unwrap_or_default().len(), 1);
    budget::resume(&origin);
}
