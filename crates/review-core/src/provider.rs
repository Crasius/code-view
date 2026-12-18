use async_trait::async_trait;
use tokio::io::AsyncWrite;

use crate::error::{ProviderError, Result};
use crate::http;
use crate::listing::{ListAsk, Listed, UnitAnswer, UnitRequest};
use crate::model::{
    Branch, DiffStat, GitRemote, ItemRef, Label, LinkedItem, MergeOptions, MergePolicy,
    MergeStrategy, NewPullRequest, NewThread, PipelineJob, PipelineRun, PullRequestDetail,
    PullRequestEdit, PullRequestRevision, RepositoryInfo, RerunAction, ReviewThread, ReviewVote,
    RowStatus, RunningLogs, ThreadComment, ThreadStatus, Unreported, UserIdentity,
};
use crate::setup::{self, AccessProblem, AccessReport, ScopeCandidate};

/// How many branches [`Provider::branches`] answers at most: our own budget, one page on every
/// platform, enough for a picker that searches on the platform for the rest.
pub const BRANCH_LIMIT: usize = 100;

/// What a platform supports beyond the shared minimum, so the UI only offers what works.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(clippy::struct_excessive_bools, reason = "independent features a platform has or lacks")]
pub struct Capabilities {
    /// Votes the current user can cast. Contains [`ReviewVote::None`] when "reset my vote" works.
    pub votes: Vec<ReviewVote>,
    /// Merge strategies the platform API accepts; what the merge button offers when
    /// [`Provider::merge_policy`] is not reported.
    pub merge_strategies: Vec<MergeStrategy>,
    /// Whether pull requests carry labels, and where their names come from.
    pub labels: LabelSupport,
    /// What [`Provider::download_log`] serves of a log whose job still runs.
    pub running_logs: RunningLogs,
    /// True when [`Provider::create_thread`] takes a [`crate::ThreadAnchor`] (comments on diff
    /// lines); false where the connection cannot write them (GitBucket without its password).
    pub line_comments: bool,
    /// True when [`Provider::set_thread_status`] resolves and reopens threads.
    pub thread_status: bool,
    /// True when [`Provider::add_reviewer`] and [`Provider::remove_reviewer`] work.
    pub reviewers: bool,
    /// True when [`Provider::reopen`] opens a closed pull request again; Bitbucket Cloud reopens
    /// no declined one, neither through its API nor on its pages.
    pub reopen: bool,
    /// Which way [`Provider::set_draft`] changes an open pull request's draft state.
    pub draft_toggle: DraftToggle,
    /// The connection lacks the password that the platform's own web pages need for what its API
    /// cannot do (GitBucket: line comments, marking a draft ready, the merge state on private
    /// repositories, changing the assignees). The UI points to the password where those would be.
    pub needs_password: bool,
}

/// Whether pull requests carry labels ([`Capabilities::labels`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LabelSupport {
    /// Labels from the repository's catalog ([`Provider::available_labels`]).
    Catalog,
    /// Free-text labels with no catalog (Azure DevOps tags).
    FreeText,
    /// Pull requests have no labels (Bitbucket Cloud); the UI shows none.
    None,
}

impl LabelSupport {
    pub fn has_catalog(self) -> bool {
        self == Self::Catalog
    }

    pub fn has_labels(self) -> bool {
        self != Self::None
    }
}

/// Which way [`Provider::set_draft`] changes an open pull request's draft state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DraftToggle {
    /// Neither way.
    None,
    /// Draft to ready only (GitBucket's "Ready for review").
    PublishOnly,
    /// Both ways.
    Both,
}

impl DraftToggle {
    pub fn can_publish(self) -> bool {
        self != Self::None
    }

    pub fn can_mark_draft(self) -> bool {
        self == Self::Both
    }
}

/// What the platform's API lets the signed-in user do with their own comments in one thread
/// ([`Provider::comment_actions`]). Comments of other people never get these actions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CommentActions {
    pub can_edit: bool,
    pub can_delete: bool,
}

