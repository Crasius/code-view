//! Which rows of a listing changed since the user last saw them; the row's left edge says so
//! (`list_rows::edge`). A row counts as changed when an answer of the host shows it new, or in
//! another state of the host's than the rows shown before ([`host_state`]): where the row carries
//! an update time, that time, its state and its draft flag; where it carries none (Azure DevOps),
//! its head, state, draft flag and each reviewer's vote. One change of the host is marked once,
//! whichever answer shows it first: the copies that follow at the same update time differ only in
//! what each kind of answer reports (checks, votes, a head a detail or a REST answer adds), and the
//! checks have their own indicator. Two limits follow: an Azure DevOps row whose listing names no
//! source commit is marked once when a detail first names it, and two changes within one second of
//! GitHub's clock share an update time and are marked once. The first rows a listing shows (from
//! the page cache or its first answer) are the baseline and mark nothing, and the user's own
//! writes move the baseline with them, so a vote of theirs never marks its row. A row stays marked
//! until the pointer rests on it or it is opened, or until the host stops listing it. The row the
//! pointer rested on in the last frame is followed, not marked: a change that lands under it (a
//! read-ahead of its own detail, a listing) is never painted as a mark ([`RowChanges::take_rest`]).

use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};

use review_core::PullRequestSummary;

/// A row of one listing: its repository and number.
pub(crate) type RowKey = (String, u64);

#[derive(Default)]
pub(crate) struct RowChanges {
    /// The host state of every row shown; `None` before the first rows.
    shown: Option<HashMap<RowKey, u64>>,
    changed: HashSet<RowKey>,
    /// The lists' change count at the last look for the page's reads ([`Self::seen_on_page`]);
    /// `None` when a mark came since.
    looked_at: Option<u64>,
    /// The row the user saw last ([`Self::seen`]), until the next sync takes it.
    rest: Option<RowKey>,
}

impl RowChanges {
    /// `rows`, if any, are the baseline.
    pub(crate) fn new(rows: Option<&[PullRequestSummary]>) -> Self {
        Self { shown: rows.map(host_states), changed: HashSet::new(), looked_at: None, rest: None }
    }

    /// The rows on screen changed by the user's own writes: the new baseline, nothing marked.
    pub(crate) fn follow(&mut self, rows: &[PullRequestSummary]) {
        self.shown = Some(host_states(rows));
    }

    /// An answer of the host: marks the rows it shows new or changed against the rows shown before.
    pub(crate) fn answered(&mut self, rows: &[PullRequestSummary]) {
        let now = host_states(rows);
        if let Some(before) = &self.shown {
            let changed = now.iter().filter(|(key, print)| before.get(*key) != Some(*print));
            let count = self.changed.len();
            self.changed.extend(changed.map(|(key, _)| key.clone()));
            if self.changed.len() != count {
                self.looked_at = None;
            }
        }
        self.changed.retain(|key| now.contains_key(key));
        self.shown = Some(now);
    }

    pub(crate) fn is_changed(&self, repository_key: &str, number: u64) -> bool {
        // Few rows are marked at a time, so a scan beats building a key per painted row.
        self.changed
            .iter()
            .any(|(repository, marked)| *marked == number && repository == repository_key)
    }

    /// The user saw the row (the pointer rests on it, or it was opened): it is no longer marked,
    /// and the next sync follows a change of it ([`Self::take_rest`]).
    pub(crate) fn seen(&mut self, repository_key: &str, number: u64) {
        self.unmark(repository_key, number);
        self.rest = Some((repository_key.to_owned(), number));
    }

    /// The row is no longer marked.
    pub(crate) fn unmark(&mut self, repository_key: &str, number: u64) {
        self.changed
            .retain(|(repository, marked)| *marked != number || repository != repository_key);
    }

    /// The row the user saw since the last sync, taken once: the sync follows it (module doc).
    pub(crate) fn take_rest(&mut self) -> Option<RowKey> {
        self.rest.take()
    }

    /// The user saw the marked rows `is_seen` names (repository, number) on the pull request page:
    /// they are no longer marked. `count` is the lists' change count; what the page read can only
    /// differ when it moved, so the marks are looked up only when there are any and the count moved
    /// or a mark came since the last look: a card synced every frame pays nothing while the lists
    /// stand still.
    pub(crate) fn seen_on_page(&mut self, count: u64, is_seen: impl Fn(&str, u64) -> bool) {
        if self.changed.is_empty() || self.looked_at == Some(count) {
            return;
        }
        self.looked_at = Some(count);
        self.changed.retain(|(repository, marked)| !is_seen(repository, *marked));
    }
}

