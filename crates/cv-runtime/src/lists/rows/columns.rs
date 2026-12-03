//! The one rule set that decides what a list shows of a row's status and its listing's copy
//! (`status.rs` holds the status), row by row ([`columns`]):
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

use review_core::{
    Check, CheckState, PullRequestSummary, ReviewVote, Reviewer, RowStatus, WallTime,
};

use super::status::HeldStatus;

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