impl CommentActions {
    pub const NONE: Self = Self { can_edit: false, can_delete: false };
    pub const EDIT_AND_DELETE: Self = Self { can_edit: true, can_delete: true };
    /// A submitted GitHub review's body: it can be updated, never deleted.
    pub const EDIT_ONLY: Self = Self { can_edit: true, can_delete: false };

    pub fn is_none(self) -> bool {
        !self.can_edit && !self.can_delete
    }
}

/// One platform bound to one [`crate::Connection`].
///
/// `repo` is always a [`RepositoryInfo::key`]; `number` the per-repository pull request number.
/// Every write needs a token; implementations return [`crate::ProviderError::Unsupported`] without one.
/// Read calls work anonymously where the platform allows it (public repositories).
#[async_trait]
pub trait Provider: Send + Sync {
    fn capabilities(&self) -> &Capabilities;

    // --- account and repositories -------------------------------------------------------

    async fn current_user(&self) -> Result<UserIdentity>;

    /// Repositories within the connection's organizations (or all the token sees),
    /// filtered by name when `search` is set. At most 100.
    async fn list_repositories(&self, search: Option<&str>) -> Result<Vec<RepositoryInfo>>;

    async fn git_remote(&self, repo: &str) -> Result<GitRemote>;

    /// Branches of `repo`, the most recently committed first where the platform sorts by commit
    /// date (else by name), filtered by a name match on the platform when `search` is set. At most
    /// [`BRANCH_LIMIT`] (our own budget): a picker searches for the rest. The default refuses.
    async fn branches(&self, _repo: &str, _search: Option<&str>) -> Result<Vec<Branch>> {
        Err(ProviderError::Unsupported("Branches cannot be listed on this platform.".to_owned()))
    }

    // --- pull requests ------------------------------------------------------------------

    /// The units that list `ask` and which of their rows the list keeps, without a request
    /// ([`crate::listing`]). Repositories of [`ListAsk::repositories`] become units of one
    /// repository each; units whose [`ListUnit::batch`](crate::listing::ListUnit::batch) is above
    /// one are answered together by one request where [`Self::load_units`] gets them together.
    fn list_units(&self, ask: &ListAsk) -> Listed;

    /// Loads every unit of `requests`, one answer each in their order. Each unit answers or fails
    /// alone: a failing unit leaves the other answers intact; a request that answers several units
    /// together fails each of them when it fails.
    async fn load_units(&self, requests: &[UnitRequest]) -> Vec<UnitAnswer>;

    async fn pull_request(&self, repo: &str, number: u64) -> Result<PullRequestDetail>;

    /// Opens `pull_request` in `repo` and returns its number. Needs a token. The default refuses.
    async fn create_pull_request(
        &self,
        _repo: &str,
        _pull_request: &NewPullRequest,
    ) -> Result<u64> {
        Err(ProviderError::Unsupported(
            "Pull requests cannot be created on this platform.".to_owned(),
        ))
    }

    /// Changes what `edit` names of an open pull request in one request where the platform takes
    /// one. Needs a token. The default refuses.
    async fn edit_pull_request(
        &self,
        _repo: &str,
        _number: u64,
        _edit: &PullRequestEdit,
    ) -> Result<()> {
        Err(ProviderError::Unsupported(
            "Pull requests cannot be edited on this platform.".to_owned(),
        ))
    }

    /// Lines and files the pull requests `numbers` of `repo` change, for list rows whose listing
    /// left them out, in as few requests as the platform allows: one for all of them where it can
    /// batch (GitLab GraphQL), else one or two per pull request. Parts the platform does not report
    /// stay `None`; pull requests it does not know are left out.
    /// The default reports nothing.
    async fn diff_stats(&self, _repo: &str, _numbers: &[u64]) -> Result<Vec<(u64, DiffStat)>> {
        Ok(Vec::new())
    }