fn host_states(rows: &[PullRequestSummary]) -> HashMap<RowKey, u64> {
    rows.iter().map(|row| ((row.repository_key.clone(), row.number), host_state(row))).collect()
}

/// What of `row` only a change on the host moves, as one number (module doc): its state and draft
/// flag, and its update time, or, for a row without one, its head and each reviewer's vote.
fn host_state(row: &PullRequestSummary) -> u64 {
    let mut hasher = DefaultHasher::new();
    row.state.hash(&mut hasher);
    row.is_draft.hash(&mut hasher);
    if let Some(updated_at) = row.updated_at {
        updated_at.hash(&mut hasher);
    } else {
        row.head_sha.hash(&mut hasher);
        for reviewer in &row.reviewers {
            reviewer.identity.id.hash(&mut hasher);
            reviewer.vote.hash(&mut hasher);
        }
    }
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use review_core::{PullRequestSummary, ReviewVote, Reviewer, UserIdentity};

    use super::RowChanges;
    use crate::pull_request_list::list_rows::tests::row;

    #[test]
    fn rows_the_host_shows_new_or_changed_stay_marked_until_seen() {
        let mut changes = RowChanges::new(Some(&[row(1), row(2), row(3)]));
        assert!(!changes.is_changed("group/app", 1), "the cached rows are the baseline");
        let pushed = review_core::PullRequestSummary { head_sha: Some("pushed".into()), ..row(2) };
        changes.answered(&[row(1), pushed.clone(), row(3), row(4)]);
        assert!(!changes.is_changed("group/app", 1), "unchanged");
        assert!(changes.is_changed("group/app", 2), "a push");
        assert!(changes.is_changed("group/app", 4), "new in the list");

        changes.seen("group/app", 2);
        assert!(!changes.is_changed("group/app", 2), "the pointer rested on it");
        changes.answered(&[row(1), pushed.clone(), row(3)]);
        assert!(!changes.is_changed("group/app", 4), "the host no longer lists it");
        assert!(!changes.is_changed("group/app", 2), "seen and unchanged since");

        // The user's own vote moves the baseline, so the host's answer showing it marks nothing.
        let me = Reviewer {
            identity: UserIdentity { id: "me".into(), ..UserIdentity::default() },
            vote: ReviewVote::Approved,
            is_required: false,
            is_group: false,
        };
        let voted = review_core::PullRequestSummary { reviewers: vec![me], ..row(1) };
        changes.follow(&[voted.clone(), pushed.clone(), row(3)]);
        changes.answered(&[voted, pushed, row(3)]);
        assert!(!changes.is_changed("group/app", 1), "the user's own vote");
    }

    /// Row `number` with the update time `seconds` after its creation.
    fn updated(number: u64, seconds: u64) -> PullRequestSummary {
        let row = row(number);
        let updated_at = Some(row.created_at + std::time::Duration::from_secs(seconds));
        PullRequestSummary { updated_at, ..row }
    }

    fn approved_by(id: &str) -> Reviewer {
        Reviewer {
            identity: UserIdentity { id: id.into(), ..UserIdentity::default() },
            vote: ReviewVote::Approved,
            is_required: false,
            is_group: false,
        }
    }

    /// A vote moved the update time. One listing answers the new time without the votes, checks or
    /// head (a REST answer), the next at the same time with all of them (the full search): one
    /// change of the host, marked once.
    #[test]
    fn a_change_two_listings_answer_in_turn_is_marked_once() {
        let mut changes = RowChanges::new(Some(&[updated(1, 0)]));
        let rest = PullRequestSummary { head_sha: None, ..updated(1, 60) };
        changes.answered(std::slice::from_ref(&rest));
        assert!(changes.is_changed("group/app", 1), "the vote moved the update time");
        changes.seen("group/app", 1);

        let full = PullRequestSummary {
            reviewers: vec![approved_by("ada")],
            checks: Some(review_core::RunStatus::Succeeded),
            ..updated(1, 60)
        };
        changes.answered(&[full]);
        assert!(
            !changes.is_changed("group/app", 1),
            "the same change, as the full search shows it"
        );
    }

    /// Two changes of the host, the first seen before the second came: each is marked.
    #[test]
    fn two_changes_of_the_host_are_marked_twice() {
        let mut changes = RowChanges::new(Some(&[updated(1, 0)]));
        changes.answered(&[updated(1, 60)]);
        assert!(changes.is_changed("group/app", 1), "the first change");
        changes.seen("group/app", 1);
        changes.answered(&[updated(1, 60)]);
        assert!(!changes.is_changed("group/app", 1), "seen and unchanged since");
        changes.answered(&[updated(1, 120)]);
        assert!(changes.is_changed("group/app", 1), "the second change");
    }

    /// A row without an update time (Azure DevOps) is marked by its head and its votes.
    #[test]
    fn a_row_without_an_update_time_is_marked_by_its_head_and_votes() {
        let mut changes = RowChanges::new(Some(&[row(1), row(2)]));
        let pushed = PullRequestSummary { head_sha: Some("pushed".into()), ..row(1) };
        let voted = PullRequestSummary { reviewers: vec![approved_by("ada")], ..row(2) };
        changes.answered(&[pushed, voted]);
        assert!(changes.is_changed("group/app", 1), "a push");
        assert!(changes.is_changed("group/app", 2), "a vote");
    }

    /// Regression (review of prl-row-status round b, entry 8): on a row without an update time a
    /// check that finished moves nothing else; it marks nothing.
    #[test]
    fn a_finished_check_alone_does_not_mark_a_row_without_an_update_time() {
        let mut changes = RowChanges::new(Some(&[row(1)]));
        let failed = PullRequestSummary { checks: Some(review_core::RunStatus::Failed), ..row(1) };
        changes.answered(&[failed]);
        assert!(!changes.is_changed("group/app", 1), "a finished check alone");
    }

    /// Regression (review of prl-row-status round b, entry 8): a reviewer already on a row without
    /// an update time votes: marked. Another reviewer at the same vote: marked too.
    #[test]
    fn a_vote_or_another_reviewer_marks_a_row_without_an_update_time() {
        let asked = Reviewer { vote: ReviewVote::None, ..approved_by("ada") };
        let listed = PullRequestSummary { reviewers: vec![asked], ..row(1) };
        let swapped = PullRequestSummary { reviewers: vec![approved_by("ada")], ..row(2) };
        let mut changes = RowChanges::new(Some(&[listed.clone(), swapped.clone()]));
        let voted = PullRequestSummary { reviewers: vec![approved_by("ada")], ..listed };
        let other = PullRequestSummary { reviewers: vec![approved_by("bob")], ..swapped };
        changes.answered(&[voted, other]);
        assert!(changes.is_changed("group/app", 1), "a vote of a reviewer on the row");
        assert!(changes.is_changed("group/app", 2), "another reviewer at the same vote");
    }

    #[test]
    fn the_first_answer_without_cached_rows_marks_nothing() {
        let mut changes = RowChanges::new(None);
        changes.answered(&[row(1), row(2)]);
        assert!(!changes.is_changed("group/app", 1) && !changes.is_changed("group/app", 2));
    }

    /// Regression (prl-feeds fix round 2, review should-fix 4): the page's reads were looked up for
    /// every marked row in every sync of every card. They are looked up only when the lists'
    /// change count moved or a mark came since the last look.
    #[test]
    fn the_pages_reads_are_looked_up_only_when_the_lists_changed() {
        let looks = std::cell::Cell::new(0);
        let unseen = |_: &str, _: u64| {
            looks.set(looks.get() + 1);
            false
        };
        let mut changes = RowChanges::new(Some(&[row(1)]));
        changes.seen_on_page(1, unseen);
        assert_eq!(looks.get(), 0, "no marks, no look");

        let pushed = review_core::PullRequestSummary { head_sha: Some("pushed".into()), ..row(1) };
        changes.answered(std::slice::from_ref(&pushed));
        changes.seen_on_page(1, unseen);
        changes.seen_on_page(1, unseen);
        assert_eq!(looks.get(), 1, "one look while the count stands still");
        changes.seen_on_page(2, unseen);
        assert_eq!(looks.get(), 2, "the lists changed");

        changes.answered(&[pushed, row(2)]);
        changes.seen_on_page(2, |_, _| true);
        assert!(!changes.is_changed("group/app", 1), "a new mark looks again at the same count");
        assert!(!changes.is_changed("group/app", 2));
    }
}
