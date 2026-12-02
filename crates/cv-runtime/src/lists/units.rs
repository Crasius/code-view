//! Unit state: what one host listing answered last, how old that is, whether it failed, and what
//! was asked of it since.
//!
//! - Only the unit's own answer moves its answer time or clears its error. A row another unit, the
//!   pull request page or a write changed leaves both alone, so a failed unit keeps saying so.
//! - A failed unit keeps its ids, its rows and its answer time: the list shows what it had, with
//!   its true age, and names the failure.
//! - An answer asked for before the one the unit holds is refused whole: it cannot be newer.
//! - A request for a load ([`Pending`]) is cleared only by a fetch that started at or after the
//!   request, so a refresh asked for while a load runs is never swallowed by that load. Once no
//!   lease reaches the unit, a request of the owner's is no longer the owner's.
//! - A held ask, failure or request dated after now comes from a wall clock set back since (D22):
//!   one fetch of a unit runs at a time, so the fetch that lands is the newer one. Its answer or
//!   failure is taken, clears that failure and serves that request; otherwise every load would be
//!   refused and the unit asked again until the clock caught up.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use review_core::listing::{
    AnswerKind, ErrorKind, ListUnit, ReviewerReport, Truncated, UnitId, Window,
};
use review_core::{AccessProblem, ProviderError, WallTime};

use super::policy::SHOWN;
use super::rows::Rows;
use crate::route::PullRequestKey;

/// Our wait after a limit answer that names no time: GitHub asks for at least a minute.
const DEFAULT_LIMITED_WAIT: Duration = Duration::from_secs(60);

/// What asks for a load. `class` orders loads, 0 the most urgent; it stays a plain number so the
/// store does not depend on the gate's request classes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Want {
    /// The owner asked (F5, Retry): the list says it is checking.
    pub by_user: bool,
    pub class: u8,
}

impl Want {
    /// Both wants in one: the more urgent class, by the user when either was.
    fn with(self, other: Want) -> Want {
        Want { by_user: self.by_user || other.by_user, class: self.class.min(other.class) }
    }
}

/// A load asked for and not yet served.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pending {
    pub want: Want,
    /// Only a fetch started at or after this serves it.
    pub not_before: WallTime,
}

/// A unit's last failure.
#[derive(Debug, Clone)]
pub struct UnitError {
    pub kind: ErrorKind,
    pub error: ProviderError,
    /// When the failed fetch was sent; for a unit asked again alone, when its batch was sent
    /// (`engine/task.rs`).
    pub asked: WallTime,
    /// When it failed.
    pub at: WallTime,
}

impl UnitError {
    /// When the host accepts requests again, for a limit.
    pub fn until(&self) -> Option<WallTime> {
        if self.kind != ErrorKind::RateLimited {
            return None;
        }
        let wait = match self.error {
            ProviderError::RateLimited { retry_after_secs, .. } => {
                Duration::from_secs(retry_after_secs)
            }
            _ => DEFAULT_LIMITED_WAIT,
        };
        Some(self.at.plus(wait))
    }
}

/// Where a unit's rows come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// From this computer's copy of an earlier run.
    Restored,
    /// From the host, in this run.
    Answered,
}

/// What an answer brought besides its rows.
pub(crate) struct Answered {
    pub(crate) ids: Vec<PullRequestKey>,
    pub(crate) kind: AnswerKind,
    pub(crate) truncated: Option<Truncated>,
    pub(crate) window: Option<Window>,
    pub(crate) page_size: Option<usize>,
    pub(crate) access: Option<AccessProblem>,
}

/// When a unit was last written to disk, and what it held then.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct SavedMark {
    pub(crate) content: u64,
    pub(crate) answered_at: Option<WallTime>,
    pub(crate) at: Option<WallTime>,
}