    /// Checks, branch policies and (where the listing had none) reviewer votes of the list rows
    /// `numbers` of `repo`, in as few requests as the platform allows: one for all of them where
    /// the platform batches (GraphQL), else one per pull request; every asked row costs its share,
    /// also one a listing brought a status for. A listing that brings statuses (GitHub's full
    /// search node) delivers them in `UnitRows::statuses`, so the lists do not ask for those rows.
    /// Pull requests the platform does not report are left out. The default reports nothing.
    async fn row_statuses(&self, _repo: &str, _numbers: &[u64]) -> Result<Vec<(u64, RowStatus)>> {
        Ok(Vec::new())
    }

    /// Which strategies merging into `target_branch` (a branch name, not a ref) allows and which
    /// one the platform preselects. Missing permissions are not an error: they come back as
    /// [`crate::PolicySource::NotReported`] with everything the API accepts. The default reports nothing.
    async fn merge_policy(&self, _repo: &str, _target_branch: &str) -> Result<MergePolicy> {
        Ok(MergePolicy::not_reported(
            &self.capabilities().merge_strategies,
            Unreported::Unsupported,
        ))
    }

    async fn merge(&self, repo: &str, number: u64, options: &MergeOptions) -> Result<()>;

    /// Turns on the platform's auto-complete (Azure DevOps "Set auto-complete", GitHub "Enable
    /// auto-merge", GitLab "Set to auto-merge"): the platform completes the pull request with
    /// `options` once its policies pass. [`MergeOptions::head_sha`] guards it as it guards
    /// [`Self::merge`] where the platform takes a guard. Needs a token. The default refuses.
    async fn set_auto_complete(
        &self,
        _repo: &str,
        _number: u64,
        _options: &MergeOptions,
    ) -> Result<()> {
        Err(ProviderError::Unsupported(
            "Auto-complete is not supported on this platform.".to_owned(),
        ))
    }

    /// Turns the auto-complete [`Self::set_auto_complete`] set off again, whoever set it. Needs a
    /// token. The default refuses.
    async fn cancel_auto_complete(&self, _repo: &str, _number: u64) -> Result<()> {
        Err(ProviderError::Unsupported(
            "Auto-complete is not supported on this platform.".to_owned(),
        ))
    }

    /// "Abandon" on Azure DevOps.
    async fn close(&self, repo: &str, number: u64) -> Result<()>;

    async fn reopen(&self, repo: &str, number: u64) -> Result<()>;

    async fn set_draft(&self, repo: &str, number: u64, is_draft: bool) -> Result<()>;

    // --- review -------------------------------------------------------------------------

    /// Casts the current user's vote. `comment` becomes the review body where the platform has one
    /// (GitHub reviews), otherwise a general comment when not empty.
    async fn set_vote(
        &self,
        repo: &str,
        number: u64,
        vote: ReviewVote,
        comment: Option<&str>,
    ) -> Result<()>;

    /// `user` is a login, username or e-mail as the user types it; the provider resolves it.
    async fn add_reviewer(&self, repo: &str, number: u64, user: &str) -> Result<()>;

    /// `reviewer_id` is a [`UserIdentity::id`] from [`crate::PullRequestSummary::reviewers`].
    async fn remove_reviewer(&self, repo: &str, number: u64, reviewer_id: &str) -> Result<()>;

    // --- threads ------------------------------------------------------------------------

    /// All conversations, oldest first, comments inside oldest first.
    async fn threads(&self, repo: &str, number: u64) -> Result<Vec<ReviewThread>>;

    async fn create_thread(
        &self,
        repo: &str,
        number: u64,
        thread: &NewThread,
    ) -> Result<ReviewThread>;

    async fn reply(
        &self,
        repo: &str,
        number: u64,
        thread_id: &str,
        body: &str,
    ) -> Result<ThreadComment>;

    async fn set_thread_status(
        &self,
        repo: &str,
        number: u64,
        thread_id: &str,
        status: ThreadStatus,
    ) -> Result<()>;

