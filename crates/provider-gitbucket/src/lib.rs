//! GitBucket provider (self-hosted only), built on GitBucket's GitHub-shaped REST API v3.
//!
//! Scaffold: every call refuses until the provider lands in this branch.

#![forbid(unsafe_code)]

use async_trait::async_trait;
use review_core::listing::{ListAsk, Listed, UnitAnswer, UnitRequest};
use review_core::{
    Capabilities, Connection, GitRemote, Label, MergeOptions, PipelineJob, PipelineRun, Provider,
    ProviderError, PullRequestDetail, RepositoryInfo, Result, ReviewThread, ReviewVote,
    RunningLogs, ThreadComment, ThreadStatus, UserIdentity,
};
use tokio::io::AsyncWrite;

pub struct GitBucketProvider {
    capabilities: Capabilities,
}

impl GitBucketProvider {
    pub fn new(_connection: Connection, _http: reqwest::Client) -> Self {
        Self {
            capabilities: Capabilities {
                votes: Vec::new(),
                merge_strategies: Vec::new(),
                has_label_catalog: true,
                running_logs: RunningLogs::WhenFinished,
                line_comments: false,
                thread_status: false,
                reviewers: false,
                draft_toggle: false,
            },
        }
    }
}

fn refused<T>() -> Result<T> {
    Err(ProviderError::Unsupported("GitBucket is not wired yet.".to_owned()))
}

#[async_trait]
impl Provider for GitBucketProvider {
    fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }
    async fn current_user(&self) -> Result<UserIdentity> {
        refused()
    }
    async fn list_repositories(&self, _search: Option<&str>) -> Result<Vec<RepositoryInfo>> {
        refused()
    }
    async fn git_remote(&self, _repo: &str) -> Result<GitRemote> {
        refused()
    }
    fn list_units(&self, _ask: &ListAsk) -> Listed {
        unimplemented!("scaffold")
    }
    async fn load_units(&self, requests: &[UnitRequest]) -> Vec<UnitAnswer> {
        let _ = requests;
        Vec::new()
    }
    async fn pull_request(&self, _repo: &str, _number: u64) -> Result<PullRequestDetail> {
        refused()
    }
    async fn merge(&self, _repo: &str, _number: u64, _options: &MergeOptions) -> Result<()> {
        refused()
    }
    async fn close(&self, _repo: &str, _number: u64) -> Result<()> {
        refused()
    }
    async fn reopen(&self, _repo: &str, _number: u64) -> Result<()> {
        refused()
    }
    async fn set_draft(&self, _repo: &str, _number: u64, _is_draft: bool) -> Result<()> {
        refused()
    }
    async fn set_vote(
        &self,
        _repo: &str,
        _number: u64,
        _vote: ReviewVote,
        _comment: Option<&str>,
    ) -> Result<()> {
        refused()
    }
    async fn add_reviewer(&self, _repo: &str, _number: u64, _user: &str) -> Result<()> {
        refused()
    }
    async fn remove_reviewer(&self, _repo: &str, _number: u64, _reviewer_id: &str) -> Result<()> {
        refused()
    }
    async fn threads(&self, _repo: &str, _number: u64) -> Result<Vec<ReviewThread>> {
        refused()
    }
    async fn create_thread(
        &self,
        _repo: &str,
        _number: u64,
        _thread: &review_core::NewThread,
    ) -> Result<ReviewThread> {
        refused()
    }
    async fn reply(
        &self,
        _repo: &str,
        _number: u64,
        _thread_id: &str,
        _body: &str,
    ) -> Result<ThreadComment> {
        refused()
    }
    async fn set_thread_status(
        &self,
        _repo: &str,
        _number: u64,
        _thread_id: &str,
        _status: ThreadStatus,
    ) -> Result<()> {
        refused()
    }
    async fn available_labels(&self, _repo: &str) -> Result<Vec<Label>> {
        refused()
    }
    async fn set_labels(&self, _repo: &str, _number: u64, _labels: &[String]) -> Result<()> {
        refused()
    }
    async fn pipeline_runs(&self, _repo: &str, _number: u64) -> Result<Vec<PipelineRun>> {
        refused()
    }
    async fn pipeline_jobs(
        &self,
        _repo: &str,
        _number: u64,
        _run_id: &str,
    ) -> Result<Vec<PipelineJob>> {
        refused()
    }
    async fn download_log(
        &self,
        _repo: &str,
        _number: u64,
        _log_id: &str,
        _sink: &mut (dyn AsyncWrite + Unpin + Send),
    ) -> Result<()> {
        refused()
    }
}
