//! Bitbucket Cloud provider (bitbucket.org), built on Bitbucket's REST API 2.0
//! (<https://developer.atlassian.com/cloud/bitbucket/rest/intro/>). Bitbucket Data Center has
//! another API and is not covered.
//!
//! What the API offers works through it: pull request lists (`pull_requests/units.rs`), detail with
//! the merge state, opening, editing, declining, the draft state, votes (approve, request changes)
//! and reviewers (`pull_requests/review.rs`), merging with the branch's strategies
//! (`pull_requests/merge.rs`), comments on the pull request and on diff lines with replies,
//! resolving, editing and deleting (`comments.rs`), pipelines with their steps and logs and commit
//! statuses (`pipelines.rs`), the rows' checks and line counts (`pull_requests/statuses.rs`),
//! branches and git (`repositories.rs`).
//!
//! What Bitbucket lacks is refused with [`ProviderError::Unsupported`] and hidden by the
//! [`Capabilities`]: labels, reopening a declined pull request (neither its API nor its pages
//! reopen one), auto-merge, votes beyond approve and request changes, and rerunning part of a
//! pipeline (a whole pipeline runs again). Links to Jira issues have no Bitbucket API, so
//! `linked_items` and `linked_references` keep the trait's defaults.
//!
//! Atlassian documents 1,000 API requests an hour per user for an API token, rolling, answered with
//! 429 above it (<https://support.atlassian.com/bitbucket-cloud/docs/api-request-limits/>); the
//! shared request budget waits out a 429 as for every host (`review_core::http`).

#![forbid(unsafe_code)]

mod client;
mod comments;
mod dto;
mod images;
mod mapping;
mod pipelines;
mod pull_requests;
mod repositories;
pub mod setup;

use async_trait::async_trait;
use review_core::http::image::{Body, Validators};
use review_core::listing::{ListAsk, Listed, UnitAnswer, UnitRequest};
use review_core::provider::CommentActions;
use review_core::{
    AccessProblem, AccessReport, Branch, Capabilities, Connection, DiffStat, DraftToggle,
    GitRemote, Label, LabelSupport, MergeOptions, MergePolicy, MergeStrategy, NewPullRequest,
    NewThread, PipelineJob, PipelineRun, Provider, ProviderError, PullRequestDetail,
    PullRequestEdit, PullRequestRevision, RepositoryInfo, RerunAction, Result, ReviewThread,
    ReviewVote, RowStatus, RunningLogs, ScopeCandidate, ThreadComment, ThreadStatus, UserIdentity,
};
use tokio::io::AsyncWrite;

use crate::client::BitbucketClient;
use crate::pull_requests::{merge, review, statuses, units};

pub struct BitbucketProvider {
    client: BitbucketClient,
    capabilities: Capabilities,
}

impl BitbucketProvider {
    /// `http` is the shared, pooled client (see [`review_core::http::build_client`]); auth goes on each request.
    pub fn new(connection: Connection, http: reqwest::Client) -> Self {
        let capabilities = Capabilities {
            votes: vec![ReviewVote::Approved, ReviewVote::ChangesRequested, ReviewVote::None],
            merge_strategies: vec![
                MergeStrategy::Merge,
                MergeStrategy::Squash,
                MergeStrategy::Rebase,
                MergeStrategy::SemiLinear,
            ],
            labels: LabelSupport::None,
            running_logs: RunningLogs::WhenFinished,
            line_comments: true,
            thread_status: true,
            reviewers: true,
            reopen: false,
            draft_toggle: DraftToggle::Both,
            needs_password: false,
        };
        Self { client: BitbucketClient::new(connection, http), capabilities }
    }
}

