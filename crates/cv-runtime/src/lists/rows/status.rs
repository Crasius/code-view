//! A row's status: its checks and votes as the app last read them (`Provider::row_statuses`),
//! beside the copy its listings brought, and the one rule set that decides what a list shows of
//! the two ([`columns`]).
//!
//! The status is not part of the row's copy: a status answer never moves the observed or shown
//! copy, so it never marks a row as changed and never makes a row due by itself. It lives in memory
//! only (`persist.rs` saves no status), and it moves the table's own count (`Marks::statuses`),
//! not the store's change count: no view holds a status, so no view rebuilds, the engine does not
//! decide and nothing is saved for it.
//!
//! What a list shows, row by row ([`columns`]):
//!
//! 1. No status held: the listing's rollup and reviewers.
//! 2. The host answered and left the pull request out: "not reported", the listing's reviewers.
//! 3. The checks show the status unless a listing overrules it: one that reported the checks was
//!    sent later than the status's request, its rollup differs from the rollup the request went
//!    out under (a check the rollup counts and the verdict does not, an optional one, leaves the
//!    status standing), and it has a rollup that differs from the status's verdict.
//! 4. The reviewers are the status's where it names them (an empty list included), unless a
//!    listing that reported votes was sent later and its votes differ; elsewhere the listing's.
//! 5. The required approvals are the status's and are never overruled.
//!
//! "Sent later" is the ask time of the row's last takeover that reported the field
//! (`checks_listed`, `votes_listed` on the record), not the arrival of a card's oldest unit: a
//! listing sent before the status that lands after it does not overrule it, nor does a listing
//! that does not report the field (a kept rollup or a kept vote is no newer word). A status asked
//! under another head than its row's is dropped where both name one (`Rows::observe`,
//! `Rows::learn_status`), so a held status never names another head than its row.

use std::sync::Arc;

use review_core::listing::ReviewerReport;
use review_core::{
    Check, CheckState, PullRequestSummary, ReviewVote, Reviewer, RowStatus, WallTime,
};

use super::Source;

/// A row's checks and votes as one request read them, and the row as the request left under.
#[derive(Debug, Clone, PartialEq)]
pub struct StatusPart {
    /// The host's answer; `None`: it answered and left the pull request out.
    pub status: Option<RowStatus>,
    /// The wall time the request left.
    pub asked: WallTime,
    pub under: Under,
}

/// The row as it was when a status request left.
#[derive(Debug, Clone, PartialEq)]
pub struct Under {
    /// The table's head commit when the request began.
    pub head: Option<String>,
    /// The listing's combined checks state on the asking row.
    pub rollup: Option<CheckState>,
    /// The asking card's listing time: a list asks again when its listing answered since.
    pub listed_at: Option<WallTime>,
    /// The asker's mark of the listing's row; the store only keeps it.
    pub mark: u64,
}

/// A row's status as the table holds it, for a list's copy.
#[derive(Debug, Clone, PartialEq)]
pub struct HeldStatus {
    /// The status with the user's writes on its reviewers.
    pub part: Arc<StatusPart>,
    /// The ask time of the row's last takeover that reported the checks.
    pub checks_listed: Option<WallTime>,
    /// The ask time of the row's last takeover that reported votes.
    pub votes_listed: Option<WallTime>,
    /// The earliest expiry of a vote or reviewer write of the user's still laid on the row: once
    /// it passed, the row asks for a status asked after it (`rows/overlays.rs`).
    pub awaits: Option<WallTime>,
}

/// What a status request for a row would leave under: the ask time of the status held and the
/// table's head commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskUnder {
    pub held_asked: Option<WallTime>,
    pub head: Option<String>,
}

/// The record's status: as answered, and as lists show it (the user's writes on its reviewers).
pub(super) struct Status {
    pub(super) answered: Arc<StatusPart>,
    pub(super) shown: Arc<StatusPart>,
    /// The bytes of the answer, weighed by the caller before the lock.
    pub(super) weight: usize,
}

