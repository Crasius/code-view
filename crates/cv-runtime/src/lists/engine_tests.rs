//! The engine on a scripted fetcher and a manual clock: batches, landings, pauses, the quota,
//! found units, the in-flight bound, the away steps and the journal.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use cv_testkit::clock::ManualClock;
use review_core::http::{self, Class, QuotaReading};
use review_core::listing::{
    ErrorKind, Keep, ListUnit, Listed, UnitAnswer, UnitKind, UnitRequest, Window,
};
use review_core::{Clock, ProviderError, StateFilter};

use super::scripted::{Host, Scripted};
use super::{Engine, JournalLine, Logged, Parts};
use crate::background::Background;
use crate::lists::fixture::{at, full, key, row, store, unit, unit_key};
use crate::lists::policy::{KEPT, Presence, Reason, Refusal, SHOWN, Schedule};
use crate::lists::{Lease, ListKey, ListState, ListStore, Want};

const SEEN: Presence = Presence { visible: true, focused: true, last_input: Duration::ZERO };

struct Rig {
    store: ListStore,
    clock: ManualClock,
    engine: Engine,
    host: Arc<Host>,
    ctx: egui::Context,
    /// Dropped last: the loads run on it.
    background: Background,
}

impl Rig {
    /// An engine on the app's schedule without the interval jitter, for exact times.
    fn new(fetcher: Arc<Scripted>) -> Self {
        Self::with(fetcher, Schedule { interval_jitter: 0.0, ..Schedule::unseen() })
    }

    fn with(fetcher: Arc<Scripted>, schedule: Schedule) -> Self {
        let (store, clock) = store();
        let ctx = egui::Context::default();
        let background = Background::new(ctx.clone());
        let host = Arc::new(Host::default());
        let engine = Engine::new(Parts {
            store: store.clone(),
            fetcher,
            gates: host.clone(),
            spawner: background.spawner(),
            clock: Arc::new(clock.clone()),
            schedule,
            seed: 7,
        });
        Self { store, clock, engine, host, ctx, background }
    }

    /// Plans `units` for the open list and leases it as a shown card.
    fn shown(&self, units: Vec<ListUnit>) -> ListKey {
        self.leased(units, SHOWN)
    }

    /// Plans `units` for the open list and leases it in the store's `class`.
    fn leased(&self, units: Vec<ListUnit>, class: u8) -> ListKey {
        let open = key(StateFilter::Open);
        self.store.set_recipe(&open, Listed { units, keep: Keep::All }, None);
        let lease = Lease { key: open.clone(), class, repositories: Vec::new() };
        self.store.set_leases("page", vec![lease]);
        open
    }

    fn tick(&mut self) -> Vec<JournalLine> {
        self.engine.tick(SEEN, &self.ctx).journal
    }

    /// Waits until no load flies, then ticks: the lines of the loads that ended and of that tick.
    fn settle(&mut self) -> Vec<JournalLine> {
        cv_testkit::poll_until("the loads to land", || self.engine.quiet());
        self.tick()
    }
}

fn kind(id: &str, kind: UnitKind, batch: usize) -> ListUnit {
    ListUnit { kind, batch, ..unit(id) }
}

/// Every request answered with one row.
fn rows(requests: &[UnitRequest]) -> Vec<UnitAnswer> {
    requests
        .iter()
        .map(|request| UnitAnswer {
            unit: request.unit.id.clone(),
            outcome: Ok(full(vec![row(1)])),
        })
        .collect()
}

fn failing(requests: &[UnitRequest], error: &ProviderError) -> Vec<UnitAnswer> {
    requests
        .iter()
        .map(|request| UnitAnswer { unit: request.unit.id.clone(), outcome: Err(error.clone()) })
        .collect()
}

fn server_error() -> ProviderError {
    ProviderError::Status { status: 502, path: "/search".into(), body: String::new() }
}

/// Waits until the fetcher was called `count` times: a load task calls it on the runtime.
fn sent(fetcher: &Scripted, count: usize) {
    cv_testkit::poll_until("the loads to be sent", || fetcher.calls().len() == count);
}

fn held_by(lines: &[JournalLine], reason: Reason) -> Vec<String> {
    lines
        .iter()
        .filter(|line| line.logged == Logged::Held(reason))
        .map(|line| line.unit.to_string())
        .collect()
}

/// A search for three repositories in which one repository fails asks that repository again
/// alone, and it lands on its own: one bad repository fails alone (D4).
#[test]
fn a_batch_that_fails_in_part_asks_the_failed_unit_alone() {
    let fetcher = Scripted::new(|requests| {
        if requests.len() == 1 {
            return rows(requests);
        }
        let mut answers = rows(requests);
        for answer in answers.iter_mut().filter(|answer| answer.unit.as_str() == "repo:b") {
            answer.outcome = Err(server_error());
        }
        answers
    });
    let mut rig = Rig::new(fetcher.clone());
    let ids = ["repo:a", "repo:b", "repo:c"];
    let open = rig.shown(ids.iter().map(|id| kind(id, UnitKind::Repository, 3)).collect());

    rig.tick();
    let lines = rig.settle();

    let search = ids.iter().map(|id| (*id).to_owned()).collect::<Vec<_>>();
    let expected = [search, vec!["repo:b".to_owned()]];
    assert_eq!(fetcher.calls(), expected, "one search, then the failed repository alone");
    assert_eq!(rig.store.view(&open).expect("planned").state, ListState::Checked);
    let loaded = lines.iter().filter(|line| matches!(line.logged, Logged::Loaded { .. })).count();
    assert_eq!(loaded, 3, "{lines:?}");
}

