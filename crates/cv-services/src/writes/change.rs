//! A write's change with "me" resolved, and how it applies to a detail, a list row, its reviewers
//! and its threads (module doc of [`super`]).

use cv_runtime::lists::WrittenPart;
use review_core::{
    AutoComplete, Label, PullRequestDetail, PullRequestEdit, PullRequestState, PullRequestSummary,
    ReviewThread, ReviewVote, Reviewer, ThreadStatus, UserIdentity,
};

use super::{Added, Effect};
use crate::self_review;

/// What applying a change to an answer did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Outcome {
    Changed,
    /// The answer shows it already.
    Shown,
    /// The answer has nothing the change touches.
    Unrelated,
}

/// A change with "me" resolved.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Change {
    State(PullRequestState),
    Draft(bool),
    Vote { me: UserIdentity, vote: ReviewVote },
    ReviewerAdded { who: UserIdentity, is_typed: bool },
    ReviewerRemoved(String),
    Labels(Vec<Label>),
    ThreadStatus { thread_id: String, status: ThreadStatus },
    AutoComplete(Option<AutoComplete>),
    Edited(PullRequestEdit),
}

impl Change {
    pub(super) fn of(effect: Effect, me: Option<UserIdentity>) -> Option<Self> {
        let change = match effect {
            Effect::State(state) => Change::State(state),
            Effect::Draft(is_draft) => Change::Draft(is_draft),
            Effect::Vote(vote) => Change::Vote { me: me?, vote },
            Effect::ReviewerAdded(Added::Me) => Change::ReviewerAdded { who: me?, is_typed: false },
            Effect::ReviewerAdded(Added::Named(name)) => Change::ReviewerAdded {
                who: UserIdentity {
                    id: String::new(),
                    display_name: name.clone(),
                    login: Some(name),
                    avatar_url: None,
                },
                is_typed: true,
            },
            Effect::ReviewerRemoved(id) => Change::ReviewerRemoved(id),
            Effect::Labels(labels) => Change::Labels(labels),
            Effect::ThreadStatus { thread_id, status } => {
                Change::ThreadStatus { thread_id, status }
            }
            Effect::AutoComplete(auto_complete) => {
                Change::AutoComplete(auto_complete.map(|auto_complete| AutoComplete {
                    set_by: auto_complete.set_by.or(me),
                    ..auto_complete
                }))
            }
            Effect::Edited(edit) => Change::Edited(edit),
        };
        Some(change)
    }

    /// Whether `newer` sets what this change set, so it takes its place.
    pub(super) fn replaces(&self, newer: &Change) -> bool {
        let same_person = |a: &UserIdentity, b: &UserIdentity| self_review::is_same_person(a, b);
        match (self, newer) {
            (Change::State(_), Change::State(_))
            | (Change::Draft(_), Change::Draft(_))
            | (Change::Vote { .. }, Change::Vote { .. })
            | (Change::Labels(_), Change::Labels(_))
            | (Change::AutoComplete(_), Change::AutoComplete(_)) => true,
            // A later edit takes the place of an earlier one only where it sets every part the
            // earlier one set; otherwise both stay, each settling its own parts.
            (Change::Edited(older), Change::Edited(newer)) => {
                (older.title.is_none() || newer.title.is_some())
                    && (older.description.is_none() || newer.description.is_some())
                    && (older.target_branch.is_none() || newer.target_branch.is_some())
            }
            (Change::ReviewerAdded { who, .. }, Change::ReviewerRemoved(id))
            | (Change::ReviewerRemoved(id), Change::ReviewerAdded { who, .. }) => who.id == *id,
            (Change::ReviewerAdded { who, .. }, Change::ReviewerAdded { who: newer, .. }) => {
                same_person(newer, who)
            }
            (Change::ReviewerRemoved(id), Change::ReviewerRemoved(newer)) => id == newer,
            (
                Change::ThreadStatus { thread_id, .. },
                Change::ThreadStatus { thread_id: newer, .. },
            ) => thread_id == newer,
            _ => false,
        }
    }

    /// What of a list row the change writes, so the lists know which answers can show it
    /// (`cv_runtime::lists`, `rows/overlays.rs`). A thread's status and the auto-complete change
    /// nothing on a row and count as the row.
    pub(super) fn part(&self) -> WrittenPart {
        match self {
            Change::Vote { .. } => WrittenPart::Vote,
            Change::ReviewerAdded { .. } | Change::ReviewerRemoved(_) => WrittenPart::Reviewers,
            Change::State(_)
            | Change::Draft(_)
            | Change::Labels(_)
            | Change::ThreadStatus { .. }
            | Change::AutoComplete(_)
            | Change::Edited(_) => WrittenPart::Row,
        }
    }

