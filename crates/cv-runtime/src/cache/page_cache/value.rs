//! What the page cache keeps, and which kinds have a disk form.

use std::any::Any;
use std::fmt::Debug;
use std::sync::Arc;

use review_core::{PipelineRun, PullRequestDetail, RepositoryInfo, ReviewThread};
use review_git::{ChangedFile, CommitInfo};

/// A value the page cache keeps. Those with a disk form say so; the others stay in memory only.
pub trait PageValue: Any + Clone + Send + Sync + Debug {
    /// The value as stored on disk, `None` for one kept in memory only.
    fn to_cold(&self) -> Option<Vec<u8>> {
        None
    }

    /// The value from its disk form; `None` when it does not decode (another layout).
    fn from_cold(_bytes: &[u8]) -> Option<Self> {
        None
    }
}

/// Details, threads and repositories: the pages a person comes back to, whose host answers take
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