/// Regression (review of prl-gate-truth, finding 4): the units of a batch asked again alone
/// landed with their own ask times, so after an undecodable round each came due on its own and a
/// healed connection sent one request per unit and interval. They land with the batch's ask time
/// and share a request again.
#[test]
fn units_asked_alone_after_a_failed_batch_share_a_request_again() {
    let clock: Arc<OnceLock<ManualClock>> = Arc::new(OnceLock::new());
    let healed = Arc::new(AtomicBool::new(false));
    let fetcher = Scripted::new({
        let (clock, healed) = (clock.clone(), healed.clone());
        move |requests| {
            if healed.load(Ordering::SeqCst) {
                return rows(requests);
            }
            // Each request takes half a second, so the single asks leave at different times.
            if let Some(clock) = clock.get() {
                clock.advance(Duration::from_millis(500));
            }
            failing(requests, &ProviderError::Decode("a proxy's sign-in page".into()))
        }
    });
    let mut rig = Rig::new(fetcher.clone());
    assert!(clock.set(rig.clock.clone()).is_ok(), "set once");
    let ids = ["repo:a", "repo:b", "repo:c"];
    rig.shown(ids.iter().map(|id| kind(id, UnitKind::Repository, 3)).collect());

    rig.tick();
    rig.settle();
    assert_eq!(fetcher.calls().len(), 4, "the batch, then each unit alone: {:?}", fetcher.calls());
    healed.store(true, Ordering::SeqCst);
    for _ in 0..2 {
        let next = rig.engine.tick(SEEN, &rig.ctx).next.expect("a load is due");
        rig.clock.advance(next);
        rig.tick();
        rig.settle();
    }

    let together = ids.iter().map(|id| (*id).to_owned()).collect::<Vec<_>>();
    let calls = fetcher.calls();
    assert_eq!(calls.get(4..), Some([together.clone(), together].as_slice()), "{calls:?}");
}

/// Regression (review of prl-switch, finding 11): a search of ten repositories that failed as a
/// whole (the host down) was asked again for each repository alone, and the retries came due
/// apart, so each retry step sent single searches. The ten fail together and retry together: one
/// search per step.
#[test]
fn a_batch_that_fails_as_a_whole_retries_as_one_request() {
    let fetcher = Scripted::new(|requests| failing(requests, &server_error()));
    let mut rig = Rig::new(fetcher.clone());
    let ids: Vec<String> = (0..10).map(|index| format!("repo:{index}")).collect();
    rig.shown(ids.iter().map(|id| kind(id, UnitKind::Repository, 10)).collect());

    rig.tick();
    rig.settle();
    for _ in 0..3 {
        let next = rig.engine.tick(SEEN, &rig.ctx).next.expect("a retry is due");
        rig.clock.advance(next);
        rig.tick();
        rig.settle();
    }

    let calls = fetcher.calls();
    assert_eq!(calls.len(), 4, "the first search and its retries after 5, 15 and 60 s: {calls:?}");
    assert!(calls.iter().all(|call| call.len() == 10), "{calls:?}");
}

/// Regression (review of prl-policy-fix): a search that one repository makes fail as a whole (a
/// heavy search the host answers with 502) failed for all ten at every retry, and the nine good
/// repositories never loaded. Once the retry steps are used up, a whole failure is asked again unit
/// by unit: the bad repository fails alone and the others load.
#[test]
fn a_batch_that_fails_as_a_whole_past_the_steps_asks_each_unit_alone() {
    let fetcher = Scripted::new(|requests| {
        if requests.iter().any(|request| request.unit.id.as_str() == "repo:0") {
            return failing(requests, &server_error());
        }
        rows(requests)
    });
    let mut rig = Rig::new(fetcher.clone());
    let ids: Vec<String> = (0..10).map(|index| format!("repo:{index}")).collect();
    rig.shown(ids.iter().map(|id| kind(id, UnitKind::Repository, 10)).collect());

    rig.tick();
    rig.settle();
    for _ in 0..4 {
        let next = rig.engine.tick(SEEN, &rig.ctx).next.expect("a retry is due");
        rig.clock.advance(next);
        rig.tick();
        rig.settle();
    }

    let calls = fetcher.calls();
    let sizes: Vec<usize> = calls.iter().map(Vec::len).collect();
    assert_eq!(sizes, [[10; 5].as_slice(), &[1; 10]].concat(), "{calls:?}");
    let failed: Vec<String> = rig
        .store
        .facts()
        .into_iter()
        .filter(|facts| facts.error.is_some())
        .map(|facts| facts.key.unit.to_string())
        .collect();
    assert_eq!(failed, ["repo:0"]);
}