    pub(super) fn apply_summary(&self, summary: &mut PullRequestSummary) -> Outcome {
        match self {
            Change::State(state) => set(&mut summary.state, *state),
            Change::Draft(is_draft) => set(&mut summary.is_draft, *is_draft),
            Change::Labels(labels) => {
                if label_names(&summary.labels) == label_names(labels) {
                    return Outcome::Shown;
                }
                summary.labels.clone_from(labels);
                Outcome::Changed
            }
            Change::Vote { .. } | Change::ReviewerAdded { .. } | Change::ReviewerRemoved(_) => {
                self.apply_reviewers(&mut summary.reviewers)
            }
            Change::Edited(edit) => {
                let title = edit.title.as_ref().map(|title| set(&mut summary.title, title.clone()));
                let target = edit
                    .target_branch
                    .as_ref()
                    .map(|target| set(&mut summary.target_branch, target.clone()));
                combine([title, target])
            }
            Change::ThreadStatus { .. } | Change::AutoComplete(_) => Outcome::Unrelated,
        }
    }

    /// [`Self::apply_summary`] for a detail, which also shows the auto-complete. An auto-complete
    /// the host shows counts as shown whoever it names: the host knows who set it.
    pub(super) fn apply_detail(&self, detail: &mut PullRequestDetail) -> Outcome {
        if let Change::Edited(edit) = self {
            let summary = self.apply_summary(&mut detail.summary);
            let description = edit
                .description
                .as_ref()
                .map(|description| set(&mut detail.description, description.clone()));
            return combine([Some(summary), description]);
        }
        let Change::AutoComplete(auto_complete) = self else {
            return self.apply_summary(&mut detail.summary);
        };
        let is_shown = match (&detail.auto_complete, auto_complete) {
            (Some(shown), Some(written)) => shown.strategy == written.strategy,
            (shown, written) => shown.is_none() && written.is_none(),
        };
        if is_shown {
            return Outcome::Shown;
        }
        detail.auto_complete.clone_from(auto_complete);
        Outcome::Changed
    }

    pub(super) fn apply_reviewers(&self, reviewers: &mut Vec<Reviewer>) -> Outcome {
        let position = |who: &UserIdentity, reviewers: &[Reviewer]| {
            reviewers.iter().position(|reviewer| {
                !reviewer.is_group && self_review::is_same_person(&reviewer.identity, who)
            })
        };
        match self {
            Change::Vote { me, vote } => match position(me, reviewers) {
                Some(index) => set(&mut reviewers[index].vote, *vote),
                // Voting makes the user a reviewer; a reset of a vote never cast changes nothing.
                None if *vote == ReviewVote::None => Outcome::Shown,
                None => {
                    reviewers.push(reviewer(me, *vote));
                    Outcome::Changed
                }
            },
            Change::ReviewerAdded { who, .. } => {
                if position(who, reviewers).is_some() {
                    return Outcome::Shown;
                }
                reviewers.push(reviewer(who, ReviewVote::None));
                Outcome::Changed
            }
            Change::ReviewerRemoved(id) => {
                let count = reviewers.len();
                reviewers.retain(|reviewer| reviewer.identity.id != *id);
                if reviewers.len() == count { Outcome::Shown } else { Outcome::Changed }
            }
            Change::State(_)
            | Change::Draft(_)
            | Change::Labels(_)
            | Change::ThreadStatus { .. }
            | Change::AutoComplete(_)
            | Change::Edited(_) => Outcome::Unrelated,
        }
    }

    pub(super) fn apply_threads(&self, threads: &mut [ReviewThread]) -> Outcome {
        let Change::ThreadStatus { thread_id, status } = self else {
            return Outcome::Unrelated;
        };
        threads
            .iter_mut()
            .find(|thread| thread.id == *thread_id)
            .map_or(Outcome::Unrelated, |thread| set(&mut thread.status, *status))
    }
}

fn set<T: PartialEq>(field: &mut T, value: T) -> Outcome {
    if *field == value {
        return Outcome::Shown;
    }
    *field = value;
    Outcome::Changed
}

/// One outcome for the parts of an answer a change set: changed when one part changed, shown when
/// every part it touches showed already, unrelated when it touched none.
fn combine<const N: usize>(parts: [Option<Outcome>; N]) -> Outcome {
    let parts = parts.into_iter().flatten().filter(|part| *part != Outcome::Unrelated);
    parts.fold(Outcome::Unrelated, |all, part| match (all, part) {
        (Outcome::Changed, _) | (_, Outcome::Changed) => Outcome::Changed,
        _ => Outcome::Shown,
    })
}

/// The names of `labels`, sorted: the platforms keep labels in an order of their own.
fn label_names(labels: &[Label]) -> Vec<&str> {
    let mut names: Vec<&str> = labels.iter().map(|label| label.name.as_str()).collect();
    names.sort_unstable();
    names
}

fn reviewer(identity: &UserIdentity, vote: ReviewVote) -> Reviewer {
    Reviewer { identity: identity.clone(), vote, is_required: false, is_group: false }
}