    /// What [`Self::edit_comment`] and [`Self::delete_comment`] accept for the user's own comments
    /// of `thread`, by the kind of conversation it is. System notices get nothing. Callers check
    /// the authorship themselves. The default offers nothing.
    fn comment_actions(&self, _thread: &ReviewThread) -> CommentActions {
        CommentActions::NONE
    }

    /// What to append to the pull request's page URL to reach `thread`: a fragment
    /// (`#note_7`) or a query (`?discussionId=7`). `None` when the platform has no such link.
    fn thread_page_suffix(&self, _thread: &ReviewThread) -> Option<String> {
        None
    }

    /// Replaces the body of comment `comment_id` in thread `thread_id`; returns the comment as the
    /// platform stored it. Needs a token. The default refuses.
    async fn edit_comment(
        &self,
        _repo: &str,
        _number: u64,
        _thread_id: &str,
        _comment_id: &str,
        _body: &str,
    ) -> Result<ThreadComment> {
        Err(ProviderError::Unsupported("Comments cannot be edited on this platform.".to_owned()))
    }

    /// Deletes comment `comment_id` in thread `thread_id`. A thread whose last comment goes is gone
    /// on the platform too. Needs a token. The default refuses.
    async fn delete_comment(
        &self,
        _repo: &str,
        _number: u64,
        _thread_id: &str,
        _comment_id: &str,
    ) -> Result<()> {
        Err(ProviderError::Unsupported("Comments cannot be deleted on this platform.".to_owned()))
    }

    // --- live updates -------------------------------------------------------------------

    /// A cheap fingerprint of the pull request, polled while its page is open to notice pushes,
    /// comments, votes and status changes. Pipelines are not part of it. The default reads the
    /// detail and the threads; platforms override it with their cheapest documented request.
    async fn revision(&self, repo: &str, number: u64) -> Result<PullRequestRevision> {
        let (detail, threads) =
            tokio::try_join!(self.pull_request(repo, number), self.threads(repo, number))?;
        Ok(PullRequestRevision::of(&detail, &threads))
    }

    // --- linked items -------------------------------------------------------------------

    /// Title and state of referenced pull requests, issues and work items, in as few requests as
    /// the platform allows. Items the platform does not know (or the token cannot see) are left
    /// out; each answer carries the [`ItemRef`] it was asked for.
    async fn linked_items(&self, _references: &[ItemRef]) -> Result<Vec<LinkedItem>> {
        Ok(Vec::new())
    }

    /// Items the platform itself links to the pull request, beyond what its texts mention
    /// (Azure DevOps work items). Empty where the platform has no such list.
    async fn linked_references(&self, _repo: &str, _number: u64) -> Result<Vec<ItemRef>> {
        Ok(Vec::new())
    }

    // --- labels -------------------------------------------------------------------------

    async fn available_labels(&self, repo: &str) -> Result<Vec<Label>>;

    /// Replaces the pull request's labels with exactly `labels` (by name).
    async fn set_labels(&self, repo: &str, number: u64, labels: &[String]) -> Result<()>;

    // --- pipelines ----------------------------------------------------------------------

    /// Runs and status checks of the pull request, from list calls only (no jobs): those of its
    /// head commit marked [`PipelineRun::is_head`], then older runs where the platform lists them.
    async fn pipeline_runs(&self, repo: &str, number: u64) -> Result<Vec<PipelineRun>>;

    /// Stage/job/step tree of one run.
    async fn pipeline_jobs(
        &self,
        repo: &str,
        number: u64,
        run_id: &str,
    ) -> Result<Vec<PipelineJob>>;

    /// The stage or job of an earlier attempt listed as [`crate::AttemptSource::Lazy`] in the run
    /// `run_id`, with its children and their logs (which [`Self::download_log`] serves). Loaded
    /// only when the user opens that attempt. Platforms that report earlier attempts with the run
    /// never list lazy ones, so the default refuses.
    async fn pipeline_attempt(
        &self,
        _repo: &str,
        _number: u64,
        _run_id: &str,
        target: &str,
    ) -> Result<PipelineJob> {
        Err(ProviderError::Unsupported(format!(
            "Attempt '{target}' cannot be loaded on this platform."
        )))
    }

