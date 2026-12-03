//! Which rows of a listing changed since the user last saw them; the row's left edge says so
//! (`list_rows::edge`). A row counts as changed when an answer of the host shows it new, or with
//! another head, update time, state, draft flag or votes than the rows shown before
//! ([`super::statuses::fingerprint`]). The first rows a listing shows (from the page cache or its
//! first answer) are the baseline and mark nothing, and the user's own writes move the baseline
//! with them, so a vote of theirs never marks its row. A row stays marked until the pointer rests
//! on it or it is opened, or until the host stops listing it. The row the pointer rested on in the
//! last frame is followed, not marked: a change that lands under it (a read-ahead of its own
//! detail, a listing) is never painted as a mark ([`RowChanges::take_rest`]).

use std::collections::{HashMap, HashSet};

use review_core::PullRequestSummary;

use super::statuses::fingerprint;

/// A row of one listing: its repository and number.
pub(crate) type RowKey = (String, u64);

#[derive(Default)]
pub(crate) struct RowChanges {
    /// The fingerprint of every row shown; `None` before the first rows.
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
        Self { shown: rows.map(fingerprints), changed: HashSet::new(), looked_at: None, rest: None }
    }

    /// The rows on screen changed by the user's own writes: the new baseline, nothing marked.
    pub(crate) fn follow(&mut self, rows: &[PullRequestSummary]) {
        self.shown = Some(fingerprints(rows));
    }

    /// An answer of the host: marks the rows it shows new or changed against the rows shown before.
    pub(crate) fn answered(&mut self, rows: &[PullRequestSummary]) {
        let now = fingerprints(rows);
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

fn fingerprints(rows: &[PullRequestSummary]) -> HashMap<RowKey, u64> {
    rows.iter().map(|row| ((row.repository_key.clone(), row.number), fingerprint(row))).collect()
}

#[cfg(test)]
mod tests {
    use review_core::{ReviewVote, Reviewer, UserIdentity};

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
