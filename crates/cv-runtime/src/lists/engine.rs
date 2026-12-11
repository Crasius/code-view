//! The list engine: the loads themselves, driven by the frames.
//!
//! The engine keeps no task alive. [`Engine::tick`] runs once per frame: it returns at once while
//! nothing is due and nothing changed (the store's change count, the loads that ended, the window),
//! and otherwise asks the policy (`policy.rs`), starts each due load as an ordinary background
//! task and asks egui for the frame of the next due time. No thread, no timer, no sleeping task:
//! every load counts in `Background::running`, so every wait on background work keeps its meaning.
//!
//! The next decision is due on two clocks: on the monotonic one (the away steps count there) and on
//! the wall clock (the policy's ages count there); a tick is due when either has passed. Where the
//! monotonic clock stands still while the machine sleeps, the wall clock still runs: std's
//! `Instant` is `CLOCK_MONOTONIC` on Linux and `mach_absolute_time` on macOS, which leave suspend
//! out (documented for those clocks); Windows' `QueryPerformanceCounter` counts it (documented, not observed
//! here). Nobody observed a wake on any of them. A wall clock set back leaves the monotonic due
//! time as it is. The request gate's pause and quota reading run on the monotonic clock alone
//! (`review_core::http`): after such a sleep a pause lasts its whole monotonic length.
//!
//! The in-flight bound counts requests: the engine keeps one entry per started batch, whatever
//! number of units it carries, and hands the count per connection and kind to the policy.
//!
//! A load is one batch: due units of one connection, kind and API, at most `ListUnit.batch` of
//! them, sent in one request through the [`Fetcher`] inside `http::in_class` (the most urgent class
//! of its units) and `http::without_waiting`: a paused host answers at once with a limit, which the
//! store keeps as "waiting until" on the unit, not as a failure. In a batch of more than one unit
//! whose units failed only in part, each failed unit is asked again alone, so one bad repository
//! fails alone (D4); it lands with the batch's ask time, so the units of the batch come due
//! together and share a request again. A batch whose every unit failed with a network or server
//! error failed as a whole: its units are not asked again one by one, and the
//! policy lets them retry together, in one request again. Once every unit of such a batch used up
//! its retry steps (the request is a retry at the interval), a whole failure is asked again unit by
//! unit after all: a host that is down cannot be told from one unit that fails the shared request
//! (a heavy search the host answers with 502), so the others load at the interval rate while an
//! outage costs single requests once per interval. The task merges each answer into the store
//! itself (the store's lock covers the merge only), so an answer lands whatever became of the page
//! that wanted it; the units it found join their lists there and load at the next tick.
//!
//! The engine hands its journal out as values ([`JournalLine`]): one line per load as it ends, and
//! one per unit held for a reason the owner may ask about (a held connection, a waiting host, our
//! budget, the in-flight bound, a failure that waits for the owner), once per reason. It writes no file and
//! never sees a token, a URL or a header.

mod task;

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use review_core::http::{self, Api, Class, ProbeState};
use review_core::listing::{ErrorKind, UnitAnswer, UnitId, UnitKind, UnitRequest};
use review_core::{Clock, WallTime};

use self::task::Batch;
use super::entry::{ConnectionStamp, UnitKey};
use super::policy::{
    self, Cause, ConnectionFacts, Decided, Decision, Gate, Hosts, Inputs, Now, Paused, Presence,
    Quota, Reason, Schedule,
};
use super::store::{ListStore, UnitFacts};
use crate::background::Spawner;

/// A load's answers on their way: one per unit asked, in any order.
pub type Answers = Pin<Box<dyn Future<Output = Vec<UnitAnswer>> + Send + 'static>>;

/// Loads units from their host. The work happens inside the returned future, which the engine
/// runs in the batch's request class: nothing is sent before it is polled.
pub trait Fetcher: Send + Sync + 'static {
    fn load(&self, connection: &ConnectionStamp, requests: &[UnitRequest]) -> Answers;
}

/// What the engine reads of a connection and its hosts' gates before it asks the policy; the
/// lists service answers from the connection settings, `http::pause_of` and `http::quota`.
pub trait Gates: Send + Sync + 'static {
    fn connection(&self, connection: &ConnectionStamp) -> ConnectionFacts;
    fn pause(&self, connection: &ConnectionStamp, api: Api) -> Option<http::Pause>;
    fn quota(&self, connection: &ConnectionStamp, api: Api) -> Option<http::QuotaReading>;
}

