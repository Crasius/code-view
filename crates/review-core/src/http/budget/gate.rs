//! One gate per host and [`Api`]: the slots of requests waiting for an answer, the queue in front
//! of them ordered by [`Class`], and the pause after the host signalled a limit, with the one probe
//! "Retry now" arms through it.
//!
//! Slots (all numbers ours): [`MAX_IN_FLIGHT`] requests wait for an answer at a time. They form
//! nested rooms: `Background` holds at most [`BACKGROUND_ROOM`] of them, `Soon` and `Background`
//! together at most [`SOON_ROOM`], so two slots are always left to `Visible` and `User` and four
//! never go to read-ahead. When a slot frees, the queue's first request that fits a room goes:
//! the higher class first, the older among equals. A request that waited [`AGING`] goes before
//! younger requests of higher classes, but still only into a slot of its own room, so an aged
//! read-ahead never takes a slot kept for the classes above it.
//!
//! Pause and probe: a limited answer pauses the gate until the host's time. "Retry now" does not
//! end it; it arms one probe: the next request through the gate passes although it is paused (one
//! that waits out the pause first, else the next that would fail at once). Only the probe's
//! success ends the pause; a limit answer to the probe itself keeps or renews the host's time,
//! since GitHub warns that "Continuing to make requests while you are rate limited may result in
//! the banning of your integration" \[docs\]. Another request's limit answer leaves the probe be.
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

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use tokio::sync::Notify;
use tokio::time::Instant;

use super::quota::{Kept, QuotaReading};
use super::signal::MAX_RETRY_AFTER;
use super::{Api, Class, Priority, ProbeState, Slots};

/// Requests per host and [`Api`] that may wait for an answer at the same time; the rest queue (ours).
pub(crate) const MAX_IN_FLIGHT: usize = 6;
/// Slots `Background` may hold at most (ours).
const BACKGROUND_ROOM: usize = 2;
/// Slots `Soon` and `Background` may hold together at most (ours).
const SOON_ROOM: usize = 4;
/// A request that waited this long goes first inside its own room (ours).
const AGING: Duration = Duration::from_secs(10);

/// The most slots the classes up to and including `class` may hold together.
fn room(class: Class) -> usize {
    match class {
        Class::Background => BACKGROUND_ROOM,
        Class::Soon => SOON_ROOM,
        Class::Visible | Class::User => MAX_IN_FLIGHT,
    }
}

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
}

#[derive(Default)]
struct State {
    /// Slots held, by [`Class::rank`].
    held: [usize; Class::COUNT],
    /// Requests waiting for a slot, in arrival order.
    queue: Vec<Waiter>,
    /// Requests given a slot that have not taken it up yet, with the class it counts under.
    granted: HashMap<u64, Class>,
    next_id: u64,
    hold: Option<Hold>,
    /// The number the next probe handed out gets.
    next_probe: u64,
    /// Requests waiting out the pause right now; a probe goes to one of them first.
    waiting_open: usize,
    quota: Option<Kept>,
}

struct Waiter {
    id: u64,
    priority: Priority,
    since: Instant,
    wake: Arc<Notify>,
}

/// A pause in force.
struct Hold {
    until: Instant,
    /// Connections whose requests ran into the limit.
    connections: BTreeSet<String>,
    probe: Probe,
}

/// The probe of a pause (module doc, the table).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Probe {
    None,
    /// The next request passes the pause.
    Armed,
    /// Request number `n` passed as the probe and its verdict is not in.
    Sent(u64),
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

impl State {
    /// The pause in force at `now`; ends an expired one.
    fn hold(&mut self, now: Instant) -> Option<&mut Hold> {
        if self.hold.as_ref().is_some_and(|hold| hold.until <= now) {
            self.hold = None;
        }
        self.hold.as_mut()
    }

