//! Checks, branch policies and votes of the list rows: what their checks and approvals indicators
//! show ([`review_core::Provider::row_statuses`]).
//!
//! Asked for the rows on screen only, while the window is visible, at most [`MAX_RUNNING`] requests
//! at a time, and kept per pull request:
//! - GitHub: search rows came with theirs, and a repository's REST listing asks for its rows'
//!   together while it lists them, so the provider answers from the listing without a request;
//!   where that did not answer, the rows are asked together, one GraphQL request per repository
//!   (with a token; GraphQL is closed without one).
//! - GitLab: one GraphQL request for the rows on screen of a project (with a token: without one
//!   GitLab allows few GraphQL requests an hour, which the line counts already spend).
//! - Azure DevOps: one request per pull request for its policy evaluations (with a token: policies
//!   need sign-in even on public projects).
//!
//! One rule renews the answers, whatever relisted the row (Refresh, a revisit, the beat, a warm, a
//! catch-up with another page's answer): a row whose listing answered after its last request
//! ([`StatusRow::listed_at`]) asks again ([`RowStatuses::is_due`]), never while one runs. GitHub
//! and GitLab rows ask on every relist: a vote need not change their listing. Azure DevOps lists
//! votes but no update time, so its rows ask while not settled: the last attempt failed, the
//! verdict is not passed (a failed row may have a check running; no checks counts as settled), or
//! the listing changed (head, state, votes, rollup). The answer stays on screen meanwhile; a newer
//! listing wins until the next answer is in where its votes differ, or its rollup differs from the
//! verdict and changed since the answer's request: a check the rollup counts and the verdict does
//! not (an optional one) leaves the answer standing.
//!
//! Listing and request times are wall-clock times. While the clock stands before a request's time
//! (it was set back), any listing other than the one the request saw counts as a relist, though
//! the clock stamped it earlier (`Ask::is_relisted`). Such a listing does not overrule the answer
//! on screen; the answer it asks for replaces it.
//!
//! Rows of a card that shows a saved copy of an earlier run wait for the card's own listing
//! ([`StatusRow::waits_for_listing`]), unless it failed: asked before it lands, GitHub and GitLab
//! rows would ask again right after.
//!
//! Status requests per relist of a card with n rows on screen (`[observed]` in `request_budget`,
//! `pr_list_status_walkthrough`): GitHub none for search rows, GitLab one per project, Azure DevOps
//! one per unsettled row, at most n; GitHub rows its listing did not answer, one per repository
//! (`[untested]`). A card seeded from the page cache whose listing is due asks its rows once
//! before that listing lands and once after (`[untested]`).
//!
//! A request the host's rate-limit pause holds back ([`RowStatuses::is_held`]) waits at the
//! budget until the pause ends and stays running meanwhile; the row shows it as waiting.

mod plan;
mod row;

use std::collections::HashMap;

use cv_base::platform::is_window_visible;
use cv_runtime::load::Load;
use cv_services::Services;
use cv_services::writes::Writes;
use review_core::http::{self, Class};
use review_core::{Check, CheckState, ReviewVote, Reviewer, RowStatus, WallTime};

use super::pauses::Pauses;
use plan::{Plan, lists_votes, plan};
pub(crate) use row::StatusRow;
pub(super) use row::fingerprint;

/// Requests in flight at once; further rows wait their turn.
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

/// The listed reviewers carry a vote (GitLab's name only who is asked) that `answered` lacks.
fn has_other_votes(listed: &[Reviewer], answered: &[Reviewer]) -> bool {
    let vote = |reviewer: &Reviewer| (reviewer.identity.id.clone(), reviewer.vote);
    listed.iter().any(|reviewer| reviewer.vote != ReviewVote::None)
        && listed.iter().map(vote).ne(answered.iter().map(vote))
}

#[derive(Default)]
pub(crate) struct RowStatuses {
    /// By storage key.
    entries: HashMap<String, Entry>,
    running: Vec<Running>,
    /// The last write of the user's the answers' reviewers show ([`Writes::last`]).
    writes_seen: u64,
}

struct Entry {
    /// The latest request for the row.
    requested: Ask,
    /// The request `latest` answered: a listing since may know better.
    answered: Ask,
    /// The row's [`StatusRow::fingerprint`] at the latest request.
    fingerprint: u64,
    phase: Phase,
    /// The latest answer, shown while a newer one loads.
    latest: Option<RowStatus>,
}

/// A status request, and the row's listing it went out under.
#[derive(Clone, Copy)]
struct Ask {
    at: WallTime,
    listed_at: Option<WallTime>,
    rollup: Option<CheckState>,
}

impl Ask {
    fn of(row: &StatusRow, at: WallTime) -> Self {
        Self { at, listed_at: row.listed_at, rollup: row.rollup }
    }

    /// The row's listing answered after this request. With the wall clock set back since (`now`
    /// before the request), any other listing than the request's counts: it answered since, but
    /// the clock stamped it earlier.
    fn is_relisted(self, row: &StatusRow, now: WallTime) -> bool {
        row.listed_at > Some(self.at) || (now < self.at && row.listed_at != self.listed_at)
    }
}