/// One line of the list journal.
#[derive(Debug, Clone, PartialEq)]
pub struct JournalLine {
    pub at: WallTime,
    /// The connection's id.
    pub connection: String,
    pub unit: UnitId,
    /// The unit's label (`ListUnit::label`).
    pub label: String,
    /// The load's class, or the class of the lease that reaches a held unit.
    pub class: Option<Class>,
    pub logged: Logged,
}

/// What a journal line says.
#[derive(Debug, Clone, PartialEq)]
pub enum Logged {
    Loaded {
        rows: usize,
        took: Duration,
    },
    Failed {
        kind: ErrorKind,
        took: Duration,
    },
    /// Held for this reason (`Reason`).
    Held(Reason),
}

/// What one tick did.
#[derive(Debug, Default)]
pub struct Tick {
    pub journal: Vec<JournalLine>,
    /// Until the next due time, when one is known; the tick asked egui for that frame.
    pub next: Option<Duration>,
}

/// What the engine is built from.
pub struct Parts {
    pub store: ListStore,
    pub fetcher: Arc<dyn Fetcher>,
    pub gates: Arc<dyn Gates>,
    /// The background runtime's spawner: every load counts as one of its tasks.
    pub spawner: Spawner,
    pub clock: Arc<dyn Clock>,
    pub schedule: Schedule,
    /// Seeds the jitter of intervals and retries.
    pub seed: u64,
}

/// The loads in flight and what the ended ones left for the next tick; shared with the load
/// tasks, which end on the runtime's threads.
#[derive(Default)]
struct Flight {
    units: HashSet<UnitKey>,
    /// Each started batch in flight by its number, with its connection and kind: the requests the
    /// in-flight bound counts.
    batches: HashMap<u64, (ConnectionStamp, UnitKind)>,
    /// The number the next batch gets.
    next_batch: u64,
    /// Counts the loads that ended.
    ended: u64,
    lines: Vec<JournalLine>,
}

/// What the last full tick saw; the next one decides again only when it moved. Of the owner's last
/// input only the away step counts: a mouse move or a keystroke alone decides nothing again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Seen {
    changes: u64,
    ended: u64,
    visible: bool,
    focused: bool,
    away_step: usize,
}

/// The list engine (module doc).
pub struct Engine {
    shared: Shared,
    gates: Arc<dyn Gates>,
    spawner: Spawner,
    schedule: Schedule,
    seed: u64,
    seen: Option<Seen>,
    /// The monotonic time of the next due decision.
    next_at: Option<Duration>,
    /// The wall time of the next due decision, beside the monotonic one (module doc).
    next_wall: Option<WallTime>,
    /// When a counted lease reached each unit.
    leased_at: HashMap<UnitKey, WallTime>,
    /// When the last load due by age started.
    last_paced: Option<Duration>,
    /// The reason each held unit was last journalled with.
    logged: HashMap<UnitKey, Reason>,
    /// The wait the last decision gave each unit: when, and why ([`Engine::waiting`]).
    waits: HashMap<UnitKey, (WallTime, Reason)>,
    /// The gates the last decision saw paused, with where their probe stood: a tick decides again
    /// when one of them ended or its probe moved (rule 4 of the policy).
    paused: Vec<(ConnectionStamp, Api, ProbeState)>,
}

impl Engine {
    pub fn new(parts: Parts) -> Self {
        let Parts { store, fetcher, gates, spawner, clock, schedule, seed } = parts;
        Self {
            shared: Shared { store, fetcher, clock, flight: Arc::default() },
            gates,
            spawner,
            schedule,
            seed,
            seen: None,
            next_at: None,
            next_wall: None,
            leased_at: HashMap::new(),
            last_paced: None,
            logged: HashMap::new(),
            waits: HashMap::new(),
            paused: Vec::new(),
        }
    }

    /// Switches the schedule's rules; the next tick decides with them.
    pub fn set_schedule(&mut self, schedule: Schedule) {
        self.schedule = schedule;
        self.seen = None;
    }

    /// Something the engine reads through [`Gates`] and does not watch changed (a connection was
    /// held or released): the next tick decides again.
    pub fn decide_again(&mut self) {
        self.seen = None;
    }

    /// No load in flight.
    pub fn quiet(&self) -> bool {
        self.shared.flight().units.is_empty()
    }

    /// A load of `unit` runs: from its start at a tick to its landing.
    pub fn is_in_flight(&self, unit: &UnitKey) -> bool {
        self.shared.flight().units.contains(unit)
    }

