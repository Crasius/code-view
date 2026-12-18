//! Checks, branch policies and votes of the list rows: when a page asks for them
//! ([`review_core::Provider::row_statuses`]) and what their checks indicator shows.
//!
//! The answers are one state for every list: the lists' store holds each row's status beside the
//! row (`cv_runtime::lists`, `rows/status.rs`; one function, `columns` in `rows/columns.rs`,
//! decides what a row shows of the status and the listing), a card reads its rows' statuses when
//! the store's marks moved
//! (`queries/view.rs`), and a request's own task writes its answer there (`cv_services::lists`,
//! `status.rs`), whatever became of the page that asked. A page keeps only what to ask and what
//! failed ([`RowStatuses`]): its requests in flight, the requests of another page it waits for, and
//! its failures.
//!
//! Asked for the rows on screen only, while the window is visible, at most [`MAX_RUNNING`] requests
//! of a page at a time, and one request per row across pages:
//! - GitHub: the rows of a repository together, one GraphQL request (with a token; GraphQL is
//!   closed without one).
//! - GitLab: one GraphQL request for the rows on screen of a project (with a token: without one
//!   GitLab allows few GraphQL requests an hour, which the line counts already spend).
//! - Azure DevOps: one request per pull request for its policy evaluations (with a token: policies
//!   need sign-in even on public projects).
//! - GitBucket: one request per pull request for its head commit's statuses (also without a
//!   token: they are as readable as the repository).
//! - Bitbucket: one request per pull request for its commit statuses (with a token: without one
//!   Bitbucket allows 60 requests an hour).
//!
//! One rule renews the answers, whatever relisted the row (Refresh, a revisit, the beat, a warm, a
//! catch-up with another page's answer): a row whose card's listing answered after the held
//! status's request ([`StatusRow::listed_at`], a unit that keeps failing aside) and after a
//! listing last confirmed it asks again ([`RowStatuses::is_due`]), and so does a
//! row whose listing overrules its status (a unit that is not the card's oldest brought a new
//! rollup or votes) and changed since the status's request; never while a request for it runs. A
//! list that opens over rows with a status asked after its listing asks nothing for them. A status
//! a listing brought with its row (GitHub's full search node, `Via::Listing`) is renewed by the
//! listing; a row asks for it only once its card's listing answered after the status last landed
//! (a card without a bringing unit, as a starred repository's), with no overrule and no set-back
//! clause: a slim answer that overrules it lands just before the full answer that brings the new
//! one. A row whose listing does not report every vote (GitLab, GitHub's REST and slim listings)
//! asks on every relist: a vote need not change its listing. A row a live listing of every vote
//! took over after its status was asked ([`StatusRow::votes`], Azure DevOps, which lists
//! votes but no update time) asks while not settled: the last attempt failed, the verdict is not
//! passed (a failed row may have a check running; no checks counts as settled), or the listing
//! changed (head, state, votes, rollup) since the status's request.
//!
//! Listing and request times are wall-clock times. While the clock stands before a request's time
//! (it was set back), any listing other than the one the request saw counts as a relist, though
//! the clock stamped it earlier (`is_relisted`).
//!
//! Rows wait for their card's own listing while a unit of it has neither answered nor failed in
//! this run, and while the card shows a saved copy of an earlier run until its refresh fails; a
//! host's pause that keeps the unit or the refresh from going out but leaves the status's API free
//! lifts the wait ([`StatusRow::waits_for_listing`], one rule in `row.rs`): asked before it lands,
//! GitHub and GitLab rows would ask again right after, and a GitHub search row would ask for the
//! status its full unit brings.
//!
//! Status requests per relist of a card with n rows on screen (seen in `request_budget`,
//! `pr_list_status_walkthrough`): GitHub none for search rows, GitLab one per project, Azure DevOps
//! one per unsettled row, at most n.
//!
//! A failure is the page's own and belongs to the row as it was listed: it shows, and asks again
//! with the next listing, until the row's listing changes (update time, or head where the row has
//! none, state, votes, rollup; the row then asks once under its new state) or a status asked after
//! it is in the store (a status asked later than the clock reads now, before it was set back, does
//! not outdate it). A request the host's rate-limit pause holds back ([`RowStatuses::is_held`])
//! waits at the budget until the pause ends and stays running meanwhile; the row shows it as
//! waiting, also on a page that waits for it.

mod ask;
mod plan;
mod row;

use std::collections::HashMap;

use cv_runtime::lists::{Checks, StatusPart, Via};
use cv_runtime::load::Load;
use cv_services::lists::Flight;
use review_core::{CheckState, RowStatus, WallTime};

use super::pauses::Pauses;
pub(crate) use ask::want;
use plan::{Plan, plan};
pub(crate) use row::StatusRow;
use row::Votes;
#[cfg(test)]
use row::fingerprint;

/// Requests of a page in flight at once; further rows wait their turn.
const MAX_RUNNING: usize = 4;

