//! What a copy that takes over keeps of the held one, by where it came from (the module doc of
//! `rows.rs` states the rules and why), and the merge guard that decides whether it takes over.

use review_core::listing::{Reports, ReviewerReport};
use review_core::{DiffStat, PullRequestDetail, PullRequestSummary, Reviewer, Timestamp, WallTime};

use super::Guard;

/// Rules 2 to 4 of the module doc: whether `row`, asked for at `asked`, takes over from `held`
/// at `now`, and why not. A held copy asked after `now` was asked before the wall clock was set
/// back: the incoming one is the newer.
pub(super) fn guard(
    row: &PullRequestSummary,
    asked: WallTime,
    held: &PullRequestSummary,
    held_asked: WallTime,
    now: WallTime,
) -> Guard {
    let took = |takes: bool, refused: Guard| if takes { Guard::Took } else { refused };
    match (row.updated_at, held.updated_at) {
        (Some(incoming), Some(kept)) if incoming != kept => took(incoming > kept, Guard::Behind),
        _ => took(is_newer_ask(asked, held_asked, now), Guard::AskedEarlier),
    }
}

/// A copy asked at `asked` is the newer one over one asked at `held_asked`, at `now`: asked as late
/// or later, or the held one was asked after now, before the wall clock was set back. The rule of
/// rule 3 of the module doc, and of a row's status (`Rows::learn_status`).
pub(super) fn is_newer_ask(asked: WallTime, held_asked: WallTime, now: WallTime) -> bool {
    asked >= held_asked || held_asked > now
}

/// A live listing's `row`, whose reviewers were named for `named_for`, over the `held` copy, whose
/// reviewers were named for `held_named_for`, by what its unit `reports` (module doc): what it
/// reports stands, what it does not keeps the held value (the reviewers by [`reviewers_over`], the
/// author of the same account, the checks and line counts unless the row proves another commit),
/// and the commits it does not name stay. Returns the row and the time its reviewers were named
/// for.
pub(super) fn listing_over(
    mut row: PullRequestSummary,
    named_for: Option<Timestamp>,
    held: &PullRequestSummary,
    held_named_for: Option<Timestamp>,
    reports: Reports,
) -> (PullRequestSummary, Option<Timestamp>) {
    let reviewers = std::mem::take(&mut row.reviewers);
    let incoming = (reviewers, named_for, row.updated_at);
    let (reviewers, named_for) =
        reviewers_over(incoming, &held.reviewers, held_named_for, reports.reviewers);
    row.reviewers = reviewers;
    if !reports.author_name && row.author.id == held.author.id {
        row.author.clone_from(&held.author);
    }
    if !is_other_commit(&row, held) {
        if !reports.checks {
            row.checks = row.checks.or(held.checks);
        }
        if !reports.line_counts {
            row.diff_stat = row.diff_stat.or(held.diff_stat);
        }
    }
    if row.head_sha.is_none() {
        row.head_sha.clone_from(&held.head_sha);
    }
    if row.target_sha.is_none() {
        row.target_sha.clone_from(&held.target_sha);
    }
    (row, named_for)
}

/// The reviewers a live listing leaves on its row, with the update time a full reviewer report
/// named them for: they always move together (module doc). `incoming` is the answer's list, the
/// time it was named for and the row's update time; `held` and `held_named_for` are the record's.
fn reviewers_over(
    incoming: (Vec<Reviewer>, Option<Timestamp>, Option<Timestamp>),
    held: &[Reviewer],
    held_named_for: Option<Timestamp>,
    report: ReviewerReport,
) -> (Vec<Reviewer>, Option<Timestamp>) {
    let (reviewers, named_for, updated_at) = incoming;
    let keeps_held = match report {
        // Every reviewer, with or without votes: the answer stands, an empty list included.
        ReviewerReport::WithVotes | ReviewerReport::Asked => false,
        // A full source named the held reviewers for the very state this row names.
        ReviewerReport::Requested => updated_at.is_some() && held_named_for == updated_at,
        ReviewerReport::Unreported => reviewers.is_empty(),
    };
    if keeps_held { (held.to_vec(), held_named_for) } else { (reviewers, named_for) }
}

/// Whether `incoming` proves another commit than `held`, so the held checks and line counts are
/// not its own: both name a head, the heads differ, and the held copy is older (its update time
/// is earlier, or one of the two carries none). The one proof for a listing that reports neither
/// and for a detail (module doc).
pub(super) fn is_other_commit(incoming: &PullRequestSummary, held: &PullRequestSummary) -> bool {
    let is_other_head = matches!(
        (&incoming.head_sha, &held.head_sha),
        (Some(head), Some(held_head)) if head != held_head
    );
    let is_held_older = match (incoming.updated_at, held.updated_at) {
        (Some(incoming), Some(kept)) => kept < incoming,
        _ => true,
    };
    is_other_head && is_held_older
}

/// The held observed copy with what a `detail` owns (module doc): the shared fields
/// ([`take_shared`]) and the commits it names. The checks and line counts go only when the detail
/// proves another commit ([`is_other_commit`]).
pub(super) fn detail_over(
    detail: &PullRequestSummary,
    held: &PullRequestSummary,
) -> PullRequestSummary {
    let is_other_commit = is_other_commit(detail, held);
    let mut row = held.clone();
    take_shared(&mut row, detail);
    if detail.head_sha.is_some() {
        row.head_sha.clone_from(&detail.head_sha);
    }
    if detail.target_sha.is_some() {
        row.target_sha.clone_from(&detail.target_sha);
    }
    if is_other_commit {
        row.checks = None;
        row.diff_stat = DiffStat::default();
    }
    row
}

/// Whether `after` differs from `before` in a field a listing and a detail share ([`take_shared`]):
/// the change a unit file saves when a detail made it. The commits alone save nothing (the module
/// doc of `persist.rs`). One list of the fields: `before` takes `after`'s and is compared.
pub(crate) fn is_shared_moved(before: &PullRequestSummary, after: &PullRequestSummary) -> bool {
    let mut moved = before.clone();
    take_shared(&mut moved, after);
    moved != *before
}

/// The row the table learns from `detail`: its summary as the host answered it, with its head and
/// target commits, without checks, reviewers and line counts. Never the row the lists show (that
/// one carries the user's overlays, which must not become an observation). The table takes only
/// what a detail owns of it and keeps the rest from its own observed copy (module doc of
/// `rows.rs`). The one stripping of a detail, for the page and the read-ahead alike.
pub fn detail_row(detail: &PullRequestDetail) -> PullRequestSummary {
    PullRequestSummary {
        checks: None,
        reviewers: Vec::new(),
        diff_stat: DiffStat::default(),
        head_sha: Some(detail.head_sha.clone()),
        target_sha: Some(detail.target_sha.clone()),
        ..detail.summary.clone()
    }
}

/// Copies from `from` the fields a listing and a detail of every host read alike: state, title,
/// draft flag, update time and target branch. The one list of them: a detail's row takes these
/// over the held copy (module doc), and a pull request page opened over a cached detail paints a
/// newer listed row's.
pub fn take_shared(to: &mut PullRequestSummary, from: &PullRequestSummary) {
    to.state = from.state;
    to.title.clone_from(&from.title);
    to.is_draft = from.is_draft;
    to.updated_at = from.updated_at;
    to.target_branch.clone_from(&from.target_branch);
}
