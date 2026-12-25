//! One gate per host and [`Api`]: the slots of requests waiting for an answer, the queue in front
//! of them ordered by [`Class`], and the pause after the host signalled a limit, with the one probe
//! "Retry now" arms through it.
//!
//! Slots (all numbers ours): [`MAX_IN_FLIGHT`](state::MAX_IN_FLIGHT) requests wait for an answer
//! at a time. They form nested rooms: `Background` holds at most
//! [`BACKGROUND_ROOM`](state::BACKGROUND_ROOM) of them, `Soon` and `Background` together at most
//! [`SOON_ROOM`](state::SOON_ROOM), so two slots are always left to `Visible` and `User` and four
//! never go to read-ahead. When a slot frees, the queue's first request that fits a room goes:
//! the higher class first, the older among equals. A request that waited [`AGING`](state::AGING)
//! goes before younger requests of higher classes, but still only into a slot of its own room, so
//! an aged read-ahead never takes a slot kept for the classes above it. What the gate keeps behind
//! its lock, and the order itself, live in the child `state`. The aging is a field of each gate;
//! `budget::set_aging` is a test seam that changes it for one host and API (a test whose order
//! must hold whatever real time passes switches it off), and no shipped code calls it.
//!
//! Pause and probe: a limited answer pauses the gate until the host's time. "Retry now" does not
//! end it; it arms one probe: the next request through the gate passes although it is paused (one
//! that waits out the pause first, else the next that would fail at once). Only the probe's
//! success ends the pause; a limit answer to the probe itself keeps or renews the host's time,
//! since GitHub warns that "Continuing to make requests while you are rate limited may result in
//! the banning of your integration" (documented). Another request's limit answer leaves the probe be.
//! A limit reported in the body of a success answer ([`Gate::report_limit`]) keeps a reset the
//! headers of a success answer named for the pause while it lies ahead, and waits our default
//! otherwise.
//!
//! The pause is decided twice: before the queue ([`Gate::wait_open`], [`Gate::pass_without_waiting`])
//! and again once the request holds its slot ([`Gate::still_open`]), since a pause may begin while
//! it queues. A request granted a slot into a pause hands the slot back and waits out the pause
//! (or fails, if it may not wait); only the probe it carries still goes. The sender records a
//! limit before it lets go of the limited request's slot, so no queued request slips out between
//! the answer and the pause.
//!
//! The probe's life, per pause (a new pause starts with none; `n` numbers every probe handed out):
//!
//! | State | Moved by | To |
//! |---|---|---|
//! | none | "Retry now" ([`Gate::probe`]) | armed |
//! | armed | the next request through the gate takes it | out `n` |
//! | out `n` | probe `n`'s success | (pause ends) |
//! | out `n` | probe `n`'s limit, other answer or failure | none |
//! | out `n` | probe `n` went away undecided (cancelled, an answer dropped unread) | armed |
//!
//! A verdict carries its number and moves only the probe out with that number: one that arrives
//! after its pause ended, or after a later pause armed a probe of its own, changes nothing. A
//! verdict that never comes leaves the probe out until its pause expires.
//!
//! Time is read through `tokio::time` only (no clock of our own), so the tests run on tokio's
//! paused clock.

mod state;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use tokio::sync::Notify;
use tokio::time::Instant;

use self::state::{Hold, Probe, State, Waiter};
use super::quota::{Kept, QuotaReading};
use super::signal::{DEFAULT_LIMITED_WAIT, MAX_RETRY_AFTER};
use super::{Api, Class, Priority, ProbeState};

/// One gate per origin and [`Api`].
type Gates = HashMap<(String, Api), Arc<Gate>>;

fn registry() -> MutexGuard<'static, Gates> {
    static GATES: OnceLock<Mutex<Gates>> = OnceLock::new();
    GATES.get_or_init(Mutex::default).lock().unwrap_or_else(PoisonError::into_inner)
}

/// The gate of `origin` and `api`, made on first use.
pub(super) fn of(origin: &str, api: Api) -> Arc<Gate> {
    registry()
        .entry((origin.to_owned(), api))
        .or_insert_with(|| Arc::new(Gate::new(origin, api)))
        .clone()
}

/// Every gate made so far; the registry's lock is released before the caller locks a gate.
pub(super) fn all() -> Vec<Arc<Gate>> {
    registry().values().cloned().collect()
}