impl Status {
    /// The answer names the row's reviewers (an empty list included).
    pub(super) fn names_reviewers(&self) -> bool {
        self.answered.status.as_ref().is_some_and(|status| status.reviewers.is_some())
    }
}

/// What a row's checks column shows, before the page's own rules (no token, a failed request).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Checks<'a> {
    /// The listing's rollup, where it carries one.
    Listed(Option<CheckState>),
    /// The host answered and left the pull request out.
    Unreported,
    Known(&'a RowStatus),
}

/// What a row shows in its checks and approvals columns (module doc).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Columns<'a> {
    pub checks: Checks<'a>,
    pub reviewers: &'a [Reviewer],
    pub required_approvals: Option<&'a Check>,
    /// The listing overrules the status in the checks or the votes: the row asks again.
    pub is_overruled: bool,
}

/// What `row` shows with the status `held` (module doc, rules 1 to 5).
pub fn columns<'a>(row: &'a PullRequestSummary, held: Option<&'a HeldStatus>) -> Columns<'a> {
    let rollup = row.checks.map(CheckState::from);
    let listed = Columns {
        checks: Checks::Listed(rollup),
        reviewers: &row.reviewers,
        required_approvals: None,
        is_overruled: false,
    };
    let Some(held) = held else {
        return listed;
    };
    let part = &*held.part;
    let Some(status) = &part.status else {
        return Columns { checks: Checks::Unreported, ..listed };
    };
    let is_later = |listed: Option<WallTime>| listed.is_some_and(|at| at > part.asked);
    let are_checks_overruled = is_later(held.checks_listed)
        && rollup != part.under.rollup
        && rollup.is_some_and(|state| status.verdict() != Some(state));
    let (reviewers, are_votes_overruled) = match status.reviewers.as_deref() {
        Some(answered)
            if is_later(held.votes_listed) && has_other_votes(&row.reviewers, answered) =>
        {
            (row.reviewers.as_slice(), true)
        }
        Some(answered) => (answered, false),
        None => (row.reviewers.as_slice(), false),
    };
    let checks = if are_checks_overruled { Checks::Listed(rollup) } else { Checks::Known(status) };
    Columns {
        checks,
        reviewers,
        required_approvals: status.required_approvals.as_ref(),
        is_overruled: are_checks_overruled || are_votes_overruled,
    }
}

/// The listed reviewers carry a vote (GitLab's name only who is asked) that `answered` lacks.
fn has_other_votes(listed: &[Reviewer], answered: &[Reviewer]) -> bool {
    fn vote(reviewer: &Reviewer) -> (&str, ReviewVote) {
        (reviewer.identity.id.as_str(), reviewer.vote)
    }
    listed.iter().any(|reviewer| reviewer.vote != ReviewVote::None)
        && listed.iter().map(vote).ne(answered.iter().map(vote))
}

/// Whether a copy from `source` that takes over reports the checks and the votes: it then moves
/// the record's `checks_listed` and `votes_listed`. A saved copy stands whole, as old as its ask;
/// a detail keeps the listings' checks and reviewers (module doc of `rows.rs`).
pub(super) fn listed_parts(source: Source) -> (bool, bool) {
    match source {
        Source::Listing(reports) => {
            (reports.checks, reports.reviewers == ReviewerReport::WithVotes)
        }
        Source::Saved => (true, true),
        Source::Detail(_) => (false, false),
    }
}

/// Both name a head, and the heads differ.
pub(super) fn is_other_head(status: Option<&str>, row: Option<&str>) -> bool {
    matches!((status, row), (Some(status), Some(row)) if status != row)
}

/// `answered` with `reviewers` in place of its own; the same `Arc` when they are its own.
pub(super) fn with_reviewers(
    answered: &Arc<StatusPart>,
    reviewers: Vec<Reviewer>,
) -> Arc<StatusPart> {
    let held = answered.status.as_ref().and_then(|status| status.reviewers.as_ref());
    if held == Some(&reviewers) {
        return Arc::clone(answered);
    }
    let mut part = StatusPart::clone(answered);
    if let Some(status) = &mut part.status {
        status.reviewers = Some(reviewers);
    }
    Arc::new(part)
}
