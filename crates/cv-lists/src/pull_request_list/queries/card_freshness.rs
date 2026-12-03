//! How current a card is, in the states of the freshness chip ([`cv_widgets::freshness`]), from
//! what the card already records: its sources' failures (`sources.rs`), the pause on an API its
//! units use, its first load, a load the user asked for, a saved copy, its wall-clock answer time.
//! A set of cards (the Favorites card, the page) shows what its failed sources need first; without
//! one, the state that must be seen first, the oldest answer among equals; an age from the cards
//! the user looks at, while one of them has a state ([`roll_up`]). The page's slot takes an age
//! and a host's pause from those cards alone: with none leased it names neither ([`page_slot`]).
//!
//! The chip borrows its texts; [`CardFreshness`] owns them, so the page builds it once a frame.
//! A way out the chip offers beyond a refresh ([`CardFreshness::way_out`]) names what it acts on:
//! the connection to fix, the page that authorizes, the star to remove, the units to retry.

use std::cmp::Reverse;
use std::time::Duration;

use cv_services::Services;
use cv_widgets::freshness::{self, ChipAction, FailedSource, Freshness, Next, SourceAction};
use cv_widgets::time_text;
use review_core::WallTime;
use review_core::http::{self, Api, ProbeState};

use super::super::pauses::Pauses;
use super::ConnectionResult;
use super::sources::{self, Line, Star, WayOut};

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
    /// The host refused the token; Fix opens `connection_id`'s setup.
    SignInNeeded {
        host: &'static str,
        message: String,
        age: Option<Duration>,
        connection_id: String,
    },
    /// An organisation hides its pull requests until the token is authorized at `url`.
    NeedsSso {
        host: &'static str,
        org: String,
        age: Option<Duration>,
        url: String,
    },
    /// A starred repository (`star`), or the repository page's or the overview filter's own (no
    /// star), is gone.
    NotFound {
        repository: String,
        host: &'static str,
        star: Option<Star>,
        /// The connection whose repositories "Open repositories" shows.
        connection_id: String,
    },
    Failed {
        has_rows: bool,
        message: String,
        age: Option<Duration>,
        /// Until the planned retry.
        next_try: Option<Duration>,
    },
    /// Some of `of` sources failed, of different kinds: one line each.
    PartlyFailed {
        of: usize,
        lines: Vec<Line>,
    },
    /// The pause on the listing's API; "Retry now" sends a probe to `origin`.
    Waiting {
        host: &'static str,
        until: Duration,
        at: String,
        age: Option<Duration>,
        origin: String,
    },
    /// First rows: `done` of `of` sources answered; `pending` names those still loading when there
    /// are several.
    Loading {
        done: usize,
        of: usize,
        pending: Vec<String>,
    },
    Checking {
        host: &'static str,
    },
    Saved {
        age: Duration,
        exact: String,
        is_checking: bool,
    },
    /// Our quota guard held a unit until `until`, a time of day.
    Slowed {
        age: Duration,
        host: &'static str,
        until: String,
    },
    Checked {
        age: Duration,
        exact: String,
    },
}

impl CardFreshness {
    /// Hands the chip's state to `show`; the lists it borrows live for the call.
    pub(crate) fn with_chip<R>(&self, show: impl FnOnce(&Freshness<'_>) -> R) -> R {
        let lines: Vec<FailedSource<'_>> = match self {
            Self::PartlyFailed { lines, .. } => lines.iter().map(Line::chip).collect(),
            _ => Vec::new(),
        };
        let pending: Vec<&str> = match self {
            Self::Loading { pending, .. } => pending.iter().map(String::as_str).collect(),
            _ => Vec::new(),
        };
        show(&self.chip(&lines, &pending))
    }

