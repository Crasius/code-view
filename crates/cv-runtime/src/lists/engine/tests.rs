//! The engine on a scripted fetcher and a manual clock: batches, landings, pauses, found units,
//! the in-flight bound and the journal.

use std::sync::Arc;
use std::time::Duration;

use cv_testkit::clock::ManualClock;
use review_core::ProviderError;
use review_core::StateFilter;
use review_core::http;
use review_core::listing::{ErrorKind, Keep, ListUnit, Listed, UnitAnswer, UnitKind, UnitRequest};

use super::scripted::{Host, Scripted};
use super::{Engine, JournalLine, Logged, Parts};
use crate::background::Background;
use crate::lists::fixture::{at, full, key, row, store, unit, unit_key};
use crate::lists::policy::{Presence, Reason, Refusal, Schedule};
use crate::lists::{Lease, ListKey, ListState, ListStore};

const SEEN: Presence = Presence { visible: true, focused: true, last_input: Duration::ZERO };

struct Rig {
    store: ListStore,
    clock: ManualClock,
    engine: Engine,
    host: Arc<Host>,
    ctx: egui::Context,
    /// Dropped last: the loads run on it.
    _background: Background,
}

impl Rig {
    fn new(fetcher: Arc<Scripted>) -> Self {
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
            schedule: Schedule::today(),
            seed: 7,
        });
        Self { store, clock, engine, host, ctx, _background: background }
    }

    /// Plans `units` for the open list and leases it as a shown card.
    fn shown(&self, units: Vec<ListUnit>) -> ListKey {
        let open = key(StateFilter::Open);
        self.store.set_recipe(&open, Listed { units, keep: Keep::All });
        let lease = Lease { key: open.clone(), class: 1, repositories: Vec::new() };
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

/// A search for three repositories that fails is asked again for each repository alone, and each
/// lands on its own.
#[test]
fn a_batch_that_fails_is_asked_again_unit_by_unit() {
    let fetcher = Scripted::new(|requests| {
        if requests.len() > 1 { failing(requests, &server_error()) } else { rows(requests) }
    });
    let mut rig = Rig::new(fetcher.clone());
    let ids = ["repo:a", "repo:b", "repo:c"];
    let open = rig.shown(ids.iter().map(|id| kind(id, UnitKind::Repository, 3)).collect());

    rig.tick();
    let lines = rig.settle();

    let alone: Vec<Vec<String>> = ids.iter().map(|id| vec![(*id).to_owned()]).collect();
    let mut expected = vec![ids.iter().map(|id| (*id).to_owned()).collect::<Vec<_>>()];
    expected.extend(alone);
    assert_eq!(fetcher.calls(), expected, "one search, then each repository alone");
    assert_eq!(rig.store.view(&open).expect("planned").state, ListState::Checked);
    let loaded = lines.iter().filter(|line| matches!(line.logged, Logged::Loaded { .. })).count();
    assert_eq!(loaded, 3, "{lines:?}");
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

/// A paused host answers a load at once with a limit: the unit waits for the host's time, counts
/// no failure, and is not asked again before that time.
#[test]
fn a_pause_inside_a_load_becomes_waiting() {
    let limited = ProviderError::RateLimited { host: "github.com".into(), retry_after_secs: 600 };
    let fetcher = Scripted::new(move |requests| failing(requests, &limited));
    let mut rig = Rig::new(fetcher.clone());
    let open = rig.shown(vec![unit("repo:a")]);

    rig.tick();
    let lines = rig.settle();

    let until = at(600);
    assert_eq!(rig.store.view(&open).expect("planned").state, ListState::Waiting { until });
    let facts = rig.store.facts().into_iter().next().expect("one unit");
    assert_eq!(
        (facts.failures, facts.error.map(|error| error.kind)),
        (0, Some(ErrorKind::RateLimited))
    );
    assert_eq!(held_by(&lines, Reason::WaitingForHost), ["repo:a"]);
    let next = rig.engine.tick(SEEN, &rig.ctx).next;
    assert_eq!(next, Some(Duration::from_secs(600)), "the frame of the host's time");
    rig.clock.advance(Duration::from_secs(599));
    rig.tick();
    assert!(rig.engine.quiet(), "not asked again before the host's time");
    rig.clock.advance(Duration::from_secs(1));
    rig.tick();
    sent(&fetcher, 2);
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

/// Wave 4 switches the schedule by handing the engine another value: a hidden window loads
/// nothing today and loads on the unseen schedule.
#[test]
fn a_new_schedule_takes_effect_at_the_next_tick() {
    let fetcher = Scripted::new(rows);
    let mut rig = Rig::new(fetcher.clone());
    rig.shown(vec![unit("repo:a")]);
    let hidden = Presence { visible: false, focused: false, last_input: Duration::ZERO };

    rig.engine.tick(hidden, &rig.ctx);
    assert!(rig.engine.quiet(), "today nothing loads in a hidden window");
    rig.engine.set_schedule(Schedule::unseen());
    rig.engine.tick(hidden, &rig.ctx);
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

/// Each load gives a line when it ends; each unit held for a reason the owner may ask about gives
/// one line per reason, not one per tick.
#[test]
fn every_load_and_every_skip_gives_a_journal_line() {
    let fetcher = Scripted::new(|requests| {
        requests
            .iter()
            .map(|request| {
                let outcome = if request.unit.id.as_str() == "repo:gone" {
                    Err(ProviderError::Status {
                        status: 404,
                        path: "/x".into(),
                        body: String::new(),
                    })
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

    rig.host
        .set_pause(Some(http::Pause { resumes_in: Duration::from_secs(600), is_probing: false }));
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