    /// A load of one of `units` runs; one look at the flight for all of them.
    pub fn is_any_in_flight(&self, units: &[UnitKey]) -> bool {
        let flight = self.shared.flight();
        units.iter().any(|unit| flight.units.contains(unit))
    }

    /// Until when and why the last decision let `unit` wait (a planned retry: `Reason::RetryAt`);
    /// `None` when it loaded, was skipped or was not decided on.
    pub fn waiting(&self, unit: &UnitKey) -> Option<(WallTime, Reason)> {
        self.waits.get(unit).copied()
    }

    /// Decides and starts what is due, and asks `ctx` for the frame of the next due time.
    pub fn tick(&mut self, presence: Presence, ctx: &egui::Context) -> Tick {
        let now = Now { wall: self.shared.clock.wall(), mono: self.shared.clock.mono() };
        let (ended, mut journal) = {
            let mut flight = self.shared.flight();
            (flight.ended, std::mem::take(&mut flight.lines))
        };
        let seen = Seen {
            changes: self.shared.store.changes(),
            ended,
            visible: presence.visible,
            focused: presence.focused,
            away_step: self.schedule.away_step(presence, now.mono),
        };
        let is_due = self.next_at.is_some_and(|at| at <= now.mono)
            || self.next_wall.is_some_and(|at| at <= now.wall)
            || self.has_gate_moved();
        if is_due || self.seen != Some(seen) {
            self.seen = Some(seen);
            journal.extend(self.decide(presence));
        }
        let next = self.next_at.map(|at| at.saturating_sub(now.mono));
        if let Some(next) = next {
            ctx.request_repaint_after(next);
        }
        Tick { journal, next }
    }

    /// Decides on what it reads in this order: the flight, the store's facts, then the clock. A
    /// load that lands meanwhile on the runtime's threads (into the store, then out of the flight)
    /// is either still in the flight read, so it does not start again, or in the facts already; and
    /// no answer in the facts is dated after the decision's `now`.
    fn decide(&mut self, presence: Presence) -> Vec<JournalLine> {
        let (in_flight, requests) = {
            let flight = self.shared.flight();
            (flight.units.clone(), flight.requests())
        };
        let facts = self.shared.store.facts();
        let now = Now { wall: self.shared.clock.wall(), mono: self.shared.clock.mono() };
        self.track_leases(&facts, now.wall);
        let hosts = self.hosts(&facts, now.wall);
        let decided = policy::decide(&Inputs {
            units: &facts,
            leased_at: &self.leased_at,
            in_flight: &in_flight,
            requests: &requests,
            hosts: &hosts,
            presence,
            now,
            last_paced: self.last_paced,
            schedule: &self.schedule,
            seed: self.seed,
        });
        let by_key: HashMap<&UnitKey, &UnitFacts> =
            facts.iter().map(|facts| (&facts.key, facts)).collect();
        self.logged.retain(|key, _| by_key.contains_key(key));
        self.waits.clear();
        let (mut lines, mut loads, mut next) = (Vec::new(), Vec::new(), None::<WallTime>);
        for Decided { key, decision } in decided {
            let Some(&facts) = by_key.get(&key) else {
                continue;
            };
            match decision {
                Decision::Load { class, mode, cause } => {
                    if cause == Cause::Due {
                        self.last_paced = Some(now.mono);
                    }
                    self.logged.remove(&key);
                    loads.push((facts, class, mode));
                }
                Decision::Wait { until, reason } => {
                    next = Some(next.map_or(until, |next| next.min(until)));
                    self.waits.insert(key.clone(), (until, reason));
                    lines.extend(self.held(facts, reason, now.wall));
                }
                Decision::Skip { reason } => lines.extend(self.held(facts, reason, now.wall)),
            }
        }
        let due = next.map(|until| now.mono + until.since(now.wall));
        // Crossing an away step changes the intervals: decide again then.
        let away = self.schedule.next_away(presence, now.mono);
        self.next_at = due.into_iter().chain(away).min();
        self.next_wall = next;
        for batch in task::batches(loads) {
            self.start(batch);
        }
        lines
    }

    /// Notes when a counted lease reached each unit, and forgets the units none reaches now. A
    /// time after `now` was noted before the wall clock was set back: it is dated now, or every
    /// unit answered since would count as older than its lease once the clock passed it again.
    fn track_leases(&mut self, facts: &[UnitFacts], now: WallTime) {
        let counted: HashSet<&UnitKey> = facts
            .iter()
            .filter(|facts| facts.class.is_some_and(|class| self.schedule.counts(class)))
            .map(|facts| &facts.key)
            .collect();
        self.leased_at.retain(|key, _| counted.contains(key));
        for key in counted {
            let at = self.leased_at.entry(key.clone()).or_insert(now);
            *at = (*at).min(now);
        }
    }