#[async_trait]
impl Provider for BitbucketProvider {
    fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }

    async fn current_user(&self) -> Result<UserIdentity> {
        repositories::current_user(&self.client).await
    }

    async fn list_repositories(&self, search: Option<&str>) -> Result<Vec<RepositoryInfo>> {
        repositories::list(&self.client, search).await
    }

    async fn git_remote(&self, repo: &str) -> Result<GitRemote> {
        repositories::git_remote(&self.client, repo)
    }

    async fn branches(&self, repo: &str, search: Option<&str>) -> Result<Vec<Branch>> {
        repositories::branches(&self.client, repo, search).await
    }

    fn list_units(&self, ask: &ListAsk) -> Listed {
        units::list(self.client.has_token(), ask)
    }

    async fn load_units(&self, requests: &[UnitRequest]) -> Vec<UnitAnswer> {
        units::load(&self.client, requests).await
    }

    async fn pull_request(&self, repo: &str, number: u64) -> Result<PullRequestDetail> {
        pull_requests::detail(&self.client, repo, number).await
    }

    async fn create_pull_request(&self, repo: &str, pull_request: &NewPullRequest) -> Result<u64> {
        pull_requests::create(&self.client, repo, pull_request).await
    }

    async fn edit_pull_request(
        &self,
        repo: &str,
        number: u64,
        edit: &PullRequestEdit,
    ) -> Result<()> {
        pull_requests::edit(&self.client, repo, number, edit).await
    }

    async fn diff_stats(&self, repo: &str, numbers: &[u64]) -> Result<Vec<(u64, DiffStat)>> {
        statuses::diff_stats(&self.client, repo, numbers).await
    }

    async fn row_statuses(&self, repo: &str, numbers: &[u64]) -> Result<Vec<(u64, RowStatus)>> {
        statuses::row_statuses(&self.client, repo, numbers).await
    }

    async fn merge_policy(&self, repo: &str, target_branch: &str) -> Result<MergePolicy> {
        let capable = &self.capabilities.merge_strategies;
        merge::merge_policy(&self.client, capable, repo, target_branch).await
    }

    async fn merge(&self, repo: &str, number: u64, options: &MergeOptions) -> Result<()> {
        merge::merge(&self.client, repo, number, options).await
    }

    /// Declines the pull request.
    async fn close(&self, repo: &str, number: u64) -> Result<()> {
        pull_requests::decline(&self.client, repo, number).await
    }

    async fn reopen(&self, _repo: &str, _number: u64) -> Result<()> {
        Err(ProviderError::Unsupported(
            "Bitbucket cannot reopen a declined pull request.".to_owned(),
        ))
    }

    async fn set_draft(&self, repo: &str, number: u64, is_draft: bool) -> Result<()> {
        pull_requests::set_draft(&self.client, repo, number, is_draft).await
    }

    async fn set_vote(
        &self,
        repo: &str,
        number: u64,
        vote: ReviewVote,
        comment: Option<&str>,
    ) -> Result<()> {
        review::set_vote(&self.client, repo, number, vote, comment).await
    }

    async fn add_reviewer(&self, repo: &str, number: u64, user: &str) -> Result<()> {
        review::add_reviewer(&self.client, repo, number, user).await
    }

    async fn remove_reviewer(&self, repo: &str, number: u64, reviewer_id: &str) -> Result<()> {
        review::remove_reviewer(&self.client, repo, number, reviewer_id).await
    }

    async fn threads(&self, repo: &str, number: u64) -> Result<Vec<ReviewThread>> {
        comments::threads(&self.client, repo, number).await
    }

    async fn create_thread(
        &self,
        repo: &str,
        number: u64,
        thread: &NewThread,
    ) -> Result<ReviewThread> {
        comments::create(&self.client, repo, number, thread).await
    }

    async fn reply(
        &self,
        repo: &str,
        number: u64,
        thread_id: &str,
        body: &str,
    ) -> Result<ThreadComment> {
        comments::reply(&self.client, repo, number, thread_id, body).await
    }

    async fn set_thread_status(
        &self,
        repo: &str,
        number: u64,
        thread_id: &str,
        status: ThreadStatus,
    ) -> Result<()> {
        comments::set_status(&self.client, repo, number, thread_id, status).await
    }

    fn comment_actions(&self, thread: &ReviewThread) -> CommentActions {
        comments::actions(thread)
    }

    fn thread_page_suffix(&self, thread: &ReviewThread) -> Option<String> {
        comments::page_suffix(thread)
    }

    async fn edit_comment(
        &self,
        repo: &str,
        number: u64,
        _thread_id: &str,
        comment_id: &str,
        body: &str,
    ) -> Result<ThreadComment> {
        comments::edit(&self.client, repo, number, comment_id, body).await
    }

    async fn delete_comment(
        &self,
        repo: &str,
        number: u64,
        _thread_id: &str,
        comment_id: &str,
    ) -> Result<()> {
        comments::delete(&self.client, repo, number, comment_id).await
    }

    async fn revision(&self, repo: &str, number: u64) -> Result<PullRequestRevision> {
        pull_requests::revision(&self.client, repo, number).await
    }

    /// Bitbucket Cloud pull requests have no labels.
    async fn available_labels(&self, _repo: &str) -> Result<Vec<Label>> {
        Ok(Vec::new())
    }

    async fn set_labels(&self, _repo: &str, _number: u64, _labels: &[String]) -> Result<()> {
        Err(ProviderError::Unsupported("Bitbucket pull requests have no labels.".to_owned()))
    }

    async fn pipeline_runs(&self, repo: &str, number: u64) -> Result<Vec<PipelineRun>> {
        pipelines::runs(&self.client, repo, number).await
    }

    async fn pipeline_jobs(
        &self,
        repo: &str,
        _number: u64,
        run_id: &str,
    ) -> Result<Vec<PipelineJob>> {
        pipelines::jobs(&self.client, repo, run_id).await
    }

    async fn download_log(
        &self,
        repo: &str,
        _number: u64,
        log_id: &str,
        sink: &mut (dyn AsyncWrite + Unpin + Send),
    ) -> Result<()> {
        pipelines::download_log(&self.client, repo, log_id, sink).await
    }

    async fn rerun(
        &self,
        repo: &str,
        _number: u64,
        _run_id: &str,
        action: &RerunAction,
    ) -> Result<()> {
        pipelines::rerun(&self.client, repo, action).await
    }

    async fn fetch_image(
        &self,
        _repo: &str,
        url: &str,
        limit: u64,
        known: &Validators,
    ) -> Result<Body> {
        images::fetch(&self.client, url, limit, known).await
    }

    async fn inspect_access(&self) -> Result<AccessReport> {
        setup::inspect(&self.client).await
    }

    async fn discover_scopes(&self) -> Result<Vec<ScopeCandidate>> {
        setup::discover(&self.client).await
    }

    fn explain_denial(&self, error: &ProviderError) -> Option<AccessProblem> {
        setup::explain(error)
    }
}