/// Regression (review of prl-gate-truth-fix2, should-fix 1): after four undecodable rounds the
/// units counted as past their retry steps, so the first whole network failure was asked again
/// unit by unit at once: one request per unit to a host that is down. Only a network or server
/// failure counts toward the steps of a whole failure; the batch is asked again as one request.
#[test]
fn a_network_failure_after_undecodable_rounds_retries_as_one_request() {
    let down = Arc::new(AtomicBool::new(false));
    let fetcher = Scripted::new({
        let down = down.clone();
        move |requests| {
            if down.load(Ordering::SeqCst) {
                return failing(requests, &ProviderError::Network("reset".into()));
            }
            failing(requests, &ProviderError::Decode("a proxy's sign-in page".into()))
        }
    });
    let mut rig = Rig::new(fetcher.clone());
    let ids = ["repo:a", "repo:b", "repo:c"];
    rig.shown(ids.iter().map(|id| kind(id, UnitKind::Repository, 3)).collect());

    rig.tick();
    rig.settle();
    for _ in 0..3 {
        let next = rig.engine.tick(SEEN, &rig.ctx).next.expect("a retry is due");
        rig.clock.advance(next);
        rig.tick();
        rig.settle();
    }
    assert_eq!(fetcher.calls().len(), 16, "four rounds of the batch and each unit alone");
    down.store(true, Ordering::SeqCst);
    let next = rig.engine.tick(SEEN, &rig.ctx).next.expect("a retry is due");
    rig.clock.advance(next);
    rig.tick();
    rig.settle();

    let calls = fetcher.calls();
    let together = ids.iter().map(|id| (*id).to_owned()).collect::<Vec<_>>();
    assert_eq!(calls.get(16..), Some([together].as_slice()), "{calls:?}");
}

/// Regression (review of prl-switch, finding 9): with the wall clock set back, a unit whose held
/// ask lay ahead of the clock was due, and the store refused the answer of every load, so the unit
/// was asked again at every tick. The answer lands and the unit is fresh again.
#[test]
fn a_unit_asked_before_the_clock_was_set_back_loads_once() {
    let fetcher = Scripted::new(rows);
    let mut rig = Rig::new(fetcher.clone());
    rig.shown(vec![unit("repo:a")]);
    rig.tick();
    rig.settle();
    rig.clock.jump_wall(-3_600_000);
    // The engine's next due time counts on the monotonic clock: its interval passes.
    rig.clock.advance(Duration::from_secs(120));
    let asked = rig.clock.wall();

    rig.tick();
    sent(&fetcher, 2);
    rig.settle();
    // Past the stagger that paces loads due by age.
    rig.clock.advance(Duration::from_secs(1));
    rig.settle();

    assert_eq!(fetcher.calls().len(), 2, "asked once after the clock was set back");
    let facts = rig.store.facts().into_iter().next().expect("one unit");
    assert_eq!(facts.asked_at, Some(asked), "the new answer is held");
}

/// Regression (review of prl-policy-fix): the time a lease reached a unit kept its date from before
/// the wall clock was set back. When the clock passed it again, the unit's answer since counted
/// as older than the lease and loaded once more, before its interval. A lease dated after now is
/// dated now.
#[test]
fn a_lease_from_before_the_clock_was_set_back_loads_nothing_more() {
    let fetcher = Scripted::new(rows);
    let mut rig = Rig::new(fetcher.clone());
    rig.shown(vec![unit("repo:a")]);
    rig.tick();
    rig.settle();
    rig.clock.jump_wall(-60_000);
    rig.engine.decide_again();
    rig.tick();
    sent(&fetcher, 2);
    rig.settle();

    // Past the old lease time, well inside the interval of the answer taken after the set-back.
    rig.clock.advance(Duration::from_secs(61));
    rig.engine.decide_again();
    rig.tick();
    rig.settle();
    assert_eq!(fetcher.calls().len(), 2, "no load before the interval");
}

/// The page that wanted a load went away while it ran: the answer lands all the same.
#[test]
fn an_answer_lands_although_its_lease_is_gone() {
    let fetcher = Scripted::held(rows);
    let mut rig = Rig::new(fetcher.clone());
    let open = rig.shown(vec![unit("repo:a")]);
    rig.tick();
    sent(&fetcher, 1);

    rig.store.set_leases("page", Vec::new());
    fetcher.release();
    rig.settle();

    let view = rig.store.view(&open).expect("planned");
    assert_eq!(view.rows.iter().map(|row| row.number).collect::<Vec<_>>(), [1]);
    assert_eq!(view.age, Some(at(0)));
}

