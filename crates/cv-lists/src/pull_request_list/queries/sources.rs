//! The sources of a card, one per unit of its list's view, and what a header over sources says when
//! some of them need the owner (plan section 3, switch plan section "States").
//!
//! A source failed when its last load failed for a reason other than a host's limit (the gate's
//! pause says that as "Waiting"), or when its answer left an organisation out until the token is
//! authorized for single sign-on. A header's sources are the units of the cards under it. Exactly
//! one failed source shows its own state; several of one kind, or every source failed, show that
//! kind's state; otherwise the header says how many failed, each with its own way out.
//!
//! A source that is gone ("Repository not found") is a starred repository's or the repository
//! page's own; a gone unit of a connection's listing says "Not updated" or "Not loaded" with Retry,
//! since neither removing a star nor the repositories would bring it back.

use std::time::Duration;

use cv_runtime::lists::{Origin, UnitKey, UnitNote};
use cv_widgets::freshness::{ChipAction, FailedSource, SourceAction};
use review_core::listing::{ErrorKind, Truncated, UnitId};
use review_core::{AccessProblem, WallTime};

use super::ConnectionResult;
use super::card_freshness::{CardFreshness, Moment};

/// One unit of a card's view (module doc).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Source {
    /// The unit; `None` on a test card.
    pub(crate) unit: Option<UnitId>,
    pub(crate) label: String,
    /// The kind and text of the last failure, a host's limit aside.
    pub(crate) error: Option<(ErrorKind, String)>,
    /// What the last answer left out, and the pages that fix it.
    pub(crate) access: Option<AccessProblem>,
    pub(crate) answered_at: Option<WallTime>,
    /// Neither an origin nor an error yet: on its first load.
    pub(crate) is_unanswered: bool,
    /// The rows it showed when it stopped at its row limit.
    pub(crate) truncated: Option<Truncated>,
}

impl Source {
    pub(super) fn of(note: &UnitNote) -> Self {
        let error = note.error.as_ref().filter(|error| error.kind != ErrorKind::RateLimited);
        Self {
            unit: Some(note.id.clone()),
            label: note.label.clone(),
            error: error.map(|error| (error.kind, error.error.to_string())),
            access: note.access.clone(),
            answered_at: note.answered_at,
            is_unanswered: note.origin.is_none() && note.error.is_none(),
            truncated: note.truncated,
        }
    }

    /// A restored unit: its rows are this computer's copy of an earlier run.
    pub(super) fn is_saved(note: &UnitNote) -> bool {
        note.origin == Some(Origin::Restored)
    }

    /// What the owner must do about the source, if anything.
    fn trouble(&self) -> Option<Trouble> {
        if let Some((kind, _)) = &self.error {
            return Some(match kind {
                ErrorKind::Access => Trouble::SignIn,
                ErrorKind::NotFound => Trouble::NotFound,
                _ => Trouble::Failed,
            });
        }
        // An access problem without a page to fix it is the token's: "Sign-in needed" with Fix.
        let access = self.access.as_ref()?;
        Some(if access.actions.is_empty() { Trouble::SignIn } else { Trouble::Sso })
    }

    /// The failure's text, or the access problem's title.
    fn message(&self) -> &str {
        match (&self.error, &self.access) {
            (Some((_, text)), _) => text,
            (None, Some(access)) => &access.title,
            (None, None) => "",
        }
    }
}

/// A starred repository: what "Remove star" unstars.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Star {
    pub(crate) connection_id: String,
    pub(crate) repository_key: String,
}

/// What a chip's way out asks for, beyond the refresh of a card or the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WayOut {
    /// The connection's setup.
    Fix(String),
    /// The page that authorizes the token for an organisation's single sign-on.
    Authorize(String),
    RemoveStar(Star),
    OpenRepositories,
    /// The owner's load of these units alone.
    Retry(Vec<UnitKey>),
}

/// One line of the list behind "Show": a failed source and its way out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Line {
    pub(crate) name: String,
    pub(crate) message: String,
    pub(crate) age: Option<Duration>,
    pub(crate) action: SourceAction,
    pub(crate) way: Option<WayOut>,
}

impl Line {
    pub(super) fn chip(&self) -> FailedSource<'_> {
        FailedSource {
            name: &self.name,
            message: &self.message,
            age: self.age,
            action: self.action,
        }
    }
}

/// What a failed source needs, the most pressing first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Trouble {
    SignIn,
    Sso,
    NotFound,
    Failed,
}

/// A failed source of a card, with its trouble as the header names it.
struct Failure<'a> {
    card: &'a ConnectionResult,
    source: &'a Source,
    trouble: Trouble,
}

/// A card counts in a header when it has a state; this one has a failed source.
pub(super) fn has_trouble(card: &ConnectionResult) -> bool {
    card.sources().iter().any(|source| source.trouble().is_some())
}

/// The state of `cards`' failed sources (module doc); `None` when none failed.
pub(super) fn trouble(cards: &[&ConnectionResult], moment: &Moment) -> Option<CardFreshness> {
    let of: usize = cards.iter().map(|card| card.sources().len().max(1)).sum();
    let failed: Vec<Failure<'_>> = cards
        .iter()
        .flat_map(|card| card.sources().iter().map(move |source| (*card, source)))
        .filter_map(|(card, source)| {
            let trouble = match source.trouble()? {
                Trouble::NotFound if !card.can_be_gone() => Trouble::Failed,
                trouble => trouble,
            };
            Some(Failure { card, source, trouble })
        })
        .collect();
    let first = failed.first()?;
    let is_one_kind = failed.iter().all(|failure| failure.trouble == first.trouble);
    if failed.len() == 1 || is_one_kind || failed.len() == of {
        let kind = failed.iter().map(|failure| failure.trouble).min()?;
        let alike: Vec<&Failure<'_>> =
            failed.iter().filter(|failure| failure.trouble == kind).collect();
        return Some(state(&alike, of > 1, moment));
    }
    let lines = failed.iter().map(|failure| line(failure, moment)).collect();
    Some(CardFreshness::PartlyFailed { of, lines })
}

