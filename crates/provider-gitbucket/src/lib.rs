//! GitBucket provider (self-hosted only), built on GitBucket's GitHub-shaped REST API v3. We support
//! GitBucket 4.48.0 and later; the access check warns of an older server, never blocks it
//! (`setup::server_warning`).
//!
//! What the API offers works through it: pull request lists, detail, opening, editing, merging
//! (merge commit, squash, rebase), closing and reopening, general comments with edit and delete,
//! labels, commit statuses as checks, linked issues and pull requests, branches and git. Where the
//! API has no endpoint, GitBucket's own web pages and forms do it, with a web session the
//! connection's password signs in (`web/`): comments on diff lines with replies, edit and delete
//! (`line_comments.rs`), the merge state before a merge and marking a draft ready
//! (`pull_requests/web.rs`), adding and removing assignees (`pull_requests/assignees.rs`).
//! GitBucket has no reviews: its assignees are the reviewers, without votes, read through the API
//! with or without a password, and the app names them assignees
//! (`ProviderKind::reviewers_are_assignees`). Without a password the [`Capabilities`] keep those
//! writes off (`needs_password`, which the line comments, the draft, the merge state and the
//! assignees, read only then, point to); line comments of a public repository still show. What
//! neither offers is refused with [`ProviderError::Unsupported`] and hidden: votes, resolving,
//! marking a pull request a draft after opening, auto-merge, CI jobs and logs. Its commit statuses
//! are the only checks, so the app calls the tab "Checks" (`ProviderKind::has_pipelines`).
//!
//! Not overridden on purpose: `revision` keeps the trait's detail plus threads (the API's detail
//! and comments, the merge guide and the conversation page, about 0.15 s each on a local 4.48.0:
//! no cheaper request names comments, line comments and the merge state);
//! `merge_policy` reports every strategy as not reported, since GitBucket's API names no
//! repository merge options; `diff_stats` reports nothing: the API names no line counts, and the
//! web's whole patch (`/{o}/{r}/patch/{base}...{head}`, measured on 4.48.0) counts a renamed file
//! as deleted and added (+105 −110 where git's rename detection and the Files tab count +7 −12)
//! and costs the whole diff (7.6 MB, 0.8-1.5 s for 40,000 changed lines), so the lines come from
//! git (`cv_services::diff_stats`).
//!
//! Images (`images.rs`): repository files load through the API with the token; attachments and
//! avatars, which GitBucket serves to a browser session only, through a sign-in with the
//! connection's optional password (`web/session.rs`).
//!
//! Sign-in (`setup.rs`, `web/mod.rs`): besides a pasted token, a token made with username and
//! password on GitBucket's own pages, which GitBucket's API cannot make.

#![forbid(unsafe_code)]

mod client;
mod comments;
mod dto;
mod images;
mod labels;
mod line_comments;
mod linked;
mod mapping;
mod pull_requests;
mod repo_key;
mod repositories;
pub mod setup;
mod statuses;
mod web;

use async_trait::async_trait;
use review_core::http::image::{Body, Validators};
use review_core::listing::{ListAsk, Listed, UnitAnswer, UnitRequest};
use review_core::provider::CommentActions;
use review_core::{
    AccessProblem, AccessReport, Branch, Capabilities, Connection, DraftToggle, GitRemote, ItemRef,
    Label, LinkedItem, MergeOptions, MergeStrategy, NewPullRequest, NewThread, PipelineJob,
    PipelineRun, Provider, ProviderError, PullRequestDetail, PullRequestEdit, RepositoryInfo,
    Result, ReviewThread, ReviewVote, RowStatus, RunningLogs, ScopeCandidate, ServerWarning,
    SignInFailure, ThreadComment, ThreadStatus, UserIdentity,
};
use tokio::io::AsyncWrite;

use crate::client::GitBucketClient;
use crate::pull_requests::{assignees, merge, units};

pub struct GitBucketProvider {
    client: GitBucketClient,
    capabilities: Capabilities,
}

impl GitBucketProvider {
    /// `http` is the shared, pooled client (see [`review_core::http::build_client`]); auth goes on each request.
    pub fn new(connection: Connection, http: reqwest::Client) -> Self {
        let client = GitBucketClient::new(connection, http);
        let can_use_web = line_comments::can_use_web(&client);
        let has_token = client.has_token();
        let has_web_session = can_use_web && client.connection().password().is_some();
        let capabilities = Capabilities {
            votes: Vec::new(),
            merge_strategies: vec![
                MergeStrategy::Merge,
                MergeStrategy::Squash,
                MergeStrategy::Rebase,
            ],
            labels: review_core::LabelSupport::Catalog,
            // No logs at all; the value only matters for platforms that serve them.
            running_logs: RunningLogs::WhenFinished,
            line_comments: has_web_session,
            thread_status: false,
            reviewers: has_web_session,
            reopen: true,
            draft_toggle: if has_web_session {
                DraftToggle::PublishOnly
            } else {
                DraftToggle::None
            },
            needs_password: has_token && can_use_web && !has_web_session,
        };
        Self { client, capabilities }
    }
}