/// A load meets the host's pause at the request gate itself (the policy saw none): the request
/// fails at once instead of waiting the pause out, and the unit waits for the host's time, counts
/// no failure, and is not asked again before that time.
#[test]
fn a_pause_inside_a_load_becomes_waiting() {
    // Port 9 (discard) on loopback: nothing listens, and nothing is sent while the pause holds.
    let origin = "http://127.0.0.1:9";
    let url = format!("{origin}/pulls");
    let _limited = http::report_limit(&url);
    let fetcher = Scripted::through(url, rows);
    let mut rig = Rig::new(fetcher.clone());
    let open = rig.shown(vec![unit("repo:a")]);

    rig.tick();
    // The service's gates read the same pause (`Gates::pause`); the scripted host is told.
    let gate_pause = Duration::from_secs(60);
    rig.host.set_pause(Some(http::Pause { resumes_in: gate_pause, probe: http::ProbeState::None }));
    let lines = rig.settle();

    let facts = rig.store.facts().into_iter().next().expect("one unit");
    let error = facts.error.expect("the load failed at the gate");
    assert_eq!((facts.failures, error.kind), (0, ErrorKind::RateLimited), "{:?}", error.error);
    let until = error.until().expect("a limit names the host's time");
    let wait = until.since(at(0));
    assert!((59..=60).contains(&wait.as_secs()), "the gate's pause of a minute: {wait:?}");
    assert_eq!(rig.store.view(&open).expect("planned").state, ListState::Waiting { until });
    assert_eq!(held_by(&lines, Reason::WaitingForHost), ["repo:a"]);
    let next = rig.engine.tick(SEEN, &rig.ctx).next;
    assert_eq!(next, Some(wait), "the frame of the host's time");
    rig.clock.advance(wait.saturating_sub(Duration::from_secs(1)));
    rig.tick();
    assert!(rig.engine.quiet(), "not asked again before the host's time");
    rig.clock.advance(Duration::from_secs(1));
    rig.host.set_pause(None);
    rig.tick();
    sent(&fetcher, 2);
    cv_testkit::poll_until("the second load to end", || rig.engine.quiet());
    http::resume(origin);
}

/// Regression (review of prl-engine): a unit held by a limit waited until its stored time although
/// the gate's pause had ended another way (a probe carried by a request that was no list request,
/// the pause's own end). The next tick after the pause ended frees it.
#[test]
fn a_pause_that_ended_without_a_list_answer_frees_the_held_unit_at_the_next_tick() {
    let limited = ProviderError::RateLimited { host: "github.com".into(), retry_after_secs: 3_000 };
    let fetcher = Scripted::new(move |requests| failing(requests, &limited));
    let mut rig = Rig::new(fetcher.clone());
    rig.shown(vec![unit("repo:a")]);
    rig.tick();
    rig.settle();
    let pause = http::Pause { resumes_in: Duration::from_mins(50), probe: http::ProbeState::None };
    rig.host.set_pause(Some(pause));
    rig.clock.advance(Duration::from_secs(10));
    rig.tick();
    assert_eq!(fetcher.calls().len(), 1, "the pause holds it");

    rig.host.set_pause(None);
    rig.tick();
    cv_testkit::poll_until("the load to end", || rig.engine.quiet());
    assert_eq!(fetcher.calls().len(), 2, "asked again at the tick after the pause ended");
}

/// Regression (review of prl-engine): the policy could not tell an armed probe from one that is
/// out, so while another caller's probe flew it sent one of its own, which met the pause. Only an
/// armed probe lets a load through.
#[test]
fn only_an_armed_probe_lets_a_load_through() {
    let fetcher = Scripted::new(rows);
    let mut rig = Rig::new(fetcher.clone());
    let out = http::Pause { resumes_in: Duration::from_secs(600), probe: http::ProbeState::Out };
    rig.host.set_pause(Some(out));
    rig.shown(vec![unit("repo:a")]);

    let lines = rig.tick();
    assert!(rig.engine.quiet(), "no load while the probe is out");
    assert_eq!(held_by(&lines, Reason::WaitingForHost), ["repo:a"]);

    rig.host.set_pause(Some(http::Pause { probe: http::ProbeState::Armed, ..out }));
    rig.tick();
    cv_testkit::poll_until("the probe to land", || rig.engine.quiet());
    assert_eq!(fetcher.calls(), [vec!["repo:a".to_owned()]], "the armed probe goes");
}

/// Regression (review of prl-engine): a load asked with the window the unit's last answer applied,
/// so the first load asked with none and a widened window was never asked for. The first load
/// asks with the window its list asks for, and after the page widened it the next load asks with
/// the wider one.
#[test]
fn a_load_asks_with_the_widest_window_of_its_lists() {
    let fetcher = Scripted::new(rows);
    let mut rig = Rig::new(fetcher.clone());
    let (open, merged) = (key(StateFilter::Open), key(StateFilter::Merged));
    let plan = |store: &ListStore, key: &ListKey, days| {
        let listed = Listed { units: vec![unit("repo:a")], keep: Keep::All };
        store.set_recipe(key, listed, Some(Window { days }));
    };
    plan(&rig.store, &open, 30);
    plan(&rig.store, &merged, 7);
    let lease = Lease { key: open.clone(), class: SHOWN, repositories: Vec::new() };
    rig.store.set_leases("page", vec![lease]);

    rig.tick();
    rig.settle();
    plan(&rig.store, &open, 90);
    rig.store.want(&[open], Want { by_user: true, class: 0 }, rig.clock.wall());
    rig.tick();
    rig.settle();

    assert_eq!(fetcher.windows(), [Some(Window { days: 30 }), Some(Window { days: 90 })]);
}