    fn chip<'a>(&'a self, lines: &'a [FailedSource<'a>], pending: &'a [&'a str]) -> Freshness<'a> {
        match self {
            Self::SignInNeeded { host, message, age, .. } => {
                Freshness::SignInNeeded { host, message, age: *age }
            }
            Self::NeedsSso { host, org, age, .. } => Freshness::NeedsSso { host, org, age: *age },
            Self::NotFound { repository, host, star, .. } => {
                Freshness::NotFound { repository, host, on_repository_page: star.is_none() }
            }
            Self::Failed { has_rows, message, age, next_try } => {
                Freshness::Failed { has_rows: *has_rows, message, age: *age, next_try: *next_try }
            }
            Self::PartlyFailed { of, lines: own } => {
                let can_retry = own.iter().any(|line| line.action == SourceAction::Retry);
                Freshness::PartlyFailed { failed: own.len(), of: *of, sources: lines, can_retry }
            }
            Self::Waiting { host, until, at, age, .. } => {
                Freshness::Waiting { host, until: *until, at, age: *age }
            }
            Self::Loading { done, of, .. } => Freshness::Loading { done: *done, of: *of, pending },
            Self::Checking { host } => Freshness::Checking { host },
            Self::Saved { age, exact, is_checking } => {
                let next = if *is_checking { Next::CheckingNow } else { Next::WhenShown };
                Freshness::Saved { age: *age, exact, next }
            }
            Self::Slowed { age, host, until } => Freshness::Slowed { age: *age, host, until },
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

    /// What `action` asks for where it is a way out of a failure (Fix, Authorize, Remove star,
    /// Open repositories, a source's own action, Retry all); `None` for a refresh or a probe.
    pub(crate) fn way_out(&self, action: ChipAction) -> Option<WayOut> {
        sources::way_out(self, action)
    }

    /// The state says how old the rows are and no more than a refresh would clear: "Saved",
    /// "Slowed" or "Checked".
    fn tells_age(&self) -> bool {
        matches!(self, Self::Saved { .. } | Self::Slowed { .. } | Self::Checked { .. })
    }

    /// How old the rows are, where known.
    fn age(&self) -> Option<Duration> {
        match self {
            Self::SignInNeeded { age, .. }
            | Self::NeedsSso { age, .. }
            | Self::Failed { age, .. }
            | Self::Waiting { age, .. } => *age,
            Self::Saved { age, .. } | Self::Slowed { age, .. } | Self::Checked { age, .. } => {
                Some(*age)
            }
            Self::NotFound { .. }
            | Self::PartlyFailed { .. }
            | Self::Loading { .. }
            | Self::Checking { .. } => None,
        }
    }
}

/// `card`'s freshness at `moment`, failure first; `None` for rows of no known answer time and for
/// a card without rows whose load does not run, so a set of cards leaves it out.
pub(crate) fn of(card: &ConnectionResult, moment: &Moment) -> Option<CardFreshness> {
    roll_up([card], moment)
}

/// What a set of cards shows: what its failed sources need (`sources.rs`), else the state that
/// must be seen first, the oldest answer among equals. Only cards that have a state count, with
/// all their sources; "Loading" counts them as "{k} of {n}". An age ("Saved", "Slowed",
/// "Checked") speaks of the cards the user looks at: while a leased card has a state, an unleased
/// card's age is left out (a collapsed or scrolled-off card is not refreshed and would age the slot
/// for nothing). A set of unleased cards alone (the collapsed lane) still names its age. Failures,
/// pauses, loads and checks count from every card.
pub(crate) fn roll_up<'a>(
    cards: impl IntoIterator<Item = &'a ConnectionResult>,
    moment: &Moment,
) -> Option<CardFreshness> {
    rolled(cards, moment, Ages::OfLeasedFirst)
}

/// What the page's slot shows: [`roll_up`], but an age and a host's pause only from a leased card.
/// With no card leased (all collapsed or scrolled off) the slot names no age, which would only grow
/// while nothing refreshes it; a click on it would ask nothing either. A pause counts the same way:
/// its "Retry now" and F5 load the leased cards alone, so the slot's pause always names a card whose
/// load carries the probe (review of prl-schedule's fix rounds, finding 6). The card's own header
/// and a lane's roll-up still name its pause.
pub(crate) fn page_slot<'a>(
    cards: impl IntoIterator<Item = &'a ConnectionResult>,
    moment: &Moment,
) -> Option<CardFreshness> {
    rolled(cards, moment, Ages::OfLeasedOnly)
}

/// The cards the page's slot reads, `cards` (the connections') beside `lane` (the Favorites
/// lane's), each list once: the overview's repository filter on a starred repository shows the
/// lane's list on its connection's card, one list and one unit that the slot counts and names
/// once. The lane's card speaks for it, so a gone repository's line keeps "Remove star", unless
/// only the filter's card is leased: an age comes from a leased card alone.
pub(crate) fn one_per_list<'a>(
    cards: &'a [ConnectionResult],
    lane: &'a [ConnectionResult],
) -> Vec<&'a ConnectionResult> {
    let twin = |card: &ConnectionResult, others: &'a [ConnectionResult]| {
        card.key().and_then(|key| others.iter().find(|other| other.key() == Some(key)))
    };
    // The filter's card gives way unless it is leased and the lane's is not.
    let gives_way = |card: &ConnectionResult, starred: &ConnectionResult| {
        starred.is_leased() || !card.is_leased()
    };
    let own = cards.iter().filter(|card| twin(card, lane).is_none_or(|it| !gives_way(card, it)));
    let lane = lane.iter().filter(|it| twin(it, cards).is_none_or(|card| gives_way(card, it)));
    own.chain(lane).collect()
}