/// The gate of `origin` and `api`, if a request went there.
pub(super) fn existing(origin: &str, api: Api) -> Option<Arc<Gate>> {
    registry().get(&(origin.to_owned(), api)).cloned()
}

pub(super) struct Gate {
    pub(super) origin: String,
    pub(super) api: Api,
    state: Mutex<State>,
    /// Wakes the requests waiting out the pause: it ended, or a probe was armed.
    opened: Notify,
    /// Test builds: given after every change of the state ([`super::slots_when`]).
    #[cfg(any(test, feature = "test-support"))]
    pub(super) changed: tokio::sync::watch::Sender<()>,
}

/// How a request passes the pause.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Pass {
    /// No pause.
    Open,
    /// As probe number `n` of a paused gate: its verdict decides the pause.
    Probe(u64),
}

/// A paused gate's state, read for the page.
pub(super) struct PauseReading {
    pub(super) resumes_in: Duration,
    pub(super) probe: ProbeState,
    pub(super) connections: Vec<String>,
}

impl Gate {
    pub(super) fn new(origin: &str, api: Api) -> Self {
        Self {
            origin: origin.to_owned(),
            api,
            state: Mutex::default(),
            opened: Notify::new(),
            #[cfg(any(test, feature = "test-support"))]
            changed: tokio::sync::watch::Sender::new(()),
        }
    }