fn unsupported<T>(what: &str) -> Result<T> {
    Err(ProviderError::Unsupported(what.to_owned()))
}

#[async_trait]
impl Provider for GitBucketProvider {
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
        repositories::git_remote(&self.client, repo).await
    }

    async fn branches(&self, repo: &str, search: Option<&str>) -> Result<Vec<Branch>> {
        repositories::branches(&self.client, repo, search).await
    }

    fn list_units(&self, ask: &ListAsk) -> Listed {
        units::list(ask)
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

    async fn row_statuses(&self, repo: &str, numbers: &[u64]) -> Result<Vec<(u64, RowStatus)>> {
        statuses::row_statuses(&self.client, repo, numbers).await
    }

    async fn merge(&self, repo: &str, number: u64, options: &MergeOptions) -> Result<()> {
        merge::merge(&self.client, repo, number, options).await
    }

    async fn close(&self, repo: &str, number: u64) -> Result<()> {
        pull_requests::close(&self.client, repo, number).await
    }

    async fn reopen(&self, repo: &str, number: u64) -> Result<()> {
        pull_requests::reopen(&self.client, repo, number).await
    }

    async fn set_draft(&self, repo: &str, number: u64, is_draft: bool) -> Result<()> {
        pull_requests::web::set_draft(&self.client, repo, number, is_draft).await
    }

    async fn set_vote(
        &self,
        _repo: &str,
        _number: u64,
        _vote: ReviewVote,
        _comment: Option<&str>,
    ) -> Result<()> {
        unsupported("GitBucket has no approvals or votes.")
    }

    /// Assigns `user`: GitBucket's assignees are its reviewers.
    async fn add_reviewer(&self, repo: &str, number: u64, user: &str) -> Result<()> {
        assignees::add(&self.client, repo, number, user).await
    }

    async fn remove_reviewer(&self, repo: &str, number: u64, reviewer_id: &str) -> Result<()> {
        assignees::remove(&self.client, repo, number, reviewer_id).await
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
        _repo: &str,
        _number: u64,
        _thread_id: &str,
        _status: ThreadStatus,
    ) -> Result<()> {
        unsupported("GitBucket comments cannot be resolved.")
    }

    fn comment_actions(&self, thread: &ReviewThread) -> CommentActions {
        comments::actions(thread, self.capabilities.line_comments)
    }

    fn thread_page_suffix(&self, thread: &ReviewThread) -> Option<String> {
        comments::page_suffix(thread)
    }

    async fn edit_comment(
        &self,
        repo: &str,
        number: u64,
        thread_id: &str,
        comment_id: &str,
        body: &str,
    ) -> Result<ThreadComment> {
        comments::edit(&self.client, repo, number, thread_id, comment_id, body).await
    }

    async fn delete_comment(
        &self,
        repo: &str,
        _number: u64,
        thread_id: &str,
        comment_id: &str,
    ) -> Result<()> {
        comments::delete(&self.client, repo, thread_id, comment_id).await
    }

    async fn linked_items(&self, references: &[ItemRef]) -> Result<Vec<LinkedItem>> {
        linked::items(&self.client, references).await
    }

    async fn available_labels(&self, repo: &str) -> Result<Vec<Label>> {
        labels::available(&self.client, repo).await
    }

    async fn set_labels(&self, repo: &str, number: u64, labels: &[String]) -> Result<()> {
        labels::set(&self.client, repo, number, labels).await
    }

    async fn pipeline_runs(&self, repo: &str, number: u64) -> Result<Vec<PipelineRun>> {
        statuses::runs(&self.client, repo, number).await
    }

    /// Commit statuses have no jobs.
    async fn pipeline_jobs(
        &self,
        _repo: &str,
        _number: u64,
        _run_id: &str,
    ) -> Result<Vec<PipelineJob>> {
        Ok(Vec::new())
    }

    async fn download_log(
        &self,
        _repo: &str,
        _number: u64,
        _log_id: &str,
        _sink: &mut (dyn AsyncWrite + Unpin + Send),
    ) -> Result<()> {
        unsupported("GitBucket has no CI logs; open the status's link for its details.")
    }

    async fn fetch_image(
        &self,
        repo: &str,
        url: &str,
        limit: u64,
        known: &Validators,
    ) -> Result<Body> {
        images::fetch(&self.client, repo, url, limit, known).await
    }

    async fn inspect_access(&self) -> Result<AccessReport> {
        setup::inspect(&self.client).await
    }

    async fn server_warning(&self) -> Option<ServerWarning> {
        setup::server_warning(&self.client).await
    }

    async fn discover_scopes(&self) -> Result<Vec<ScopeCandidate>> {
        setup::discover(&self.client).await
    }

    fn explain_denial(&self, error: &ProviderError) -> Option<AccessProblem> {
        setup::explain(&self.client, error)
    }

    async fn create_token(
        &self,
        user_name: &str,
        password: &str,
    ) -> std::result::Result<String, SignInFailure> {
        setup::create_token(&self.client, user_name, password).await
    }

    async fn check_password(&self, password: &str) -> std::result::Result<(), SignInFailure> {
        setup::check_password(&self.client, password).await
    }
}