/// Regression (review of prl-service): the ask window counted every list that names the unit, so
/// an old list nobody shows kept widening the loads of the shown one after its page narrowed the
/// window. Only leased lists ask.
#[test]
fn an_unleased_list_does_not_widen_the_window() {
    let fetcher = Scripted::new(rows);
    let mut rig = Rig::new(fetcher.clone());
    let (open, merged) = (key(StateFilter::Open), key(StateFilter::Merged));
    for (list, days) in [(&open, 7), (&merged, 90)] {
        let listed = Listed { units: vec![unit("repo:a")], keep: Keep::All };
        rig.store.set_recipe(list, listed, Some(Window { days }));
    }
    let lease = Lease { key: open, class: SHOWN, repositories: Vec::new() };
    rig.store.set_leases("page", vec![lease]);

    rig.tick();
    rig.settle();

    assert_eq!(fetcher.windows(), [Some(Window { days: 7 })]);
}

/// D15 through the engine: a kept list on a host whose quota runs low waits for the reset the host
/// named, and loads once the window reset.
#[test]
fn a_low_quota_holds_a_kept_list_until_the_reset() {
    let fetcher = Scripted::new(rows);
    let mut rig = Rig::with(fetcher.clone(), Schedule::unseen());
    let reset = Duration::from_secs(600);
    let low = QuotaReading { remaining: 10, limit: Some(5_000), resets_in: Some(reset) };
    rig.host.set_quota(Some(low));
    rig.leased(vec![unit("repo:a")], KEPT);

    let tick = rig.engine.tick(SEEN, &rig.ctx);
    assert_eq!(held_by(&tick.journal, Reason::Slowed), ["repo:a"]);
    assert_eq!(tick.next, Some(reset), "the frame of the reset");
    assert!(rig.engine.quiet());

    rig.clock.advance(reset);
    // The gate knows no quota once its window reset (`http::quota`).
    rig.host.set_quota(None);
    rig.tick();
    sent(&fetcher, 1);
}

/// A batch goes out in the most urgent class of its units: the owner's refresh of one repository
/// takes the shown one batched with it along.
#[test]
fn a_batch_takes_the_most_urgent_class_of_its_units() {
    let fetcher = Scripted::new(rows);
    let mut rig = Rig::new(fetcher.clone());
    let (open, closed) = (key(StateFilter::Open), key(StateFilter::Closed));
    for (list, id) in [(&open, "repo:a"), (&closed, "repo:b")] {
        let units = vec![kind(id, UnitKind::Repository, 2)];
        rig.store.set_recipe(list, Listed { units, keep: Keep::All }, None);
    }
    let lease = |key: &ListKey| Lease { key: key.clone(), class: SHOWN, repositories: Vec::new() };
    rig.store.set_leases("page", vec![lease(&open), lease(&closed)]);
    rig.store.want(&[open], Want { by_user: true, class: 0 }, at(0));

    rig.tick();
    let lines = rig.settle();

    assert_eq!(fetcher.calls(), [vec!["repo:a".to_owned(), "repo:b".to_owned()]]);
    let classes: Vec<(String, Option<Class>)> =
        lines.iter().map(|line| (line.unit.to_string(), line.class)).collect();
    let user = Some(Class::User);
    assert_eq!(classes, [("repo:a".to_owned(), user), ("repo:b".to_owned(), user)]);
}

/// An engine on the unseen schedule whose one unit waits for the owner (a 404): only the away
/// steps give it a next time.
fn settled_on_a_missing_unit() -> Rig {
    let fetcher = Scripted::new(|requests| failing(requests, &not_found()));
    let mut rig = Rig::with(fetcher, Schedule::unseen());
    rig.shown(vec![unit("repo:gone")]);
    rig.tick();
    rig.settle();
    rig
}

/// Input alone (a mouse move, a keystroke) decides nothing again: no store copy, no gate read.
#[test]
fn input_alone_decides_nothing_again() {
    let mut rig = settled_on_a_missing_unit();
    let reads = rig.host.reads();

    rig.clock.advance(Duration::from_secs(10));
    let moved = Presence { last_input: Duration::from_secs(10), ..SEEN };
    rig.engine.tick(moved, &rig.ctx);
    assert_eq!(rig.host.reads(), reads);
}

/// Crossing an away step changes the intervals: the tick asks for that step's frame and decides
/// again there, then asks for the next step's.
#[test]
fn crossing_an_away_step_decides_again() {
    let mut rig = settled_on_a_missing_unit();
    let reads = rig.host.reads();

    rig.clock.advance(Duration::from_secs(10));
    let tick = rig.engine.tick(SEEN, &rig.ctx);
    assert_eq!(tick.next, Some(Duration::from_secs(1_790)), "the 30 min step");

    rig.clock.advance(Duration::from_secs(1_790));
    let tick = rig.engine.tick(SEEN, &rig.ctx);
    assert!(rig.host.reads() > reads, "the 30 min step decides again");
    assert_eq!(tick.next, Some(Duration::from_mins(90)), "then the 2 h step");
}

/// A unit that leaves the store leaves the journal's memory of its hold.
#[test]
fn a_unit_that_leaves_the_store_is_forgotten_by_the_journal() {
    let fetcher = Scripted::new(|requests| failing(requests, &not_found()));
    let mut rig = Rig::new(fetcher);
    rig.shown(vec![unit("repo:gone")]);
    rig.tick();
    let lines = rig.settle();
    assert_eq!(held_by(&lines, Reason::NotRetried(Refusal::NotFound)), ["repo:gone"]);
    assert!(rig.engine.logged.contains_key(&unit_key("repo:gone")));

    rig.store.set_connections(&[]);
    rig.tick();
    assert!(rig.engine.logged.is_empty(), "{:?}", rig.engine.logged);
}