    #[cfg(not(any(test, feature = "test-support")))]
    fn lock(&self) -> MutexGuard<'_, State> {
        self.read()
    }

    /// Test builds: a lock whose release says the state changed.
    #[cfg(any(test, feature = "test-support"))]
    fn lock(&self) -> announced::Guard<'_> {
        announced::Guard::new(self.read(), &self.changed)
    }

    /// The state for a look that changes nothing.
    fn read(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits for a slot in the class `priority` holds when the slot frees (a join may raise it
    /// meanwhile, [`Priority::raise`]).
    pub(super) async fn slot(self: &Arc<Self>, priority: &Priority) -> Slot {
        let wake = Arc::new(Notify::new());
        let id = {
            let mut state = self.lock();
            let id = state.next_id;
            state.next_id += 1;
            let since = Instant::now();
            state.queue.push(Waiter { id, priority: priority.clone(), since, wake: wake.clone() });
            state.dispatch(since);
            id
        };
        let mut queued = Queued { gate: self, id, is_done: false };
        loop {
            let granted = self.lock().granted.remove(&id);
            if let Some(class) = granted {
                queued.is_done = true;
                return Slot { gate: self.clone(), class };
            }
            wake.notified().await;
        }
    }

    /// Hands free slots out again after a request's class rose.
    pub(super) fn dispatch(&self) {
        self.lock().dispatch(Instant::now());
    }

    /// Waits until the gate is open or this request may pass as its probe.
    pub(super) async fn wait_open(&self) -> Pass {
        loop {
            let opened = self.opened.notified();
            tokio::pin!(opened);
            opened.as_mut().enable();
            let remaining = {
                let mut state = self.lock();
                let now = Instant::now();
                if let Some(n) = state.take_probe(now) {
                    return Pass::Probe(n);
                }
                let Some(hold) = state.hold(now) else {
                    return Pass::Open;
                };
                let remaining = hold.until - now;
                state.waiting_open += 1;
                remaining
            };
            let _waiting = WaitingOpen(self);
            tokio::select! {
                () = tokio::time::sleep(remaining) => {}
                () = &mut opened => {}
            }
        }
    }

    /// For a request that must not wait: how it passes, or the time the pause has left. It takes
    /// an armed probe only while no request waits out the pause.
    pub(super) fn pass_without_waiting(&self) -> Result<Pass, Duration> {
        let mut state = self.lock();
        let now = Instant::now();
        if state.waiting_open == 0
            && let Some(n) = state.take_probe(now)
        {
            return Ok(Pass::Probe(n));
        }
        match state.hold(now) {
            Some(hold) => Err(hold.until - now),
            None => Ok(Pass::Open),
        }
    }

    /// For a request that holds its slot now: whether it may still go, or the time a pause that
    /// began while it queued has left. Only the probe it carries passes that pause.
    pub(super) fn still_open(&self, pass: Pass) -> Result<(), Duration> {
        let mut state = self.lock();
        let now = Instant::now();
        let Some(hold) = state.hold(now) else {
            return Ok(());
        };
        match pass {
            Pass::Probe(n) if hold.probe == Probe::Sent(n) => Ok(()),
            Pass::Open | Pass::Probe(_) => Err(hold.until - now),
        }
    }

    /// Pauses for `wait` (at most [`MAX_RETRY_AFTER`], our guard); a pause in force ends no
    /// sooner. A probe in flight stays out: only its own answer decides it ([`Self::spend_probe`]).
    pub(super) fn pause(&self, wait: Duration, connection: Option<&str>) {
        self.pause_for(wait, connection, false);
    }

    /// [`Self::pause`] for a wait the headers of an answer with a success status named; the pause
    /// keeps that time for [`Self::report_limit`].
    pub(super) fn pause_named(&self, wait: Duration, connection: Option<&str>) {
        self.pause_for(wait, connection, true);
    }

    fn pause_for(&self, wait: Duration, connection: Option<&str>, is_named: bool) {
        let now = Instant::now();
        let until = now + wait.min(MAX_RETRY_AFTER);
        let mut state = self.lock();
        let hold = extend_hold(&mut state, now, until, connection);
        if is_named {
            hold.named = Some(hold.named.map_or(until, |named| named.max(until)));
        }
    }

    /// The body of an answer with a success status said the quota is spent ([`super::report_limit`]):
    /// pauses until the time the pause in force keeps from such an answer's headers
    /// ([`Self::pause_named`]) while that lies ahead, else for [`DEFAULT_LIMITED_WAIT`]; a pause in
    /// force ends no sooner. Returns the time the pause has left. The sender read the answer's
    /// headers before its body, so a reset they named is in the pause by now: it stands as the
    /// host named it. A named time that lies ahead from an earlier answer of the same pause stands
    /// as well, since that reset explains the limit too; a pause that names no time ahead (our
    /// default, a limited status, or a named time already passed) gets at least the default. It
    /// reads and extends the pause under one lock, so no other answer's pause, resume or probe
    /// lands between the decision and the pause it returns.
    pub(super) fn report_limit(&self, connection: Option<&str>) -> Duration {
        let now = Instant::now();
        let mut state = self.lock();
        let named = state.hold(now).and_then(|hold| hold.named).filter(|named| *named > now);
        let wait = named.map_or(DEFAULT_LIMITED_WAIT, |named| named - now);
        let until = now + wait.min(MAX_RETRY_AFTER);
        extend_hold(&mut state, now, until, connection).until - now
    }

    /// Ends the pause; requests waiting it out go on.
    pub(super) fn resume(&self) {
        self.lock().hold = None;
        self.opened.notify_waiters();
    }

    /// Probe `n` was answered with success: ends the pause it was sent through. A pause that
    /// expired meanwhile, or a later one, stays as it is.
    pub(super) fn probe_succeeded(&self, n: u64) {
        let mut state = self.lock();
        if state.probe_out(n, Instant::now()).is_some() {
            state.hold = None;
            drop(state);
            self.opened.notify_waiters();
        }
    }

    /// Probe `n` was answered with a limit: the pause (kept or renewed by that answer) stays, with
    /// no probe.
    pub(super) fn spend_probe(&self, n: u64) {
        if let Some(hold) = self.lock().probe_out(n, Instant::now()) {
            hold.probe = Probe::None;
        }
    }

    /// Arms one probe through the pause in force, if any.
    pub(super) fn probe(&self) {
        let mut state = self.lock();
        if let Some(hold) = state.hold(Instant::now())
            && hold.probe == Probe::None
        {
            hold.probe = Probe::Armed;
            drop(state);
            self.opened.notify_waiters();
        }
    }

    /// Probe `n` was answered with something other than a limit, or not answered: the pause stays,
    /// with no probe. `is_cancelled`: it went away undecided, so the next request probes instead.
    pub(super) fn end_probe(&self, n: u64, is_cancelled: bool) {
        let mut state = self.lock();
        if let Some(hold) = state.probe_out(n, Instant::now()) {
            hold.probe = if is_cancelled { Probe::Armed } else { Probe::None };
            drop(state);
            if is_cancelled {
                self.opened.notify_waiters();
            }
        }
    }

    pub(super) fn pause_reading(&self) -> Option<PauseReading> {
        let now = Instant::now();
        let mut state = self.lock();
        let hold = state.hold(now)?;
        let probe = match hold.probe {
            Probe::None => ProbeState::None,
            Probe::Armed => ProbeState::Armed,
            Probe::Sent(_) => ProbeState::Out,
        };
        Some(PauseReading {
            resumes_in: hold.until - now,
            probe,
            connections: hold.connections.iter().cloned().collect(),
        })
    }

    /// Keeps `reading` as the quota of `connection` (`None`: requests outside any connection),
    /// replacing that connection's last one. A reading whose window reset since leaves; one without
    /// a reset time stays until its connection's next answer replaces it.
    pub(super) fn keep_quota(&self, connection: Option<&str>, reading: QuotaReading) {
        let now = Instant::now();
        let mut state = self.lock();
        state.quota.retain(|_, kept| kept.at(now).is_some());
        state.quota.insert(connection.map(str::to_owned), Kept::new(reading, now));
    }

    /// The quota the last answer to `connection`'s requests reported, counted down to now.
    pub(super) fn quota(&self, connection: Option<&str>) -> Option<QuotaReading> {
        let state = self.lock();
        state.quota.get(&connection.map(str::to_owned)).and_then(|kept| kept.at(Instant::now()))
    }

    /// The slots held, by class from `Background` up, and the requests waiting for one.
    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn slots(&self) -> super::Slots {
        let state = self.read();
        let mut queued_by_class = [0; Class::COUNT];
        for waiter in &state.queue {
            if let Some(queued) = queued_by_class.get_mut(waiter.priority.class().rank()) {
                *queued += 1;
            }
        }
        super::Slots {
            held: state.held,
            queued: state.queue.len(),
            queued_by_class,
            waiting_open: state.waiting_open,
        }
    }

    /// Sets how long a request waits before it goes first inside its own room (the module doc's
    /// aging); `Duration::MAX` switches the aging off.
    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn set_aging(&self, aging: Duration) {
        self.lock().aging = state::Aging(aging);
    }
}

/// The lock of a test build's gate, which tells the waiting tests of each change.
#[cfg(any(test, feature = "test-support"))]
mod announced {
    use std::ops::{Deref, DerefMut};
    use std::sync::MutexGuard;

    use tokio::sync::watch::Sender;

    use super::State;

    pub(super) struct Guard<'a> {
        state: MutexGuard<'a, State>,
        changed: &'a Sender<()>,
    }

    impl<'a> Guard<'a> {
        pub(super) fn new(state: MutexGuard<'a, State>, changed: &'a Sender<()>) -> Self {
            Self { state, changed }
        }
    }

    impl Deref for Guard<'_> {
        type Target = State;

        fn deref(&self) -> &State {
            &self.state
        }
    }

    impl DerefMut for Guard<'_> {
        fn deref_mut(&mut self) -> &mut State {
            &mut self.state
        }
    }

    impl Drop for Guard<'_> {
        /// Before the lock is released: whoever looks on this signal waits for the lock.
        fn drop(&mut self) {
            self.changed.send_replace(());
        }
    }
}