/// What a row's checks indicator shows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum ChecksShown<'a> {
    /// Asked for (or about to be), nothing known yet.
    Loading,
    /// Only the listing's combined state; the checks themselves are on their way.
    Rollup(CheckState),
    Known(&'a RowStatus),
    /// Not known, and why: not offered without a token, or the request failed.
    Unknown(&'a str),
}

/// What a page asked and what failed (module doc), by storage key: only rows in flight or failed.
#[derive(Default)]
pub(crate) struct RowStatuses {
    asked: HashMap<String, Asked>,
    running: Vec<Running>,
    joined: Vec<Joined>,
}

/// The page's last ask of a row: when, under which listing and which listed state of the row (its
/// fingerprint), and how it stands.
struct Asked {
    at: WallTime,
    listed_at: Option<WallTime>,
    mark: u64,
    phase: Phase,
}

enum Phase {
    /// The page's own request, or another page's it waits for.
    Running,
    Failed(String),
}

/// The page's own request and the rows it asks for (storage keys).
struct Running {
    rows: Vec<String>,
    load: Load<()>,
}

/// Rows another page's request holds: they wait until its flight ends.
struct Joined {
    rows: Vec<String>,
    flight: Flight,
}

/// Who asks for rows the page notes as running.
enum Asker {
    /// The page's own request.
    Own(Load<()>),
    /// Another page's request, which they wait for.
    Other(Flight),
}

/// `row`'s listing answered after an ask at `at` under the listing of `listed_at`. With the wall
/// clock set back since (the row's `now` before the ask), any other listing than the ask's counts:
/// it answered since, but the clock stamped it earlier. The ask's own listing never counts: stamped
/// before the clock was set back, it stands after every ask since.
fn is_relisted(row: &StatusRow, at: WallTime, listed_at: Option<WallTime>) -> bool {
    let is_other_listing = row.listed_at != listed_at;
    (row.listed_at > Some(at) || row.now < at) && is_other_listing
}

impl RowStatuses {
    /// What `row`'s checks indicator shows, `listed` what the lists' rules say of its status
    /// (`cv_runtime::lists::columns`): no token and a current failure of this page's come first.
    pub(crate) fn checks<'a>(&'a self, row: &StatusRow, listed: Checks<'a>) -> ChecksShown<'a> {
        if let Plan::NotOffered(reason) = plan(row) {
            return row.rollup.map_or(ChecksShown::Unknown(reason), ChecksShown::Rollup);
        }
        if let Some(message) = self.failure(row) {
            return ChecksShown::Unknown(message);
        }
        match listed {
            Checks::Known(status) => ChecksShown::Known(status),
            Checks::Unreported => {
                ChecksShown::Unknown("The platform did not report checks for this pull request.")
            }
            Checks::Listed(rollup) => rollup.map_or(ChecksShown::Loading, ChecksShown::Rollup),
        }
    }

    /// A request for `row`'s checks and votes is on its way, this page's or one it waits for.
    pub(crate) fn is_running(&self, row: &StatusRow) -> bool {
        self.asked.get(&row.storage_key).is_some_and(|asked| matches!(asked.phase, Phase::Running))
    }

    /// A request for `row`'s checks and votes is on its way, but a rate-limit pause on its kind of
    /// request holds it back: it waits, for up to an hour, and goes out on its own after.
    pub(crate) fn is_held(&self, row: &StatusRow, pauses: &Pauses) -> bool {
        self.is_running(row)
            && plan(row).api().is_some_and(|api| pauses.holds(&row.connection_id, api))
    }

    /// Why this page's last request for `row`'s checks and votes failed, while the failure is
    /// current ([`is_current`]).
    pub(crate) fn failure(&self, row: &StatusRow) -> Option<&str> {
        let asked = self.asked.get(&row.storage_key)?;
        match &asked.phase {
            Phase::Failed(message) if is_current(asked, row) => Some(message),
            Phase::Failed(_) | Phase::Running => None,
        }
    }

    /// No status held, or the listing answered since the held status's request or overrules it,
    /// and the row is not settled (module doc); a current failure asks again with the next listing.
    /// Never while a request for it runs or while it waits for its card's listing.
    fn is_due(&self, row: &StatusRow) -> bool {
        if row.waits_for_listing {
            return false;
        }
        if let Some(asked) = self.asked.get(&row.storage_key) {
            match asked.phase {
                Phase::Running => return false,
                Phase::Failed(_) if is_current(asked, row) => {
                    return is_relisted(row, asked.at, asked.listed_at);
                }
                Phase::Failed(_) => {}
            }
        }
        let Some(held) = &row.held else {
            return true;
        };
        // A vote or reviewer write past its window waits for a status asked after it.
        if row.awaits.is_some_and(|at| at <= row.now && held.asked < at) {
            return true;
        }
        let is_renewed = match held.under.via {
            // An overrule asks once: the request leaves under the overruling listing's mark. A full
            // answer asked before it, which landed while it flew, confirmed it (`landed`): that
            // listing renews nothing.
            Via::Request { mark, listed_at } => {
                let is_confirmed = row.landed.is_some_and(|landed| row.listed_at <= Some(landed));
                (is_relisted(row, held.asked, listed_at) && !is_confirmed)
                    || (row.is_overruled && mark != row.fingerprint)
            }
            // A listing renews it; a card's listing answered since it last brought or confirmed
            // it asks once.
            Via::Listing => row.listed_at > row.landed,
        };
        is_renewed && !is_settled(row, held)
    }

    /// Forgets the failures of `rows` that are no longer current ([`is_current`]): one a status
    /// asked after it in the lists outdated, so a status dropped later (another head) does not
    /// bring it back, and one left under another listed state of the row.
    fn forget_stale(&mut self, rows: &[StatusRow]) {
        if self.asked.is_empty() {
            return;
        }
        for row in rows {
            let is_stale = self.asked.get(&row.storage_key).is_some_and(|asked| {
                matches!(asked.phase, Phase::Failed(_)) && !is_current(asked, row)
            });
            if is_stale {
                self.asked.remove(&row.storage_key);
            }
        }
    }

    /// Notes `rows` as asked at `now` by `asker`.
    fn start(&mut self, rows: &[&StatusRow], now: WallTime, asker: Asker) {
        for row in rows {
            let (listed_at, mark) = (row.listed_at, row.fingerprint);
            let asked = Asked { at: now, listed_at, mark, phase: Phase::Running };
            self.asked.insert(row.storage_key.clone(), asked);
        }
        let rows = rows.iter().map(|row| row.storage_key.clone()).collect();
        match asker {
            Asker::Own(load) => self.running.push(Running { rows, load }),
            Asker::Other(flight) => self.joined.push(Joined { rows, flight }),
        }
    }

    /// Takes in the requests that ended: an answer is in the lists' store by then, so the rows are
    /// no longer this page's; a failure stays the page's. Once an own request ended, failures of
    /// rows no card of the page lists (`is_listed`, by storage key) go. Called before the cards
    /// sync, so a row whose request ended shows its answer in the same frame.
    pub(crate) fn poll(&mut self, is_listed: impl Fn(&str) -> bool) {
        let mut is_own_done = false;
        let mut index = 0;
        while index < self.running.len() {
            if !self.running[index].load.poll() {
                index += 1;
                continue;
            }
            let Running { rows, load } = self.running.swap_remove(index);
            is_own_done = true;
            for key in rows {
                match &load {
                    Load::Failed(message) => {
                        if let Some(asked) = self.asked.get_mut(&key) {
                            asked.phase = Phase::Failed(message.clone());
                        }
                    }
                    Load::Ready(()) | Load::Idle | Load::Loading(_) => {
                        self.asked.remove(&key);
                    }
                }
            }
        }
        let (ended, waiting) = std::mem::take(&mut self.joined)
            .into_iter()
            .partition::<Vec<_>, _>(|joined| joined.flight.has_ended());
        self.joined = waiting;
        for key in ended.into_iter().flat_map(|joined| joined.rows) {
            self.asked.remove(&key);
        }
        if is_own_done {
            self.asked.retain(|key, asked| matches!(asked.phase, Phase::Running) || is_listed(key));
        }
    }

    /// `row`'s request as if it had just left.
    #[cfg(test)]
    pub(super) fn running_for_test(&mut self, row: &StatusRow) {
        self.asked.insert(row.storage_key.clone(), Asked::for_test(row, Phase::Running));
    }

    /// `row`'s request, asked when its listing answered, as if it had failed with `message`.
    #[cfg(test)]
    pub(super) fn failed_for_test(&mut self, row: &StatusRow, message: &str) {
        let phase = Phase::Failed(message.to_owned());
        self.asked.insert(row.storage_key.clone(), Asked::for_test(row, phase));
    }
}

#[cfg(test)]
impl Asked {
    /// `row`'s ask at the time its listing answered, under that listing and its mark.
    fn for_test(row: &StatusRow, phase: Phase) -> Self {
        let at = row.listed_at.unwrap_or(WallTime::from_unix_millis(0));
        Self { at, listed_at: row.listed_at, mark: row.fingerprint, phase }
    }
}

/// A failure is current while the row shows the listed state it was asked under (its mark) and the
/// lists hold no status asked at or after it, by the wall-clock rule of stored statuses: a held
/// status asked later than the row's `now` (before the clock was set back) does not outdate it.
fn is_current(asked: &Asked, row: &StatusRow) -> bool {
    asked.mark == row.fingerprint
        && row.held.as_ref().is_none_or(|held| held.asked < asked.at || held.asked > row.now)
}

/// A row whose listing reported every vote after the status's request (Azure DevOps' listings),
/// did not change since that request, and whose verdict is passed or none: a relist asks nothing
/// for it. A status a listing brought is never settled: listings renew it.
fn is_settled(row: &StatusRow, held: &StatusPart) -> bool {
    let Via::Request { mark, .. } = held.under.via else {
        return false;
    };
    let verdict = || held.status.as_ref().and_then(RowStatus::verdict);
    row.votes == Votes::Relisted
        && mark == row.fingerprint
        && verdict().is_none_or(|verdict| verdict == CheckState::Passed)
}

#[cfg(test)]
#[path = "statuses_tests.rs"]
mod tests;