fn not_found() -> ProviderError {
    ProviderError::Status { status: 404, path: "/x".into(), body: String::new() }
}

/// A reach lookup finds an owner: the owner's unit joins the list and loads at the next tick.
#[test]
fn found_units_are_loaded_on_the_next_tick() {
    let fetcher = Scripted::new(|requests| {
        requests
            .iter()
            .map(|request| {
                let mut answer = full(Vec::new());
                if request.unit.id.as_str() == "reach" {
                    answer.found = vec![kind("owner:acme", UnitKind::Owner, 1)];
                }
                UnitAnswer { unit: request.unit.id.clone(), outcome: Ok(answer) }
            })
            .collect()
    });
    let mut rig = Rig::new(fetcher.clone());
    rig.shown(vec![kind("reach", UnitKind::Reach, 1)]);

    rig.tick();
    rig.settle();
    rig.settle();

    assert_eq!(fetcher.calls(), [vec!["reach".to_owned()], vec!["owner:acme".to_owned()]]);
    assert!(rig.store.facts().iter().all(|facts| facts.answered_at.is_some()));
}

/// The engine takes another schedule as a value: a schedule that counts no shown lease loads
/// nothing, and the app's schedule loads the shown unit at the next tick.
#[test]
fn a_new_schedule_takes_effect_at_the_next_tick() {
    let fetcher = Scripted::new(rows);
    let mut rig = Rig::new(fetcher.clone());
    rig.engine.set_schedule(Schedule { counted: 0, ..Schedule::unseen() });
    rig.shown(vec![unit("repo:a")]);

    rig.tick();
    assert!(rig.engine.quiet(), "no counted lease, no load");
    rig.engine.set_schedule(Schedule::unseen());
    rig.tick();
    sent(&fetcher, 1);
}

/// The engine is quiet only while no load flies.
#[test]
fn quiet_is_false_while_a_load_runs() {
    let fetcher = Scripted::held(rows);
    let mut rig = Rig::new(fetcher.clone());
    rig.shown(vec![unit("repo:a")]);
    assert!(rig.engine.quiet());

    rig.tick();
    assert!(!rig.engine.quiet(), "a load flies");
    rig.tick();
    assert!(!rig.engine.quiet(), "a tick does not end it");

    fetcher.release();
    cv_testkit::poll_until("the load to land", || rig.engine.quiet());
}

/// A page tells a running load from a wanted one by the flight: only the units of a load that
/// runs are in it, from its start to its landing.
#[test]
fn only_the_units_of_a_running_load_are_in_flight() {
    let fetcher = Scripted::held(rows);
    let mut rig = Rig::new(fetcher.clone());
    rig.shown(vec![unit("repo:a")]);
    let (flying, other) = (unit_key("repo:a"), unit_key("repo:b"));
    assert!(!rig.engine.is_in_flight(&flying), "leased, not started");

    rig.tick();
    assert!(rig.engine.is_in_flight(&flying));
    assert!(!rig.engine.is_in_flight(&other), "no such load");

    fetcher.release();
    cv_testkit::poll_until("the load to land", || !rig.engine.is_in_flight(&flying));
}

/// Each load gives a line when it ends; each unit held for a reason the owner may ask about gives
/// one line per reason, not one per tick.
#[test]
fn every_load_and_every_skip_gives_a_journal_line() {
    let fetcher = Scripted::new(|requests| {
        requests
            .iter()
            .map(|request| {
                let outcome = if request.unit.id.as_str() == "repo:gone" {
                    Err(not_found())
                } else {
                    Ok(full(vec![row(1)]))
                };
                UnitAnswer { unit: request.unit.id.clone(), outcome }
            })
            .collect()
    });
    let mut rig = Rig::new(fetcher);
    rig.shown(vec![unit("repo:ok"), unit("repo:gone")]);

    rig.tick();
    let mut lines = rig.settle();
    // A change of the store that asks for no load: the next tick decides again.
    rig.store.retire_overlays();
    lines.extend(rig.tick());

    let outcome = |id: &str| {
        lines
            .iter()
            .filter(|line| line.unit.as_str() == id)
            .map(|line| line.logged.clone())
            .collect::<Vec<_>>()
    };
    assert!(matches!(outcome("repo:ok").as_slice(), [Logged::Loaded { rows: 1, .. }]), "{lines:?}");
    assert_eq!(
        outcome("repo:gone"),
        [
            Logged::Failed { kind: ErrorKind::NotFound, took: Duration::ZERO },
            Logged::Held(Reason::NotRetried(Refusal::NotFound))
        ],
        "the hold is written once although two ticks decided it"
    );

    rig.host.set_pause(Some(http::Pause {
        resumes_in: Duration::from_secs(600),
        probe: http::ProbeState::None,
    }));
    rig.clock.advance(Duration::from_secs(200));
    let lines = rig.tick();
    assert_eq!(held_by(&lines, Reason::WaitingForHost), ["repo:ok"]);
}

