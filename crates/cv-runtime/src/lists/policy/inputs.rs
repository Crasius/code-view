//! What the policy reads besides the units: the window, the clock's two times, the connections
//! and their hosts' gates, as plain values the engine fills in each tick.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use review_core::http::Api;
use review_core::listing::UnitKind;
use review_core::{ProviderKind, WallTime};

use super::Schedule;
use crate::lists::entry::{ConnectionStamp, UnitKey};
use crate::lists::store::UnitFacts;

/// What the window looks like to the owner now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Presence {
    /// Not minimized and not fully covered.
    pub visible: bool,
    pub focused: bool,
    /// The monotonic time of the owner's last input; a return to the window (it became visible
    /// or focused again) counts as input.
    pub last_input: Duration,
}

/// The clock's two times at one tick (`review_core::clock`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Now {
    pub wall: WallTime,
    pub mono: Duration,
}

/// What the policy needs to know of a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConnectionFacts {
    pub has_token: bool,
    pub provider: ProviderKind,
    /// Its loads stop until it is released (a token renewal runs); its leases stay.
    pub is_held: bool,
}

/// A pause of a host's API in force, on the wall clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Paused {
    pub until: WallTime,
    /// "Retry now" armed one probe through the pause and no request carries it yet; false also
    /// while the probe is out.
    pub is_armed: bool,
}

/// What the host's last answer said about its quota. The guard acts only on a reading with a
/// limit and a reset; without one it never holds a load.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quota {
    pub remaining: u64,
    pub limit: Option<u64>,
    pub reset: Option<WallTime>,
}

/// The pause and the quota of one connection's API.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Gate {
    pub pause: Option<Paused>,
    pub quota: Option<Quota>,
}

/// The connections and their hosts' gates, as plain values.
#[derive(Debug, Clone, Default)]
pub struct Hosts {
    connections: HashMap<ConnectionStamp, ConnectionFacts>,
    gates: HashMap<(ConnectionStamp, Api), Gate>,
}

impl Hosts {
    pub fn set_connection(&mut self, connection: ConnectionStamp, facts: ConnectionFacts) {
        self.connections.insert(connection, facts);
    }

    pub fn set_gate(&mut self, connection: ConnectionStamp, api: Api, gate: Gate) {
        self.gates.insert((connection, api), gate);
    }

    /// An unknown connection counts as one with a token on a host with the common bounds, not held.
    pub(super) fn connection(&self, connection: &ConnectionStamp) -> ConnectionFacts {
        self.connections.get(connection).copied().unwrap_or(ConnectionFacts {
            has_token: true,
            provider: ProviderKind::GitHub,
            is_held: false,
        })
    }

    pub(super) fn gate(&self, connection: &ConnectionStamp, api: Api) -> Gate {
        self.gates.get(&(connection.clone(), api)).copied().unwrap_or_default()
    }
}

/// Everything [`super::decide`] reads.
#[derive(Debug, Clone, Copy)]
pub struct Inputs<'a> {
    pub units: &'a [UnitFacts],
    /// When a counted lease reached each unit (the engine keeps it).
    pub leased_at: &'a HashMap<UnitKey, WallTime>,
    pub in_flight: &'a HashSet<UnitKey>,
    /// The requests in flight per connection and unit kind: one per started batch, whatever
    /// number of units it carries (the engine keeps them).
    pub requests: &'a HashMap<(ConnectionStamp, UnitKind), usize>,
    pub hosts: &'a Hosts,
    pub presence: Presence,
    pub now: Now,
    /// When the last load due by age started, for [`Schedule::stagger`].
    pub last_paced: Option<Duration>,
    pub schedule: &'a Schedule,
    /// Seeds the jitter; the same seed gives the same times.
    pub seed: u64,
}