/// The pause in force at `now`, extended to end no sooner than `until` (or a new one until then),
/// with `connection` among those that ran into the limit.
fn extend_hold<'a>(
    state: &'a mut State,
    now: Instant,
    until: Instant,
    connection: Option<&str>,
) -> &'a mut Hold {
    // Ends a pause that expired by `now`: a new one starts without its probe and connections.
    state.hold(now);
    let hold = state.hold.get_or_insert_with(|| Hold::new(until));
    hold.until = hold.until.max(until);
    if let Some(connection) = connection {
        hold.connections.insert(connection.to_owned());
    }
    hold
}

/// A request in the queue; going away there gives up its place, or the slot it was given.
struct Queued<'a> {
    gate: &'a Gate,
    id: u64,
    is_done: bool,
}

impl Drop for Queued<'_> {
    fn drop(&mut self) {
        if self.is_done {
            return;
        }
        let mut state = self.gate.lock();
        state.queue.retain(|waiter| waiter.id != self.id);
        if let Some(class) = state.granted.remove(&self.id) {
            state.release(class, Instant::now());
        }
    }
}

/// A request counted as waiting out the pause while it does.
struct WaitingOpen<'a>(&'a Gate);

impl Drop for WaitingOpen<'_> {
    fn drop(&mut self) {
        self.0.lock().waiting_open -= 1;
    }
}

/// A slot held until the request's answer arrived.
pub(super) struct Slot {
    gate: Arc<Gate>,
    class: Class,
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.gate.lock().release(self.class, Instant::now());
    }
}

#[cfg(test)]
#[path = "gate_tests.rs"]
mod tests;