/// Five owner units of one connection: three fly, two wait for a free place.
#[test]
fn at_most_three_owner_units_fly_per_connection() {
    let fetcher = Scripted::held(rows);
    let mut rig = Rig::new(fetcher.clone());
    let owners = ["owner:a", "owner:b", "owner:c", "owner:d", "owner:e"];
    rig.shown(owners.iter().map(|id| kind(id, UnitKind::Owner, 1)).collect());

    let lines = rig.tick();
    sent(&fetcher, 3);
    assert_eq!(held_by(&lines, Reason::BoundReached), ["owner:d", "owner:e"]);
    rig.store.retire_overlays();
    rig.tick();
    assert_eq!(fetcher.calls().len(), 3, "no tick lifts the bound while three fly");

    fetcher.release();
    rig.settle();
    rig.settle();
    assert_eq!(fetcher.calls().len(), 5);
    assert!(rig.store.facts().iter().all(|facts| facts.answered_at.is_some()));
    assert!(owners.iter().all(|id| rig.store.facts().iter().any(|f| f.key == unit_key(id))));
}

/// Regression (review of prl-schedule, findings 4, 17 and 19): the next decision was held on the
/// monotonic clock alone. Where that clock stands still in sleep, a wake found the units hours past
/// their interval on the wall clock and loaded nothing until the old monotonic deadline. The wall
/// time of the next decision counts too.
#[test]
fn a_wall_clock_that_ran_ahead_decides_at_the_next_tick() {
    let fetcher = Scripted::new(rows);
    let mut rig = Rig::new(fetcher.clone());
    rig.shown(vec![unit("repo:a")]);
    rig.tick();
    rig.settle();
    assert_eq!(fetcher.calls().len(), 1);

    // Each step counts what reached the fetcher once the loads landed: a load that started and
    // already landed is not missed (review of prl-schedule's fix rounds, finding 14).
    rig.clock.advance(Duration::from_secs(30));
    rig.tick();
    rig.settle();
    assert_eq!(fetcher.calls().len(), 1, "fresh 30 s after its answer");
    // The wall clock moves 3 h, the monotonic one stands: a wake from sleep where it stops.
    rig.clock.jump_wall(3 * 3_600_000);
    rig.tick();
    rig.settle();
    assert_eq!(fetcher.calls().len(), 2, "due by the wall clock: loads now");

    // Back by 3 h: the monotonic due time stands as it was, nothing loads before it.
    rig.clock.jump_wall(-3 * 3_600_000);
    rig.clock.advance(Duration::from_secs(30));
    rig.tick();
    rig.settle();
    assert_eq!(fetcher.calls().len(), 2, "a clock set back loads nothing");
}

/// Gates that run a test's hook once, at the next connection read after it was armed: the engine
/// reads them while it decides, after the facts and the clock.
#[derive(Default)]
struct HookedGates {
    host: Host,
    hook: std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl HookedGates {
    fn arm(&self, hook: impl FnOnce() + Send + 'static) {
        *self.hook.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Box::new(hook));
    }
}

impl super::Gates for HookedGates {
    fn connection(&self, connection: &crate::lists::ConnectionStamp) -> super::ConnectionFacts {
        let hook = self.hook.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
        if let Some(hook) = hook {
            hook();
        }
        self.host.connection(connection)
    }

    fn pause(
        &self,
        connection: &crate::lists::ConnectionStamp,
        api: http::Api,
    ) -> Option<http::Pause> {
        self.host.pause(connection, api)
    }

    fn quota(
        &self,
        connection: &crate::lists::ConnectionStamp,
        api: http::Api,
    ) -> Option<QuotaReading> {
        self.host.quota(connection, api)
    }
}

/// Regression (review of prl-schedule's fix rounds, finding 5): a decision read the store's facts
/// before the flight, so a load that landed between the two reads was neither answered in the facts
/// nor in flight, and loaded a second time. The engine reads the flight first: a load that lands
/// while it decides (here inside the gates' read) is still in flight for that decision, and the
/// unit is not asked again.
#[test]
fn a_load_that_lands_while_the_engine_decides_is_not_sent_again() {
    let fetcher = Scripted::held(rows);
    let mut rig = Rig::new(fetcher.clone());
    let gates = Arc::new(HookedGates::default());
    rig.engine = Engine::new(Parts {
        store: rig.store.clone(),
        fetcher: fetcher.clone(),
        gates: gates.clone(),
        spawner: rig.background.spawner(),
        clock: Arc::new(rig.clock.clone()),
        schedule: Schedule { interval_jitter: 0.0, ..Schedule::unseen() },
        seed: 7,
    });
    rig.shown(vec![unit("repo:a")]);
    rig.tick();
    sent(&fetcher, 1);

    let (shared, landing) = (rig.engine.shared.clone(), fetcher.clone());
    gates.arm(move || {
        landing.release();
        cv_testkit::poll_until("the load to land", || shared.flight().units.is_empty());
    });
    rig.engine.decide_again();
    rig.tick();
    rig.settle();
    assert_eq!(fetcher.calls().len(), 1, "one load: {:?}", fetcher.calls());
    let view = rig.store.view(&key(StateFilter::Open)).expect("planned");
    assert_eq!(view.age, Some(at(0)), "the load landed");
}

