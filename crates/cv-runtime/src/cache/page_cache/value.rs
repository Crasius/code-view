//! What the page cache keeps: which kinds have a disk form, and how a list answer asked for before
//! a write or another list's answer lands row by row.

use std::any::Any;
use std::fmt::Debug;
use std::sync::Arc;

use review_core::{
    PipelineRun, PullRequestDetail, PullRequestSummary, RepositoryInfo, ReviewThread,
};
use review_git::{ChangedFile, CommitInfo};

/// A value the page cache keeps. Those with a disk form say so; the others stay in memory only.
pub trait PageValue: Any + Clone + Send + Sync + Debug {
    /// The kind reconciles ([`Self::reconcile`]): while writes or patches changed the held value,
    /// the cache keeps the value as its last answer had it beside it, until a later answer.
    const RECONCILES: bool = false;

    /// The value as stored on disk, `None` for one kept in memory only.
    fn to_cold(&self) -> Option<Vec<u8>> {
        None
    }

    /// The value from its disk form; `None` when it does not decode (another layout).
    fn from_cold(_bytes: &[u8]) -> Option<Self> {
        None
    }

    /// `self`, an answer asked for before writes or other lists' answers changed `answered` (the
    /// held value as its last answer had it) into `held`, with what those changed kept. `None`
    /// (the default): the kind cannot tell, and the answer is dropped.
    fn reconcile(self, _answered: &Self, _held: &Self) -> Option<Self> {
        None
    }
}

/// Overviews, threads and repositories: the pages a person comes back to, whose host answers take
/// a round trip each.
macro_rules! saved_as_json {
    ($($value:ty),* $(,)?) => {$(
        impl PageValue for $value {
            fn to_cold(&self) -> Option<Vec<u8>> {
                serde_json::to_vec(self).ok()
            }

            fn from_cold(bytes: &[u8]) -> Option<Self> {
                serde_json::from_slice(bytes).ok()
            }
        }
    )*};
}

saved_as_json!(PullRequestDetail, Vec<ReviewThread>, Vec<RepositoryInfo>);
impl PageValue for Arc<[PipelineRun]> {}
impl PageValue for Arc<Vec<ChangedFile>> {}
impl PageValue for Vec<CommitInfo> {}
/// The row a pull request was opened from (a list click or the title bar's search), under its
/// `summary` part: the header paints it until the detail is in. Memory only: the detail replaces it
/// within one round trip.
impl PageValue for PullRequestSummary {}

/// A pull request list, saved like the overviews. Its rows reconcile one by one: the answer says
/// which pull requests are in. A row a write or a patch changed keeps the changed copy unless the
/// host says the answer's is newer ([`is_older`]); a row one moved out stays out; every other row
/// is the answer's.
impl PageValue for Vec<PullRequestSummary> {
    const RECONCILES: bool = true;

    fn to_cold(&self) -> Option<Vec<u8>> {
        serde_json::to_vec(self).ok()
    }

    fn from_cold(bytes: &[u8]) -> Option<Self> {
        serde_json::from_slice(bytes).ok()
    }

    fn reconcile(self, answered: &Self, held: &Self) -> Option<Self> {
        let rows = self.into_iter().filter_map(|row| {
            let Some(before) = same_row(answered, &row) else {
                return Some(row);
            };
            match same_row(held, &row) {
                None => None,
                Some(later) if later != before && !is_older(later, &row) => Some(later.clone()),
                Some(_) => Some(row),
            }
        });
        Some(rows.collect())
    }
}

/// The row of `rows` that lists the same pull request as `row`.
fn same_row<'a>(
    rows: &'a [PullRequestSummary],
    row: &PullRequestSummary,
) -> Option<&'a PullRequestSummary> {
    rows.iter()
        .find(|other| other.number == row.number && other.repository_key == row.repository_key)
}

/// The host updated `than` after it answered `row`: both carry an update time, and `row`'s is
/// earlier. Rows without one (Azure DevOps lists) are never older by this rule.
pub fn is_older(row: &PullRequestSummary, than: &PullRequestSummary) -> bool {
    matches!((row.updated_at, than.updated_at), (Some(row), Some(than)) if row < than)
}