impl Entry {
    /// The row's listing answered after the request `latest` answered: where it shows otherwise,
    /// it wins. (With the clock set back it waits for the next answer, which the relist asks for.)
    fn is_behind(&self, row: &StatusRow) -> bool {
        row.listed_at > Some(self.answered.at)
    }
}

enum Phase {
    Running,
    Done,
    Failed(String),
}

/// One request and the rows it asks for: (storage key, number).
struct Running {
    rows: Vec<(String, u64)>,
    load: Load<Vec<(u64, RowStatus)>>,
}

impl RowStatuses {
    /// What `row`'s checks indicator shows. A rollup listed after the answer's request wins where
    /// it differs from the answer's verdict and from the rollup the answer was asked under.
    pub(crate) fn checks(&self, row: &StatusRow) -> ChecksShown<'_> {
        let rollup = row.rollup;
        if let Plan::NotOffered(reason) = plan(row) {
            return rollup.map_or(ChecksShown::Unknown(reason), ChecksShown::Rollup);
        }
        let entry = self.entries.get(&row.storage_key);
        let is_overruled = |entry: &Entry, status: &RowStatus| {
            entry.is_behind(row)
                && rollup != entry.answered.rollup
                && rollup.is_some_and(|state| status.verdict() != Some(state))
        };
        match entry.map(|entry| (entry, &entry.phase, entry.latest.as_ref())) {
            Some((_, Phase::Failed(message), _)) => ChecksShown::Unknown(message),
            Some((entry, _, Some(status))) if !is_overruled(entry, status) => {
                ChecksShown::Known(status)
            }
            Some((_, Phase::Done, None)) => {
                ChecksShown::Unknown("The platform did not report checks for this pull request.")
            }
            Some(_) | None => rollup.map_or(ChecksShown::Loading, ChecksShown::Rollup),
        }
    }

    /// The reviewers to show: the answer's where it brought votes the listing lacks, else `listed`;
    /// `listed` also where the listing answered after the answer's request with other votes.
    pub(crate) fn reviewers<'a>(
        &'a self,
        row: &StatusRow,
        listed: &'a [Reviewer],
    ) -> &'a [Reviewer] {
        let Some(entry) = self.entries.get(&row.storage_key) else {
            return listed;
        };
        match entry.latest.as_ref().and_then(|status| status.reviewers.as_deref()) {
            Some(answered) if !(entry.is_behind(row) && has_other_votes(listed, answered)) => {
                answered
            }
            Some(_) | None => listed,
        }
    }

    /// The approvals the platform requires of the row, once its answer is in.
    pub(crate) fn required_approvals(&self, row: &StatusRow) -> Option<&Check> {
        self.entries
            .get(&row.storage_key)
            .and_then(|entry| entry.latest.as_ref())
            .and_then(|status| status.required_approvals.as_ref())
    }

    /// A request for `row`'s checks and votes is on its way.
    pub(crate) fn is_running(&self, row: &StatusRow) -> bool {
        self.entries
            .get(&row.storage_key)
            .is_some_and(|entry| matches!(entry.phase, Phase::Running))
    }

    /// A request for `row`'s checks and votes is on its way, but a rate-limit pause on its kind of
    /// request holds it back: it waits, for up to an hour, and goes out on its own after.
    pub(crate) fn is_held(&self, row: &StatusRow, pauses: &Pauses) -> bool {
        self.is_running(row)
            && plan(row).api().is_some_and(|api| pauses.holds(&row.connection_id, api))
    }

    /// Why the last request for `row`'s checks and votes failed.
    pub(crate) fn failure(&self, row: &StatusRow) -> Option<&str> {
        match &self.entries.get(&row.storage_key)?.phase {
            Phase::Failed(message) => Some(message),
            Phase::Running | Phase::Done => None,
        }
    }

    /// Nothing asked for yet, or the listing answered since the last request and the row is not
    /// settled (module doc); never while a request for it runs or while it waits for its card's
    /// listing. `now` is the wall clock.
    fn is_due(&self, row: &StatusRow, now: WallTime) -> bool {
        if row.waits_for_listing {
            return false;
        }
        let Some(entry) = self.entries.get(&row.storage_key) else {
            return true;
        };
        let is_settled = match &entry.phase {
            Phase::Running => return false,
            Phase::Failed(_) => false,
            Phase::Done => {
                let verdict = entry.latest.as_ref().and_then(RowStatus::verdict);
                lists_votes(row.kind)
                    && entry.fingerprint == row.fingerprint
                    && verdict.is_none_or(|verdict| verdict == CheckState::Passed)
            }
        };
        entry.requested.is_relisted(row, now) && !is_settled
    }

    fn start(&mut self, rows: &[&StatusRow], now: WallTime, load: Load<Vec<(u64, RowStatus)>>) {
        for row in rows {
            let earlier = self.entries.remove(&row.storage_key);
            let requested = Ask::of(row, now);
            let answered = earlier.as_ref().map_or(requested, |entry| entry.answered);
            let latest = earlier.and_then(|entry| entry.latest);
            let fingerprint = row.fingerprint;
            let entry = Entry { requested, answered, fingerprint, phase: Phase::Running, latest };
            self.entries.insert(row.storage_key.clone(), entry);
        }
        let rows = rows.iter().map(|row| (row.storage_key.clone(), row.number)).collect();
        self.running.push(Running { rows, load });
    }

    /// Moves finished answers in. Where an answer brought the reviewers (shown instead of the
    /// listing's, see [`Self::reviewers`]), the user's writes on them apply as they do to the
    /// listing's rows: to every answer that arrives, and to all once a write was logged since.
    pub(crate) fn poll(&mut self, writes: &Writes, now: f64) {
        let mut answered = Vec::new();
        let mut index = 0;
        while index < self.running.len() {
            if !self.running[index].load.poll() {
                index += 1;
                continue;
            }
            let Running { rows, load } = self.running.swap_remove(index);
            for (storage_key, number) in rows {
                let Some(entry) = self.entries.get_mut(&storage_key) else {
                    continue;
                };
                match &load {
                    Load::Ready(answers) => {
                        entry.phase = Phase::Done;
                        entry.answered = entry.requested;
                        entry.latest = answers
                            .iter()
                            .find(|(answered, _)| *answered == number)
                            .map(|(_, status)| status.clone());
                        answered.push(storage_key);
                    }
                    Load::Failed(message) => entry.phase = Phase::Failed(message.clone()),
                    Load::Idle | Load::Loading(_) => {}
                }
            }
        }
        let is_behind = self.writes_seen != writes.last();
        self.writes_seen = writes.last();
        for (storage_key, entry) in &mut self.entries {
            if !is_behind && !answered.contains(storage_key) {
                continue;
            }
            let reviewers = entry.latest.as_mut().and_then(|status| status.reviewers.as_mut());
            if let Some(reviewers) = reviewers {
                writes.settle_reviewers(storage_key, reviewers, now);
            }
        }
    }

    /// `row`'s answer as if it had arrived.
    #[cfg(test)]
    pub(super) fn answered_for_test(&mut self, row: &StatusRow, status: RowStatus) {
        self.insert_for_test(row, Phase::Done, Some(status));
    }

    /// `row`'s request as if it had just left.
    #[cfg(test)]
    pub(super) fn running_for_test(&mut self, row: &StatusRow) {
        self.insert_for_test(row, Phase::Running, None);
    }

    /// `row`'s request as if it had failed with `message`.
    #[cfg(test)]
    pub(super) fn failed_for_test(&mut self, row: &StatusRow, message: &str) {
        self.insert_for_test(row, Phase::Failed(message.to_owned()), None);
    }

    /// `row`'s entry in `phase` with the answer `latest`, asked for when its listing answered.
    #[cfg(test)]
    fn insert_for_test(&mut self, row: &StatusRow, phase: Phase, latest: Option<RowStatus>) {
        let asked = Ask::of(row, row.listed_at.unwrap_or(WallTime::from_unix_millis(0)));
        let fingerprint = row.fingerprint;
        let entry = Entry { requested: asked, answered: asked, fingerprint, phase, latest };
        self.entries.insert(row.storage_key.clone(), entry);
    }
}