/// Whose age a set of cards names.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ages {
    /// The leased cards', the others' while none of the leased ones has a state.
    OfLeasedFirst,
    /// The leased cards' alone, and their pauses alone.
    OfLeasedOnly,
}

fn rolled<'a>(
    cards: impl IntoIterator<Item = &'a ConnectionResult>,
    moment: &Moment,
    ages: Ages,
) -> Option<CardFreshness> {
    let quiet: Vec<(&ConnectionResult, Option<CardFreshness>)> =
        cards.into_iter().map(|card| (card, quiet(card, moment))).collect();
    let counted: Vec<&ConnectionResult> = quiet
        .iter()
        .filter(|(card, state)| state.is_some() || sources::has_trouble(card))
        .map(|(card, _)| *card)
        .collect();
    if let Some(trouble) = sources::trouble(&counted, moment) {
        return Some(trouble);
    }
    let is_any_leased = ages == Ages::OfLeasedOnly
        || quiet.iter().any(|(card, state)| card.is_leased() && state.is_some());
    let mut states: Vec<CardFreshness> = quiet
        .into_iter()
        .filter(|(card, state)| {
            let is_leased_only = |state: &CardFreshness| match state {
                CardFreshness::Waiting { .. } => ages == Ages::OfLeasedOnly,
                state => state.tells_age(),
            };
            !is_any_leased || card.is_leased() || !state.as_ref().is_some_and(is_leased_only)
        })
        .filter_map(|(_, state)| state)
        .collect();
    states.sort_by_key(|state| Reverse(state.age()));
    // A quiet state carries no failed source and no pending name: its chip borrows nothing.
    let chips: Vec<Freshness<'_>> = states.iter().map(|state| state.chip(&[], &[])).collect();
    let index = freshness::roll_up(&chips)?;
    Some(match states.swap_remove(index) {
        CardFreshness::Loading { .. } => sources::loading(&counted),
        state => state,
    })
}

/// `card`'s state while none of its sources failed: the host's pause, its first load (a card of
/// several units also while the others' rows show, a repository's list also while rows other
/// lists brought show), the owner's refresh, a saved copy, its age. Rows other lists brought, in
/// this run or from disk, name no age and no saved copy of the list's: until a unit of its own
/// has an origin (`ConnectionResult::has_own_answer`) the card says only its own load, the owner's
/// refresh or the host's pause, and nothing while none runs, also while our quota guard holds it.
fn quiet(card: &ConnectionResult, moment: &Moment) -> Option<CardFreshness> {
    // Only the list's own answers name its age (`ListView::age`): a preview has none.
    let age = card.answered_wall().map(|at| moment.now.since(at));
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
    let loading = CardFreshness::Loading { done: 0, of: 1, pending: Vec::new() };
    if card.rows().is_none() {
        // Only a load that runs is loading: a collapsed card, one off screen or one without a
        // provider has no rows and asks for none, and has nothing to say yet.
        return card.is_loading().then_some(loading);
    }
    // Rows other lists brought, in this run or from disk, are a preview while no unit of the
    // card's own has an origin: their age and their saved copy are not the list's. The card
    // says its own first load or the owner's refresh, and nothing else, as one without rows:
    // a preview has no age of its own, so it ends at the answer time below.
    let is_preview = !card.has_own_answer();
    if card.is_loading() && (card.is_unanswered() || is_preview) {
        return Some(loading);
    }
    if card.is_checking() {
        return Some(CardFreshness::Checking { host });
    }
    let answered = card.answered_wall()?;
    let exact = answered.to_date_time().map(time_text::exact).unwrap_or_default();
    let age = moment.now.since(answered);
    let slowed = card.slowed_until().and_then(WallTime::to_date_time).map(time_text::exact);
    Some(match slowed {
        _ if card.is_saved() => CardFreshness::Saved { age, exact, is_checking: card.is_loading() },
        Some(until) => CardFreshness::Slowed { age, host, until },
        None => CardFreshness::Checked { age, exact },
    })
}