/// The state of failed sources of one kind, after the first of them; `named`: the header has more
/// than one source, so the message names the source.
fn state(alike: &[&Failure<'_>], named: bool, moment: &Moment) -> CardFreshness {
    let Failure { card, source, trouble } = *alike[0];
    let host = card.kind.label();
    let age = |card: &ConnectionResult| card.answered_wall().map(|at| moment.now().since(at));
    let message = if named {
        format!("{}: {}", source.label, source.message())
    } else {
        source.message().to_owned()
    };
    match trouble {
        Trouble::SignIn => CardFreshness::SignInNeeded {
            host,
            message,
            age: age(card),
            connection_id: card.connection_id.clone(),
        },
        Trouble::Sso => {
            let action = source.access.as_ref().and_then(|access| access.actions.first());
            let org = action.and_then(|action| action.organization.clone());
            CardFreshness::NeedsSso {
                host,
                org: org.unwrap_or_else(|| source.label.clone()),
                age: age(card),
                url: action.map(|action| action.url.clone()).unwrap_or_default(),
            }
        }
        Trouble::NotFound => CardFreshness::NotFound {
            repository: card.repositories_label().unwrap_or_else(|| source.label.clone()),
            host,
            star: card.star(),
        },
        Trouble::Failed => CardFreshness::Failed {
            has_rows: alike.iter().any(|failure| failure.card.rows().is_some()),
            message,
            age: alike.iter().filter_map(|failure| age(failure.card)).max(),
            next_try: alike
                .iter()
                .filter_map(|failure| failure.card.next_try())
                .min()
                .filter(|at| *at > moment.now())
                .map(|at| at.since(moment.now())),
        },
    }
}

/// The line of `failure` in the list behind "Show".
fn line(failure: &Failure<'_>, moment: &Moment) -> Line {
    let Failure { card, source, trouble } = *failure;
    let retry = || {
        let unit = card.key().zip(source.unit.clone());
        let units = unit.map(|(key, unit)| UnitKey { connection: key.connection.clone(), unit });
        (SourceAction::Retry, units.map(|unit| WayOut::Retry(vec![unit])))
    };
    let (action, way) = match trouble {
        Trouble::Sso => {
            let action = source.access.as_ref().and_then(|access| access.actions.first());
            let url = action.map(|action| WayOut::Authorize(action.url.clone()));
            (SourceAction::Authorize, url)
        }
        Trouble::NotFound => match card.star() {
            Some(star) => (SourceAction::RemoveStar, Some(WayOut::RemoveStar(star))),
            None => retry(),
        },
        // `SourceAction` has no "Fix": the owner's retry overrides the refusal.
        Trouble::SignIn | Trouble::Failed => retry(),
    };
    Line {
        name: source.label.clone(),
        message: source.message().to_owned(),
        age: source.answered_at.map(|at| moment.now().since(at)),
        action,
        way,
    }
}

/// "Loading {k} of {n}" over `cards`: the sources still on their first load in the cards whose
/// load runs, named when the header has more than one source.
pub(super) fn loading(cards: &[&ConnectionResult]) -> CardFreshness {
    let of: usize = cards.iter().map(|card| card.sources().len().max(1)).sum();
    let loading = cards.iter().filter(|card| card.is_loading());
    let pending: Vec<String> = loading
        .flat_map(|card| card.sources().iter())
        .filter(|source| source.is_unanswered)
        .map(|source| source.label.clone())
        .collect();
    let pending = if of > 1 { pending } else { Vec::new() };
    CardFreshness::Loading { of, pending }
}

/// What `action` on the chip of `state` asks for, where it is a way out (module doc of
/// `card_freshness.rs`).
pub(super) fn way_out(state: &CardFreshness, action: ChipAction) -> Option<WayOut> {
    match (state, action) {
        (CardFreshness::SignInNeeded { connection_id, .. }, ChipAction::Fix) => {
            Some(WayOut::Fix(connection_id.clone()))
        }
        (CardFreshness::NeedsSso { url, .. }, ChipAction::Authorize) => {
            Some(WayOut::Authorize(url.clone()))
        }
        (CardFreshness::NotFound { star: Some(star), .. }, ChipAction::RemoveStar) => {
            Some(WayOut::RemoveStar(star.clone()))
        }
        (_, ChipAction::OpenRepositories) => Some(WayOut::OpenRepositories),
        (
            CardFreshness::PartlyFailed { lines, .. },
            ChipAction::RetrySource(index)
            | ChipAction::AuthorizeSource(index)
            | ChipAction::RemoveStarOf(index),
        ) => lines.get(index)?.way.clone(),
        (CardFreshness::PartlyFailed { lines, .. }, ChipAction::RetryAll) => {
            let units = lines.iter().filter(|line| line.action == SourceAction::Retry);
            let units = units.filter_map(|line| match &line.way {
                Some(WayOut::Retry(units)) => Some(units.iter().cloned()),
                _ => None,
            });
            Some(WayOut::Retry(units.flatten().collect()))
        }
        _ => None,
    }
}
