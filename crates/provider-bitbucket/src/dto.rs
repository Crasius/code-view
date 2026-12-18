//! Bitbucket's JSON as the provider reads it, shaped after the published schema
//! (<https://api.bitbucket.org/swagger.json>). The schema requires almost nothing, so every field
//! the mapping can do without is optional or defaulted: one odd row never fails a whole list.

use serde::Deserialize;
use time::OffsetDateTime;

/// A paged collection: `values` and, except on the last page, `next` (INTRO, Pagination).
#[derive(Debug, Deserialize)]
pub(crate) struct Page<T> {
    #[serde(default = "Vec::new")]
    pub values: Vec<T>,
    pub next: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct Href {
    pub href: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct Links {
    pub html: Option<Href>,
    pub avatar: Option<Href>,
    pub commit: Option<Href>,
}

/// `account` / `user`: `uuid` names an account everywhere; `nickname` is what people type.
#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct AccountDto {
    pub uuid: Option<String>,
    pub account_id: Option<String>,
    pub display_name: Option<String>,
    pub nickname: Option<String>,
    #[serde(default)]
    pub links: Links,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct ParticipantDto {
    pub user: Option<AccountDto>,
    /// `PARTICIPANT` or `REVIEWER`.
    pub role: Option<String>,
    #[serde(default)]
    pub approved: bool,
    /// `approved`, `changes_requested` or null.
    pub state: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct Text {
    pub raw: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct CommitRef {
    pub hash: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct BranchRef {
    pub name: Option<String>,
    #[serde(default)]
    pub merge_strategies: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct RepositoryRef {
    pub full_name: Option<String>,
    pub name: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct EndpointDto {
    pub branch: Option<BranchRef>,
    pub commit: Option<CommitRef>,
    pub repository: Option<RepositoryRef>,
}

impl EndpointDto {
    pub(crate) fn branch_name(&self) -> String {
        self.branch.as_ref().and_then(|branch| branch.name.clone()).unwrap_or_default()
    }

    pub(crate) fn hash(&self) -> String {
        self.commit.as_ref().and_then(|commit| commit.hash.clone()).unwrap_or_default()
    }

    pub(crate) fn repository_name(&self) -> Option<&str> {
        self.repository.as_ref().and_then(|repository| repository.full_name.as_deref())
    }
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct PullRequestDto {
    pub id: u64,
    #[serde(default)]
    pub title: String,
    /// The description, as Markdown in `raw`.
    pub summary: Option<Text>,
    /// `OPEN`, `MERGED`, `DECLINED` or `SUPERSEDED`.
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub draft: bool,
    pub author: Option<AccountDto>,
    #[serde(default)]
    pub source: EndpointDto,
    #[serde(default)]
    pub destination: EndpointDto,
    #[serde(with = "time::serde::rfc3339")]
    pub created_on: OffsetDateTime,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub updated_on: Option<OffsetDateTime>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub closed_on: Option<OffsetDateTime>,
    #[serde(default)]
    pub comment_count: u64,
    /// Only the detail names them, and a listing that asks `+values.reviewers`.
    #[serde(default)]
    pub reviewers: Vec<AccountDto>,
    #[serde(default)]
    pub participants: Vec<ParticipantDto>,
    #[serde(default)]
    pub links: Links,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct CommentDto {
    pub id: u64,
    pub content: Option<Text>,
    pub user: Option<AccountDto>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_on: OffsetDateTime,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub updated_on: Option<OffsetDateTime>,
    pub parent: Option<ParentRef>,
    pub inline: Option<InlineDto>,
    /// Set on a resolved thread's top comment (`comment_resolution`); only its presence is read.
    pub resolution: Option<serde_json::Value>,
    #[serde(default)]
    pub deleted: bool,
    #[serde(default)]
    pub pending: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct ParentRef {
    pub id: u64,
}

/// `from` counts in the old file, `to` in the new one; a range starts at `start_from`/`start_to`.
#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct InlineDto {
    #[serde(default)]
    pub path: String,
    pub from: Option<u32>,
    pub to: Option<u32>,
    pub start_from: Option<u32>,
    pub start_to: Option<u32>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct RepositoryDto {
    pub full_name: String,
    pub name: Option<String>,
    pub description: Option<String>,
    pub mainbranch: Option<BranchRef>,
    #[serde(default)]
    pub links: Links,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub updated_on: Option<OffsetDateTime>,
}

/// One entry of `GET /user/workspaces` (`workspace_access`).
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct WorkspaceAccessDto {
    pub workspace: Option<WorkspaceDto>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct WorkspaceDto {
    pub slug: Option<String>,
    pub name: Option<String>,
}

/// One entry of `GET /workspaces/{workspace}/members`.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct MemberDto {
    pub user: Option<AccountDto>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct BranchDto {
    pub name: String,
    pub target: Option<BranchTarget>,
    #[serde(default)]
    pub merge_strategies: Vec<String>,
    pub default_merge_strategy: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct BranchTarget {
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub date: Option<OffsetDateTime>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct DiffStatDto {
    #[serde(default)]
    pub lines_added: u64,
    #[serde(default)]
    pub lines_removed: u64,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct CommitStatusDto {
    #[serde(default)]
    pub key: String,
    pub name: Option<String>,
    /// `SUCCESSFUL`, `FAILED`, `INPROGRESS` or `STOPPED`.
    #[serde(default)]
    pub state: String,
    pub url: Option<String>,
    pub description: Option<String>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub created_on: Option<OffsetDateTime>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub updated_on: Option<OffsetDateTime>,
    #[serde(default)]
    pub links: Links,
}

/// A pipeline state or a step state: a `name`, a `result` once completed, a `stage` in progress.
#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct StateDto {
    #[serde(default)]
    pub name: String,
    pub result: Option<Named>,
    pub stage: Option<Named>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct Named {
    #[serde(default)]
    pub name: String,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct PipelineDto {
    pub uuid: String,
    pub build_number: Option<u64>,
    #[serde(default)]
    pub state: StateDto,
    pub target: Option<PipelineTargetDto>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub created_on: Option<OffsetDateTime>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub completed_on: Option<OffsetDateTime>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct PipelineTargetDto {
    pub ref_type: Option<String>,
    pub ref_name: Option<String>,
    pub commit: Option<CommitRef>,
    /// Which pipeline of `bitbucket-pipelines.yml` ran (`default`, `branches` + pattern,
    /// `pull-requests` + pattern, `custom` + name).
    pub selector: Option<SelectorDto>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct SelectorDto {
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub pattern: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct StepDto {
    pub uuid: String,
    /// Not in the published schema of `pipeline_step`; read where the host sends it (assumption
    /// to verify live), else the step is named by its place.
    pub name: Option<String>,
    #[serde(default)]
    pub state: StateDto,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub started_on: Option<OffsetDateTime>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub completed_on: Option<OffsetDateTime>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct MergeabilityDto {
    #[serde(default)]
    pub values: Vec<MergeabilityCheckDto>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct MergeabilityCheckDto {
    #[serde(rename = "type", default)]
    pub kind: String,
    /// `PASSED`, `FAILED`, `PENDING`, `SKIPPED` or `UNKNOWN`.
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub blocking: bool,
}