pub(crate) struct UnitRecord {
    pub(crate) unit: ListUnit,
    /// In the host's order.
    pub(crate) ids: Vec<PullRequestKey>,
    /// When the fetch of the answer held was sent; for a unit asked again alone, when its batch
    /// was sent (`engine/task.rs`).
    pub(crate) asked_at: Option<WallTime>,
    /// When the answer held arrived: the age every list shows.
    pub(crate) answered_at: Option<WallTime>,
    /// When the last full answer arrived.
    pub(crate) full_at: Option<WallTime>,
    pub(crate) error: Option<UnitError>,
    /// Failures in a row, a limit not counted.
    pub(crate) failures: u32,
    pub(crate) truncated: Option<Truncated>,
    pub(crate) window: Option<Window>,
    /// The page size that passed last, kept for the next load.
    pub(crate) page_size: Option<usize>,
    /// Part of the unit the token could not see at its last answer.
    pub(crate) access: Option<AccessProblem>,
    pub(crate) pending: Option<Pending>,
    pub(crate) origin: Option<Origin>,
    /// An estimate of the bytes of its rows.
    pub(crate) bytes: usize,
    /// The store's change count when the record last changed.
    pub(crate) rev: u64,
    /// Moves when something the disk form holds changed, the answer time aside.
    pub(crate) content: u64,
    pub(crate) saved: SavedMark,
}

impl UnitRecord {
    pub(crate) fn new(unit: ListUnit) -> Self {
        Self {
            unit,
            ids: Vec::new(),
            asked_at: None,
            answered_at: None,
            full_at: None,
            error: None,
            failures: 0,
            truncated: None,
            window: None,
            page_size: None,
            access: None,
            pending: None,
            origin: None,
            bytes: 0,
            rev: 0,
            content: 0,
            saved: SavedMark::default(),
        }
    }

    /// An answer or failure of a fetch sent at `asked` comes from before the answer held; a held
    /// ask after `now` does not count (module doc).
    pub(crate) fn is_older(&self, asked: WallTime, now: WallTime) -> bool {
        self.asked_at.is_some_and(|held| asked < held && held <= now)
    }

    /// Takes in the unit's own answer, of a fetch sent at `asked`, arrived at `now`. A full answer
    /// replaces the ids, the truncation, the window and the access problem; a delta adds the new
    /// ids in front, keeps the rest, and keeps what it does not report. The error stays only when
    /// the failed fetch was sent after this one.
    pub(crate) fn answered(&mut self, asked: WallTime, now: WallTime, answer: Answered, rev: u64) {
        let Answered { ids, kind, mut truncated, mut window, page_size, mut access } = answer;
        let ids = match kind {
            AnswerKind::Full => {
                self.full_at = Some(now);
                ids
            }
            AnswerKind::Delta => {
                truncated = truncated.or(self.truncated);
                window = window.or(self.window);
                access = access.or_else(|| self.access.take());
                let mut merged: Vec<PullRequestKey> =
                    ids.into_iter().filter(|id| !self.ids.contains(id)).collect();
                merged.append(&mut self.ids);
                merged
            }
        };
        let page_size = page_size.or(self.page_size);
        let is_new_content = ids != self.ids
            || truncated != self.truncated
            || window != self.window
            || page_size != self.page_size;
        if is_new_content {
            self.content += 1;
        }
        self.ids = ids;
        self.truncated = truncated;
        self.window = window;
        self.page_size = page_size;
        self.access = access;
        self.asked_at = Some(asked);
        self.answered_at = Some(now);
        self.origin = Some(Origin::Answered);
        if self.error.as_ref().is_none_or(|error| error.asked <= asked || error.asked > now) {
            self.error = None;
            self.failures = 0;
        }
        self.served(asked, now);
        self.rev = rev;
    }

    /// Takes in the failure of a fetch sent at `asked`: ids, rows and the answer time stay. The
    /// failures in a row count per cause: an undecodable answer after a network or server failure,
    /// or one of those after an undecodable answer, starts a new streak (`policy/retry.rs`). A
    /// known limit: a limit between two causes hides the earlier one, so undecodable answers, a
    /// limit and then a network failure continue the old count.
    pub(crate) fn failed(
        &mut self,
        asked: WallTime,
        now: WallTime,
        error: ProviderError,
        rev: u64,
    ) {
        let kind = ErrorKind::of(&error);
        if kind != ErrorKind::RateLimited {
            let is_new_cause = self.error.as_ref().is_some_and(|held| {
                held.kind != ErrorKind::RateLimited
                    && (held.kind == ErrorKind::Decode) != (kind == ErrorKind::Decode)
            });
            self.failures = if is_new_cause { 1 } else { self.failures.saturating_add(1) };
        }
        self.error = Some(UnitError { kind, error, asked, at: now });
        self.served(asked, now);
        self.rev = rev;
    }