    /// Streams the raw log text into `sink` without buffering it whole.
    async fn download_log(
        &self,
        repo: &str,
        number: u64,
        log_id: &str,
        sink: &mut (dyn AsyncWrite + Unpin + Send),
    ) -> Result<()>;

    /// Starts a rerun offered in [`PipelineRun::reruns`] or [`PipelineJob::reruns`] of the run
    /// `run_id`. Needs a token. Platforms only offer what their API documents, so the default
    /// refuses everything.
    async fn rerun(
        &self,
        _repo: &str,
        _number: u64,
        _run_id: &str,
        action: &RerunAction,
    ) -> Result<()> {
        Err(ProviderError::Unsupported(format!(
            "{:?} reruns are not supported on this platform.",
            action.kind
        )))
    }

    // --- embedded images ----------------------------------------------------------------

    /// An image a description, comment or rendered file of `repo` embeds: `url` is absolute (http
    /// or https) as written there, the body at most `limit` bytes. Credentials go along only to the
    /// connection's own hosts and never across a redirect to another host ([`http::image`]);
    /// platforms that serve private attachments under short-lived signed addresses sign `url` right
    /// before loading it. With the `known` validators of a kept copy, an unchanged image comes back
    /// as [`http::image::Body::NotModified`]. The default asks every host anonymously.
    async fn fetch_image(
        &self,
        _repo: &str,
        url: &str,
        limit: u64,
        known: &http::image::Validators,
    ) -> Result<http::image::Body> {
        let accept = http::image::IMAGE_ACCEPT;
        http::image::fetch(url, accept, limit, known, &http::image::Anonymous).await
    }

    // --- setup --------------------------------------------------------------------------

    /// Who the token signs in as and which features it unlocks, found with read-only probes.
    /// Never writes; features only a write could prove come back as [`setup::Access::Unverified`].
    async fn inspect_access(&self) -> Result<AccessReport> {
        let user = self.current_user().await?;
        Ok(AccessReport::unverified(user, "Personal access token"))
    }

    /// A warning about the server the access check talks to (a version older than the app
    /// supports), asked right after [`Provider::inspect_access`]. Reads only and never fails: what
    /// cannot be read warns of nothing. The default knows of none.
    async fn server_warning(&self) -> Option<setup::ServerWarning> {
        None
    }

    /// Organizations, groups or collections the token reaches, for the user to pick from.
    async fn discover_scopes(&self) -> Result<Vec<ScopeCandidate>> {
        Ok(Vec::new())
    }

    /// Explains a 401/403 in terms of the token (which permission is missing), else `None`.
    fn explain_denial(&self, error: &ProviderError) -> Option<AccessProblem> {
        setup::generic_denial(error)
    }

    /// A new personal access token, made with the account's `user_name` and `password` on the
    /// platform's own web pages the way a browser makes one (GitBucket, which has no sign-in tool).
    /// Writes one token to the account; the password itself is kept nowhere. The default offers
    /// none.
    async fn create_token(
        &self,
        _user_name: &str,
        _password: &str,
    ) -> std::result::Result<String, setup::SignInFailure> {
        Err(setup::SignInFailure {
            title: "This platform makes no token from a password.".to_owned(),
            fix: "Create a token on its token page and paste it here.".to_owned(),
            actions: Vec::new(),
        })
    }

    /// Proves that `password` signs the token's account in on the platform's web pages, before
    /// the connection keeps it for what only a signed-in browser may load (GitBucket's
    /// attachments). Reads only. The default takes no password.
    async fn check_password(
        &self,
        _password: &str,
    ) -> std::result::Result<(), setup::SignInFailure> {
        Err(setup::SignInFailure {
            title: "This platform takes no password.".to_owned(),
            fix: "Sign in with a token only.".to_owned(),
            actions: Vec::new(),
        })
    }
}
