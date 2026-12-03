//! What one gate keeps behind its lock: the slots held by class, the queue that waits for them, the
//! pause with its probe, and the last quota reading of each connection; with the rooms' numbers
//! and the order in which freed slots go to the queue (the gate's module doc says why).

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Notify;
use tokio::time::Instant;

use super::super::quota::Kept;
use super::super::{Class, Priority};

/// Requests per host and [`super::Api`] that may wait for an answer at the same time; the rest
/// queue (ours).
pub(super) const MAX_IN_FLIGHT: usize = 6;
/// Slots `Background` may hold at most (ours).
pub(super) const BACKGROUND_ROOM: usize = 2;
/// Slots `Soon` and `Background` may hold together at most (ours).
pub(super) const SOON_ROOM: usize = 4;
/// A request that waited this long goes first inside its own room (ours; a gate's default,
/// [`Aging`]).
pub(super) const AGING: Duration = Duration::from_secs(10);

/// The most slots the classes up to and including `class` may hold together.
fn room(class: Class) -> usize {
    match class {
        Class::Background => BACKGROUND_ROOM,
        Class::Soon => SOON_ROOM,
        Class::Visible | Class::User => MAX_IN_FLIGHT,
    }
}

#[derive(Default)]
pub(super) struct State {
    /// Slots held, by [`Class::rank`].
    pub(super) held: [usize; Class::COUNT],
    /// Requests waiting for a slot, in arrival order.
    pub(super) queue: Vec<Waiter>,
    /// Requests given a slot that have not taken it up yet, with the class it counts under.
    pub(super) granted: HashMap<u64, Class>,
    pub(super) next_id: u64,
    pub(super) hold: Option<Hold>,
    /// The number the next probe handed out gets.
    next_probe: u64,
    /// Requests waiting out the pause right now; a probe goes to one of them first.
    pub(super) waiting_open: usize,
    /// The last quota reading per connection (`None`: requests outside any connection). A host
    /// meters each token apart, so one connection's reading says nothing of another's.
    pub(super) quota: HashMap<Option<String>, Kept>,
    pub(super) aging: Aging,
}

/// How long a request waits before it goes first inside its own room: [`AGING`], unless a test
/// set another (`Gate::set_aging`).
#[derive(Clone, Copy)]
pub(super) struct Aging(pub(super) Duration);

impl Default for Aging {
    fn default() -> Self {
        Self(AGING)
    }
}

pub(super) struct Waiter {
    pub(super) id: u64,
    pub(super) priority: Priority,
    pub(super) since: Instant,
    pub(super) wake: Arc<Notify>,
}

/// A pause in force.
pub(super) struct Hold {
    pub(super) until: Instant,
    /// The latest end the headers of an answer with a success status named for this pause (a
    /// spent quota's reset, a `Retry-After`); never after `until`. A body that reports the limit
    /// of such an answer keeps the pause as it is while this lies ahead (`Gate::report_limit`).
    pub(super) named: Option<Instant>,
    /// Connections whose requests ran into the limit.
    pub(super) connections: BTreeSet<String>,
    pub(super) probe: Probe,
}

impl Hold {
    /// A pause until `until`, with no probe.
    pub(super) fn new(until: Instant) -> Self {
        Self { until, named: None, connections: BTreeSet::new(), probe: Probe::None }
    }
}

/// The probe of a pause (the gate's module doc, the table).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Probe {
    None,
    /// The next request passes the pause.
    Armed,
    /// Request number `n` passed as the probe and its verdict is not in.
    Sent(u64),
}

impl State {
    /// The pause in force at `now`; ends an expired one.
    pub(super) fn hold(&mut self, now: Instant) -> Option<&mut Hold> {
        if self.hold.as_ref().is_some_and(|hold| hold.until <= now) {
            self.hold = None;
        }
        self.hold.as_mut()
    }

    /// Hands the armed probe of the pause in force at `now` to the asking request: its number.
    pub(super) fn take_probe(&mut self, now: Instant) -> Option<u64> {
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
    pub(super) fn probe_out(&mut self, n: u64, now: Instant) -> Option<&mut Hold> {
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
    pub(super) fn dispatch(&mut self, now: Instant) {
        let Aging(aging) = self.aging;
        loop {
            let next = self
                .queue
                .iter()
                .enumerate()
                .map(|(index, waiter)| (index, waiter.priority.class(), waiter))
                .filter(|(_, class, _)| self.fits(*class))
                .min_by_key(|(_, class, waiter)| {
                    let is_aged = now.saturating_duration_since(waiter.since) >= aging;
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

    pub(super) fn release(&mut self, class: Class, now: Instant) {
        *self.held_mut(class) -= 1;
        self.dispatch(now);
    }
}