    /// Its connection's sign-in was saved again: drops a sign-in failure and asks for a load with
    /// `want` at `now`. A unit whose fetch flies (`is_flying`, sent with the old sign-in) is asked
    /// too, so a refusal it still lands is retried once (rule 6 of the policy). False when the unit
    /// was neither refused nor flying.
    pub(crate) fn forget_refusal(
        &mut self,
        want: Want,
        now: WallTime,
        rev: u64,
        is_flying: bool,
    ) -> bool {
        let is_refused = self.error.as_ref().is_some_and(|error| error.kind == ErrorKind::Access);
        if !is_refused && !is_flying {
            return false;
        }
        if is_refused {
            self.error = None;
            self.failures = 0;
        }
        self.want(want, now, rev);
        true
    }

    /// Weighs the unit by every row it names now, the ones a delta kept included.
    pub(crate) fn weigh(&mut self, rows: &Rows) {
        self.bytes = self.ids.iter().filter_map(|id| rows.weight(id)).sum();
    }

    /// Drops the rows from memory (the budget in `state.rs`) and keeps the unit: it stays in its
    /// lists, an answer under way lands, and its error and pending load stay. Without an answer
    /// time it is loaded again when a lease reaches it, or restored from disk.
    pub(crate) fn evict(&mut self, rev: u64) {
        self.ids = Vec::new();
        self.bytes = 0;
        self.asked_at = None;
        self.answered_at = None;
        self.full_at = None;
        self.truncated = None;
        self.window = None;
        self.access = None;
        self.origin = None;
        self.rev = rev;
    }

    /// Asks for a load at `now`; an earlier request is joined, never dropped.
    pub(crate) fn want(&mut self, want: Want, now: WallTime, rev: u64) {
        self.pending = Some(match self.pending {
            Some(held) => {
                Pending { want: held.want.with(want), not_before: held.not_before.max(now) }
            }
            None => Pending { want, not_before: now },
        });
        self.rev = rev;
    }

    /// No lease reaches the unit any more: a pending want of the owner's stays a want (a write's
    /// want may be joined in it), but no longer the owner's, and no more urgent than a shown card's.
    pub(crate) fn release_want(&mut self, rev: u64) {
        let Some(pending) = self.pending.as_mut().filter(|pending| pending.want.by_user) else {
            return;
        };
        pending.want = Want { by_user: false, class: pending.want.class.max(SHOWN) };
        self.rev = rev;
    }

    /// A fetch sent at `asked` landed at `now`: it serves the request when it started at or after
    /// it, or when the request is dated after `now` (module doc).
    fn served(&mut self, asked: WallTime, now: WallTime) {
        let serves = |pending: Pending| pending.not_before <= asked || pending.not_before > now;
        if self.pending.is_some_and(serves) {
            self.pending = None;
        }
    }
}

/// For each of `keys`, whether one of those `units` of one connection, other than `except`, whose
/// rows name every reviewer with their vote lists it now: over such a row, a listing that names
/// only who is asked keeps the held reviewers (the module doc of `rows.rs`). Only such a listing
/// (`reviewers` is `Asked`) reads the answer, so for any other the answer is false throughout and
/// no unit's ids are read.
pub(crate) fn voted_elsewhere<'k>(
    units: &HashMap<UnitId, UnitRecord>,
    except: &UnitId,
    reviewers: ReviewerReport,
    keys: impl Iterator<Item = &'k PullRequestKey>,
) -> Vec<bool> {
    if reviewers != ReviewerReport::Asked {
        return keys.map(|_| false).collect();
    }
    let listed: HashSet<&PullRequestKey> = units
        .iter()
        .filter(|(id, record)| {
            *id != except && record.unit.reports.reviewers == ReviewerReport::WithVotes
        })
        .flat_map(|(_, record)| &record.ids)
        .collect();
    keys.map(|key| listed.contains(key)).collect()
}

#[cfg(test)]
#[path = "units_tests.rs"]
mod tests;
