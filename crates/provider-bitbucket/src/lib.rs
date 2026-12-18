//! Bitbucket Cloud provider (bitbucket.org), built on Bitbucket's REST API 2.0. A scaffold: the
//! capabilities are final, every call is refused until the provider is built.

#![forbid(unsafe_code)]

pub mod setup;

use async_trait::async_trait;
use review_core::listing::{Keep, ListAsk, Listed, UnitAnswer, UnitRequest};
use review_core::{
    Capabilities, Connection, DraftToggle, GitRemote, Label, LabelSupport, MergeOptions,
    MergeStrategy, NewThread, PipelineJob, PipelineRun, Provider, ProviderError, PullRequestDetail,
    RepositoryInfo, Result, ReviewThread, ReviewVote, RunningLogs, ThreadComment, ThreadStatus,
    UserIdentity,
};
use tokio::io::AsyncWrite;

pub struct BitbucketProvider {
    capabilities: Capabilities,
}

impl BitbucketProvider {
    /// `http` is the shared, pooled client (see [`review_core::http::build_client`]); auth goes on each request.
    pub fn new(_connection: Connection, _http: reqwest::Client) -> Self {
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
        Self { capabilities }
    }
}

fn unbuilt<T>() -> Result<T> {
    Err(ProviderError::Unsupported("Bitbucket is not built yet.".to_owned()))
}

#[async_trait]
impl Provider for BitbucketProvider {
    fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }

    async fn current_user(&self) -> Result<UserIdentity> {
        unbuilt()
    }

    async fn list_repositories(&self, _search: Option<&str>) -> Result<Vec<RepositoryInfo>> {
        unbuilt()
    }

    async fn git_remote(&self, _repo: &str) -> Result<GitRemote> {
        unbuilt()
    }

    fn list_units(&self, _ask: &ListAsk) -> Listed {
        Listed { units: Vec::new(), keep: Keep::All, awaits: Vec::new() }
    }

    async fn load_units(&self, _requests: &[UnitRequest]) -> Vec<UnitAnswer> {
        Vec::new()
    }

    async fn pull_request(&self, _repo: &str, _number: u64) -> Result<PullRequestDetail> {
        unbuilt()
    }

    async fn merge(&self, _repo: &str, _number: u64, _options: &MergeOptions) -> Result<()> {
        unbuilt()
    }

    async fn close(&self, _repo: &str, _number: u64) -> Result<()> {
        unbuilt()
    }

    async fn reopen(&self, _repo: &str, _number: u64) -> Result<()> {
        unbuilt()
    }

    async fn set_draft(&self, _repo: &str, _number: u64, _is_draft: bool) -> Result<()> {
        unbuilt()
    }

    async fn set_vote(
        &self,
        _repo: &str,
        _number: u64,
        _vote: ReviewVote,
        _comment: Option<&str>,
    ) -> Result<()> {
        unbuilt()
    }

    async fn add_reviewer(&self, _repo: &str, _number: u64, _user: &str) -> Result<()> {
        unbuilt()
    }

    async fn remove_reviewer(&self, _repo: &str, _number: u64, _reviewer_id: &str) -> Result<()> {
        unbuilt()
    }

    async fn threads(&self, _repo: &str, _number: u64) -> Result<Vec<ReviewThread>> {
        unbuilt()
    }

    async fn create_thread(
        &self,
        _repo: &str,
        _number: u64,
        _thread: &NewThread,
    ) -> Result<ReviewThread> {
        unbuilt()
    }

    async fn reply(
        &self,
        _repo: &str,
        _number: u64,
        _thread_id: &str,
        _body: &str,
    ) -> Result<ThreadComment> {
        unbuilt()
    }

    async fn set_thread_status(
        &self,
        _repo: &str,
        _number: u64,
        _thread_id: &str,
        _status: ThreadStatus,
    ) -> Result<()> {
        unbuilt()
    }

    async fn available_labels(&self, _repo: &str) -> Result<Vec<Label>> {
        unbuilt()
    }

    async fn set_labels(&self, _repo: &str, _number: u64, _labels: &[String]) -> Result<()> {
        unbuilt()
    }

    async fn pipeline_runs(&self, _repo: &str, _number: u64) -> Result<Vec<PipelineRun>> {
        unbuilt()
    }

    async fn pipeline_jobs(
        &self,
        _repo: &str,
        _number: u64,
        _run_id: &str,
    ) -> Result<Vec<PipelineJob>> {
        unbuilt()
    }

    async fn download_log(
        &self,
        _repo: &str,
        _number: u64,
        _log_id: &str,
        _sink: &mut (dyn AsyncWrite + Unpin + Send),
    ) -> Result<()> {
        unbuilt()
    }
}
