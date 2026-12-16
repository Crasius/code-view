//! GitBucket's REST v3 answers, only the fields the provider reads. The shapes follow GitBucket's
//! `gitbucket.core.api` case classes (`ApiUser`, `ApiRepository`, `ApiPullRequest`, `ApiComment`,
//! `ApiLabel`, `ApiCommitStatus`, `ApiIssue`, `ApiGroup`) and the answers recorded from 4.48.0.

use serde::Deserialize;
use time::OffsetDateTime;

/// `ApiUser`: `id` is the account id, `login` the user name. GitBucket keeps no profile name in
/// its API, so the login is the only name.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct UserDto {
    pub id: u64,
    pub login: String,
    pub avatar_url: Option<String>,
}

/// `ApiGroup` of `/organizations` and `/users/{login}/orgs`.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct GroupDto {
    pub login: String,
    pub description: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct RepositoryDto {
    pub name: String,
    pub full_name: String,
    pub description: Option<String>,
    pub html_url: String,
    pub default_branch: Option<String>,
    #[serde(default)]
    pub private: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct LabelDto {
    pub name: String,
    /// Hex without `#`.
    pub color: Option<String>,
}

/// `GET /repos/o/r/pulls` rows and `GET /repos/o/r/pulls/{n}`. `mergeable` is always `null` and
/// `id` always 0 on GitBucket, so neither is read.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct PullRequestDto {
    pub number: u64,
    /// `open` or `closed`; a merged pull request is `closed` with `merged`.
    pub state: String,
    pub title: String,
    pub body: Option<String>,
    pub user: UserDto,
    pub html_url: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub updated_at: Option<OffsetDateTime>,
    #[serde(default)]
    pub merged: bool,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub merged_at: Option<OffsetDateTime>,
    #[serde(default)]
    pub labels: Vec<LabelDto>,
    /// GitBucket's stand-in for reviewers (it has none); `assignee` repeats the first.
    #[serde(default)]
    pub assignees: Option<Vec<UserDto>>,
    /// `Option[Boolean]` in GitBucket's model; always sent by 4.48.
    #[serde(default)]
    pub draft: Option<bool>,
    /// `sha` is `commitIdTo`, the source branch's head.
    pub head: CommitRefDto,
    /// `sha` is `commitIdFrom`, the base commit GitBucket diffs against.
    pub base: CommitRefDto,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct CommitRefDto {
    pub sha: String,
    #[serde(rename = "ref")]
    pub name: String,
    pub repo: Option<CommitRepositoryDto>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct CommitRepositoryDto {
    pub name: String,
    pub full_name: String,
}

/// `ApiComment`: a general comment of an issue or pull request.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct CommentDto {
    pub id: u64,
    pub user: UserDto,
    #[serde(default)]
    pub body: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub updated_at: Option<OffsetDateTime>,
}

/// `ApiCommitStatus`.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct CommitStatusDto {
    pub id: u64,
    pub context: String,
    /// `pending`, `success`, `failure` or `error`.
    pub state: String,
    pub description: Option<String>,
    pub target_url: Option<String>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub created_at: Option<OffsetDateTime>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub updated_at: Option<OffsetDateTime>,
}

/// `GET /repos/o/r/commits/{ref}/status`: every status of the commit, newest first.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct CombinedStatusDto {
    #[serde(default)]
    pub statuses: Vec<CommitStatusDto>,
}

/// `GET /repos/o/r/branches` row.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct BranchDto {
    pub name: String,
}

/// `GET /repos/o/r/issues/{n}`; `pull_request` is set when the number is a pull request.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct IssueDto {
    pub title: String,
    pub state: String,
    pub html_url: String,
    pub pull_request: Option<serde_json::Value>,
}
