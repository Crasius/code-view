//! What opening and editing a pull request sends, and the branches a branch picker offers.

use serde::{Deserialize, Serialize};

use super::Timestamp;

/// A branch of a repository as [`crate::Provider::branches`] lists it. `name` is the plain name
/// (`feature/x`), never a ref (`refs/heads/feature/x`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Branch {
    pub name: String,
    /// When the branch's head commit was made, where the platform reports it with the listing.
    pub committed_at: Option<Timestamp>,
    /// The repository's default branch.
    pub is_default: bool,
}

/// A pull request to open with [`crate::Provider::create_pull_request`]. Branches are plain names
/// in the repository the call names; the description is Markdown in the platform's flavour.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewPullRequest {
    pub source_branch: String,
    pub target_branch: String,
    pub title: String,
    pub description: String,
    pub is_draft: bool,
}

/// The parts of an open pull request [`crate::Provider::edit_pull_request`] changes; `None` leaves
/// a part as it is, so one request carries exactly what the user changed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PullRequestEdit {
    /// The title as the user sees it, without a platform's draft marker (GitLab's `Draft:`); the
    /// provider keeps the draft state as it is.
    pub title: Option<String>,
    pub description: Option<String>,
    /// A plain branch name; changing it retargets the pull request.
    pub target_branch: Option<String>,
}

impl PullRequestEdit {
    pub fn is_empty(&self) -> bool {
        self.title.is_none() && self.description.is_none() && self.target_branch.is_none()
    }
}
