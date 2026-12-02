//! How current a card is, in the states of the freshness chip ([`cv_widgets::freshness`]), from
//! what the card already records: its failure, the pause on an API its units use, its first
//! load, a load the user asked for, a saved copy, its wall-clock answer time. A set of cards (the
//! Favorites card, the page) shows the state that must be seen first, the oldest answer among
//! equals ([`roll_up`]).
//!
//! The chip borrows its texts; [`CardFreshness`] owns them, so the page builds it once a frame.

use std::cmp::Reverse;
use std::time::Duration;

use cv_services::Services;
use cv_widgets::freshness::{self, Freshness, Next};
use cv_widgets::time_text;
use review_core::WallTime;
use review_core::http::{self, Api, ProbeState};

use super::super::pauses::Pauses;
use super::ConnectionResult;

/// What the chips read besides the cards: now on the wall clock, and the rate-limit pauses in
/// force with the time each has left.
pub(crate) struct Moment {
    now: WallTime,
    holds: Vec<Hold>,
}

/// One pause: whose requests of which API wait, at which origin, for how long yet.
struct Hold {
    connection_id: String,
    api: Api,
    origin: String,
    resumes_in: Duration,
}

impl Moment {
    /// The services' wall clock and pauses, read once a frame (never inside an egui closure: the
    /// clock reads egui's context under tests). A pause whose "Retry now" probe is out holds
    /// nothing here: the cards and rows show the load that tries instead of the countdown.
    pub(crate) fn of(services: &Services) -> Self {
        let is_probing = |origin: &str, api: Api| {
            http::pause_of(origin, api).is_some_and(|pause| pause.probe == ProbeState::Out)
        };
        let limited = services.rate_limited().into_iter();
        let holds =
            limited.filter(|limited| !is_probing(&limited.origin, limited.api)).map(|limited| {
                Hold {
                    connection_id: limited.connection.id,
                    api: limited.api,
                    origin: limited.origin,
                    resumes_in: limited.resumes_in,
                }
            });
        Self { now: services.wall_now(), holds: holds.collect() }
    }

    /// Now on the wall clock.
    pub(crate) fn now(&self) -> WallTime {
        self.now
    }

    /// The same pauses for the rows and the refresh bar: one read a frame (`pauses.rs`).
    pub(crate) fn pauses(&self) -> Pauses {
        Pauses::of_holds(self.holds.iter().map(|hold| (hold.connection_id.clone(), hold.api)))
    }

    /// `now` without a pause, for tests of what reads it.
    #[cfg(test)]
    pub(crate) fn at(now: WallTime) -> Self {
        Self { now, holds: Vec::new() }
    }

    /// The connection's requests of `api` wait `resumes_in` more at `origin`.
    #[cfg(test)]
    pub(crate) fn holding(mut self, connection_id: &str, api: Api, resumes_in: Duration) -> Self {
        let origin = format!("https://{connection_id}.example.com");
        self.holds.push(Hold { connection_id: connection_id.into(), api, origin, resumes_in });
        self
    }

    fn hold(&self, connection_id: &str, api: Api) -> Option<&Hold> {
        self.holds.iter().find(|hold| hold.connection_id == connection_id && hold.api == api)
    }
}

/// A card's freshness with the texts the chip borrows (see the module doc).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CardFreshness {
    Failed {
        has_rows: bool,
        message: String,
        age: Option<Duration>,
    },
    /// The pause on the listing's API; "Retry now" sends a probe to `origin`.
    Waiting {
        host: &'static str,
        until: Duration,
        at: String,
        age: Option<Duration>,
        origin: String,
    },
    Loading,
    Checking {
        host: &'static str,
    },
    Saved {
        age: Duration,
        exact: String,
        is_checking: bool,
    },
    Checked {
        age: Duration,
        exact: String,
    },
}

impl CardFreshness {
    /// The chip's state.
    pub(crate) fn chip(&self) -> Freshness<'_> {
        match self {
            Self::Failed { has_rows, message, age } => {
                Freshness::Failed { has_rows: *has_rows, message, age: *age, next_try: None }
            }
            Self::Waiting { host, until, at, age, .. } => {
                Freshness::Waiting { host, until: *until, at, age: *age }
            }
            Self::Loading => Freshness::Loading { done: 0, of: 1, pending: &[] },
            Self::Checking { host } => Freshness::Checking { host },
            Self::Saved { age, exact, is_checking } => {
                let next = if *is_checking { Next::CheckingNow } else { Next::WhenShown };
                Freshness::Saved { age: *age, exact, next }
            }
            Self::Checked { age, exact } => Freshness::Checked { age: *age, exact },
        }
    }

    /// The origin "Retry now" probes: the waiting card's.
    pub(crate) fn origin(&self) -> Option<&str> {
        match self {
            Self::Waiting { origin, .. } => Some(origin),
            _ => None,
        }
    }

    /// How old the rows are, where known.
    fn age(&self) -> Option<Duration> {
        match self {
            Self::Failed { age, .. } | Self::Waiting { age, .. } => *age,
            Self::Saved { age, .. } | Self::Checked { age, .. } => Some(*age),
            Self::Loading | Self::Checking { .. } => None,
        }
    }
}

/// `card`'s freshness at `moment`, failure first; `None` for rows of no known answer time and for
/// a card without rows whose load does not run, so a set of cards leaves it out. A card of several
/// units says "Loading" while a unit of it is on its first load, also when the others' rows show.
pub(crate) fn of(card: &ConnectionResult, moment: &Moment) -> Option<CardFreshness> {
    let age = card.answered_wall().map(|at| moment.now.since(at));
    if let Some(message) = card.refresh_error() {
        return Some(CardFreshness::Failed { has_rows: true, message: message.into(), age });
    }
    if let Some(message) = card.error() {
        return Some(CardFreshness::Failed { has_rows: false, message: message.into(), age });
    }
    let host = card.kind.label();
    if let Some(hold) = card.apis().find_map(|api| moment.hold(&card.connection_id, api)) {
        let at = moment.now.plus(hold.resumes_in).to_date_time().map(time_text::exact);
        return Some(CardFreshness::Waiting {
            host,
            until: hold.resumes_in,
            at: at.unwrap_or_default(),
            age,
            origin: hold.origin.clone(),
        });
    }
    if card.rows().is_none() {
        // Only a load that runs is loading: a collapsed card, one off screen or one without a
        // provider has no rows and asks for none, and has nothing to say yet.
        return card.is_loading().then_some(CardFreshness::Loading);
    }
    if card.is_loading() && card.is_unanswered() {
        return Some(CardFreshness::Loading);
    }
    if card.is_checking() {
        return Some(CardFreshness::Checking { host });
    }
    let answered = card.answered_wall()?;
    let exact = answered.to_date_time().map(time_text::exact).unwrap_or_default();
    let age = moment.now.since(answered);
    Some(if card.is_saved() {
        CardFreshness::Saved { age, exact, is_checking: card.is_loading() }
    } else {
        CardFreshness::Checked { age, exact }
    })
}

/// What a set of cards shows: the state that must be seen first, the oldest answer among equals.
pub(crate) fn roll_up<'a>(
    cards: impl IntoIterator<Item = &'a ConnectionResult>,
    moment: &Moment,
) -> Option<CardFreshness> {
    let mut states: Vec<CardFreshness> =
        cards.into_iter().filter_map(|card| of(card, moment)).collect();
    states.sort_by_key(|state| Reverse(state.age()));
    let index = freshness::roll_up(&states.iter().map(CardFreshness::chip).collect::<Vec<_>>())?;
    Some(states.swap_remove(index))
}