/// Asks for the checks of the rows on screen that need them, unless the window is not visible (then
/// they wait). Rows of one repository that a platform batches go out in one request.
pub(crate) fn want(statuses: &mut RowStatuses, services: &mut Services, visible: &[StatusRow]) {
    let is_visible = services.background.ctx().input(|input| is_window_visible(input.viewport()));
    if !is_visible {
        return;
    }
    let now = services.wall_now();
    for row in visible {
        if statuses.running.len() >= MAX_RUNNING || !statuses.is_due(row, now) {
            continue;
        }
        let rows: Vec<&StatusRow> = match plan(row) {
            Plan::NotOffered(_) => continue,
            Plan::Single => vec![row],
            Plan::Batch => visible
                .iter()
                .filter(|other| {
                    other.connection_id == row.connection_id
                        && other.repository_key == row.repository_key
                        && (other.storage_key == row.storage_key || statuses.is_due(other, now))
                })
                .fold(Vec::new(), |mut rows, other| {
                    if rows.iter().all(|known: &&StatusRow| known.number != other.number) {
                        rows.push(other);
                    }
                    rows
                }),
        };
        let Some(provider) = services.provider(&row.connection_id) else {
            continue;
        };
        let repository = row.repository_key.clone();
        let numbers: Vec<u64> = rows.iter().map(|row| row.number).collect();
        let mut load = Load::Idle;
        // The rows are on screen: they go before read-ahead and line counts at the host's gate.
        load.start(
            &services.background,
            http::in_class(Class::Visible, async move {
                provider.row_statuses(&repository, &numbers).await
            }),
        );
        statuses.start(&rows, now, load);
    }
}

#[cfg(test)]
#[path = "statuses_tests.rs"]
mod tests;