    /// Hands the armed probe of the pause in force at `now` to the asking request: its number.
    fn take_probe(&mut self, now: Instant) -> Option<u64> {
        let number = self.next_probe;
        let hold = self.hold(now)?;
        if hold.probe != Probe::Armed {
            return None;
        }
        hold.probe = Probe::Sent(number);
        self.next_probe += 1;
        Some(number)
    }

    /// The pause in force at `now` whose probe out is number `n`.
    fn probe_out(&mut self, n: u64, now: Instant) -> Option<&mut Hold> {
        self.hold(now).filter(|hold| hold.probe == Probe::Sent(n))
    }

    /// Whether one more slot for `class` keeps every room at or below its size.
    fn fits(&self, class: Class) -> bool {
        Class::ALL.iter().filter(|room_class| **room_class >= class).all(|room_class| {
            let held: usize = self.held.iter().take(room_class.rank() + 1).sum();
            held < room(*room_class)
        })
    }

    fn held_mut(&mut self, class: Class) -> &mut usize {
        self.held.get_mut(class.rank()).expect("one count per class")
    }

    /// Gives free slots to the queue: aged requests first (oldest first), then by class, then by
    /// arrival; each only where it fits its room.
    fn dispatch(&mut self, now: Instant) {
        loop {
            let next = self
                .queue
                .iter()
                .enumerate()
                .map(|(index, waiter)| (index, waiter.priority.class(), waiter))
                .filter(|(_, class, _)| self.fits(*class))
                .min_by_key(|(_, class, waiter)| {
                    let is_aged = now.saturating_duration_since(waiter.since) >= AGING;
                    let class_order = if is_aged { 0 } else { Class::COUNT - class.rank() };
                    (!is_aged, class_order, waiter.id)
                })
                .map(|(index, class, _)| (index, class));
            let Some((index, class)) = next else {
                return;
            };
            let waiter = self.queue.remove(index);
            *self.held_mut(class) += 1;
            self.granted.insert(waiter.id, class);
            waiter.wake.notify_one();
        }
    }

    fn release(&mut self, class: Class, now: Instant) {
        *self.held_mut(class) -= 1;
        self.dispatch(now);
    }
}

impl Gate {
    pub(super) fn new(origin: &str, api: Api) -> Self {
        Self { origin: origin.to_owned(), api, state: Mutex::default(), opened: Notify::new() }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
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
        let now = Instant::now();
        let until = now + wait.min(MAX_RETRY_AFTER);
        let mut state = self.lock();
        let hold = state.hold(now);
        let hold = match hold {
            Some(hold) => {
                hold.until = hold.until.max(until);
                hold
            }
            None => {
                state.hold.insert(Hold { until, connections: BTreeSet::new(), probe: Probe::None })
            }
        };
        if let Some(connection) = connection {
            hold.connections.insert(connection.to_owned());
        }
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

    pub(super) fn keep_quota(&self, reading: QuotaReading) {
        self.lock().quota = Some(Kept::new(reading, Instant::now()));
    }

    pub(super) fn quota(&self) -> Option<QuotaReading> {
        self.lock().quota.and_then(|kept| kept.at(Instant::now()))
    }

    /// The slots held, by class from `Background` up, and the requests waiting for one.
    pub(super) fn slots(&self) -> Slots {
        let state = self.lock();
        Slots { held: state.held, queued: state.queue.len() }
    }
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
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use reqwest::Client;
    use tokio::task::JoinHandle;
    use wiremock::matchers::method;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::{Gate, Pass, Slot};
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
    fn queue(
        gate: &Arc<Gate>,
        class: Class,
        order: &Arc<AtomicUsize>,
    ) -> JoinHandle<(usize, Slot)> {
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
        let limited = r#"{"data":null,"errors":[{"type":"RATE_LIMITED","message":"API rate limit exceeded"}]}"#;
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
        until("the headers arrive", || budget::slots(&host.origin, Api::GraphQl).held == [0; 4])
            .await;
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
                    let request =
                        client.get(format!("{origin}/{number}")).build().expect("request");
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
}