/// A manual clock that runs a test's hook once, inside the next wall read after it was armed, and
/// moves 1 ms on before the hook: the tick's first read of the clock returns the time before.
struct HookedClock {
    clock: ManualClock,
    hook: std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl HookedClock {
    fn arm(&self, hook: impl FnOnce() + Send + 'static) {
        *self.hook.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Box::new(hook));
    }
}

impl Clock for HookedClock {
    fn wall(&self) -> review_core::WallTime {
        let wall = self.clock.wall();
        let hook = self.hook.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
        if let Some(hook) = hook {
            self.clock.advance(Duration::from_millis(1));
            hook();
        }
        wall
    }

    fn mono(&self) -> Duration {
        self.clock.mono()
    }
}

/// Regression (review of prl-schedule's fix rounds, finding 5, the clock's half): a decision that
/// took its `now` before reading the facts saw an answer that landed in between dated after that
/// `now`, took it for a clock set back and asked the unit again. The load lands at the tick's
/// first read of the clock, dated 1 ms after what that read returned; the decision reads the
/// clock after the facts, finds the answer fresh and asks nothing.
#[test]
fn a_load_that_lands_after_the_ticks_clock_read_is_fresh_for_the_decision() {
    let fetcher = Scripted::held(rows);
    let mut rig = Rig::new(fetcher.clone());
    let clock =
        Arc::new(HookedClock { clock: rig.clock.clone(), hook: std::sync::Mutex::default() });
    rig.engine = Engine::new(Parts {
        store: rig.store.clone(),
        fetcher: fetcher.clone(),
        gates: rig.host.clone(),
        spawner: rig.background.spawner(),
        clock: clock.clone(),
        schedule: Schedule { interval_jitter: 0.0, ..Schedule::unseen() },
        seed: 7,
    });
    rig.shown(vec![unit("repo:a")]);
    rig.tick();
    sent(&fetcher, 1);

    let (shared, landing) = (rig.engine.shared.clone(), fetcher.clone());
    clock.arm(move || {
        landing.release();
        cv_testkit::poll_until("the load to land", || shared.flight().units.is_empty());
    });
    rig.engine.decide_again();
    rig.tick();
    rig.settle();
    assert_eq!(fetcher.calls().len(), 1, "one load: {:?}", fetcher.calls());
    let waiting = rig.engine.waiting(&unit_key("repo:a")).map(|(_, reason)| reason);
    assert_eq!(waiting, Some(Reason::Fresh), "the answer is fresh for the decision");
}

/// Regression (review of prl-schedule's fix rounds, finding 9): no test failed when the tick
/// stopped asking egui for the frame of its next due time, the only wake of an idle or minimized
/// window for its lists. The tick asks for that frame, at the delay it returns. Frames that follow
/// without a change ask for that frame only, never for one at once: a wake due at once would draw
/// frames on end (the handover's item on the engine's repaint wake).
#[test]
fn the_tick_asks_egui_for_the_frame_of_the_next_due_time() {
    let fetcher = Scripted::new(rows);
    let mut rig = Rig::new(fetcher);
    rig.shown(vec![unit("repo:a")]);
    rig.tick();
    rig.settle();
    let delays = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = Arc::clone(&delays);
    rig.ctx.set_repaint_observer(move |info| {
        seen.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(info.delay);
    });
    let take =
        || std::mem::take(&mut *delays.lock().unwrap_or_else(std::sync::PoisonError::into_inner));

    rig.clock.advance(Duration::from_secs(1));
    rig.engine.decide_again();
    let tick = rig.engine.tick(SEEN, &rig.ctx);
    let next = tick.next.expect("a next due time");
    assert_eq!(next, Duration::from_secs(119), "the interval from the answer");
    let asked = take();
    assert!(asked.contains(&next), "the frame of the next due time: {asked:?}");

    for frame in 0..5 {
        let tick = rig.engine.tick(SEEN, &rig.ctx);
        assert_eq!(tick.next, Some(next), "frame {frame}: the same due time");
        let asked = take();
        assert!(
            !asked.is_empty() && asked.iter().all(|delay| *delay == next),
            "frame {frame}: only the frame of the next due time: {asked:?}"
        );
    }
}

/// Regression (review of prl-schedule, its lane's report): the in-flight bound divided the units in
/// flight by the batch size, so three owner units asked alone (a retry, a member refused from its
/// batch) counted as one request of ten, and a fourth request went out beside them. It counts the
/// requests started.
#[test]
fn three_single_unit_owner_requests_hold_a_fourth() {
    let fetcher = Scripted::held(rows);
    let mut rig = Rig::new(fetcher.clone());
    let owners = ["owner:a", "owner:b", "owner:c", "owner:d"];
    for count in 1..=owners.len() {
        rig.shown(owners[..count].iter().map(|id| kind(id, UnitKind::Owner, 10)).collect());
        rig.tick();
        // The next owner is due by its appearance after each tick: one request each.
        rig.clock.advance(Duration::from_secs(1));
    }
    let flying = owners.iter().filter(|id| rig.engine.is_in_flight(&unit_key(id))).count();
    assert_eq!(flying, 3, "three requests fly, the fourth waits: {:?}", fetcher.calls());
    fetcher.release();
    rig.settle();
}