    /// A gate the last decision saw paused ended or had its probe move since.
    fn has_gate_moved(&self) -> bool {
        self.paused.iter().any(|(connection, api, probe)| {
            self.gates.pause(connection, *api).map(|pause| pause.probe) != Some(*probe)
        })
    }

    /// The connections and gates of `facts`, read through [`Gates`], as the policy's values; notes
    /// the paused gates for [`Self::has_gate_moved`].
    fn hosts(&mut self, facts: &[UnitFacts], now: WallTime) -> Hosts {
        self.paused.clear();
        let mut hosts = Hosts::default();
        let mut gates: HashSet<(&ConnectionStamp, Api)> = HashSet::new();
        let mut connections: HashSet<&ConnectionStamp> = HashSet::new();
        for facts in facts {
            connections.insert(&facts.key.connection);
            gates.insert((&facts.key.connection, facts.unit.api));
        }
        for connection in connections {
            hosts.set_connection(connection.clone(), self.gates.connection(connection));
        }
        for (connection, api) in gates {
            let pause = self.gates.pause(connection, api);
            if let Some(pause) = pause {
                self.paused.push((connection.clone(), api, pause.probe));
            }
            let pause = pause.map(|pause| Paused {
                until: now.plus(pause.resumes_in),
                is_armed: pause.probe == ProbeState::Armed,
            });
            let quota = self.gates.quota(connection, api).map(|reading| Quota {
                remaining: reading.remaining,
                limit: reading.limit,
                reset: reading.resets_in.map(|resets_in| now.plus(resets_in)),
            });
            hosts.set_gate(connection.clone(), api, Gate { pause, quota });
        }
        hosts
    }

    /// The journal line of a unit held for `reason`, once per reason; reasons nobody asks about
    /// (fresh, not leased, in flight, a retry or a stagger on its way) give none.
    fn held(&mut self, facts: &UnitFacts, reason: Reason, now: WallTime) -> Option<JournalLine> {
        let is_journalled = matches!(
            reason,
            Reason::Held
                | Reason::WaitingForHost
                | Reason::Slowed
                | Reason::BoundReached
                | Reason::NotRetried(_)
        );
        if !is_journalled {
            self.logged.remove(&facts.key);
            return None;
        }
        if self.logged.insert(facts.key.clone(), reason) == Some(reason) {
            return None;
        }
        Some(JournalLine {
            at: now,
            connection: facts.key.connection.id.clone(),
            unit: facts.key.unit.clone(),
            label: facts.unit.label.clone(),
            class: facts.class.map(policy::class_of),
            logged: Logged::Held(reason),
        })
    }

    fn start(&self, batch: Batch) {
        let number = {
            let mut flight = self.shared.flight();
            flight.units.extend(batch.keys());
            flight.open(batch.request())
        };
        self.spawner.spawn(task::run(batch, number, self.shared.clone()));
    }
}

impl Flight {
    /// A batch of `request`'s connection and kind starts: its number.
    fn open(&mut self, request: (ConnectionStamp, UnitKind)) -> u64 {
        let number = self.next_batch;
        self.next_batch += 1;
        self.batches.insert(number, request);
        number
    }

    /// The requests in flight per connection and kind.
    fn requests(&self) -> HashMap<(ConnectionStamp, UnitKind), usize> {
        let mut requests = HashMap::new();
        for request in self.batches.values() {
            *requests.entry(request.clone()).or_default() += 1;
        }
        requests
    }

    /// Batch `number` of `keys` ended: they leave the flight with the lines their landing wrote.
    fn end(&mut self, number: u64, keys: &[UnitKey], lines: Vec<JournalLine>) {
        for key in keys {
            self.units.remove(key);
        }
        self.batches.remove(&number);
        self.ended += 1;
        self.lines.extend(lines);
    }
}

/// What the ticks share with the load tasks.
#[derive(Clone)]
struct Shared {
    store: ListStore,
    fetcher: Arc<dyn Fetcher>,
    clock: Arc<dyn Clock>,
    /// Ticks on the UI thread and tasks on the runtime's threads both change it; its lock is held
    /// for a set update only, never across an `await`.
    flight: Arc<Mutex<Flight>>,
}

impl Shared {
    fn flight(&self) -> MutexGuard<'_, Flight> {
        self.flight.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod scripted;
#[cfg(test)]
#[path = "engine_tests.rs"]
mod tests;
