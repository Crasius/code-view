//! Bitbucket Cloud, offline: a scripted provider with Bitbucket's capabilities (Approve, Request
//! changes and a reset as votes, resolvable threads, pipelines, merge commit, squash and both
//! rebases, no labels, no reopening, no auto-merge) and a local git origin.
//!
//! On a pull request the page offers what Bitbucket can do and nothing else: Approve and "Request
//! changes", "Decline" in the header menu, a thread's Resolve with the Active/Resolved filter, and
//! a Pipelines tab that shows the pull request's pipeline; no labels, no auto-merge, and a declined
//! pull request offers no "Reactivate". The connection wizard skips the host step for Bitbucket's
//! one host, its token step lists the API token's scopes with a link to Atlassian's token page,
//! and its last step chooses workspaces.
//! `cargo test -p review-app --bin CodeView app::bitbucket_walkthrough`

use std::sync::{Arc, LazyLock, Mutex};

use async_trait::async_trait;
use egui::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use review_core::listing::ListAsk;
use review_core::setup::{Access, Feature, FeatureCheck, ScopeKind};
use review_core::{
    AccessReport, Capabilities, Connection, DraftToggle, GitRemote, LabelSupport, MergeStatus,
    MergeStrategy, PipelineRun, ProviderKind, PullRequestDetail, PullRequestState,
    PullRequestSummary, Result, ReviewThread, ReviewVote, RunStatus, RunningLogs, ScopeCandidate,
    ThreadComment, ThreadStatus, UserIdentity,
};
use review_store::ConnectionStore;

use super::ReviewApp;
use super::scripted_platforms::{Origin, origin};
use super::walkthrough::{app_with, has, press, press_button, saved_paths, shows, wait_until};
use cv_runtime::route::{PullRequestKey, Route};
use cv_testkit::provider::{Script, Scripted};
use cv_testkit::{Clicks, ScratchDir, samples};

const CONNECTION: &str = "bb";
const BASE_URL: &str = "https://bitbucket.org";
const REPOSITORY: &str = "northwind/portal";
const THREAD: &str = "Keep the old route as a redirect.";
const PIPELINE: &str = "Pipeline #42";
/// The pull request Bitbucket declined.
const DECLINED: u64 = 7;
/// The pull request whose merge checks are not met.
const BLOCKED: u64 = 2;
/// A scripted token; it only ever reaches the scripted provider below.
const TOKEN: &str = "bitbucket-scripted";

/// What Bitbucket can do, as its provider declares it.
static CAPABILITIES: LazyLock<Capabilities> = LazyLock::new(|| Capabilities {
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
});

/// The votes and thread states the scripted provider was asked for.
#[derive(Default)]
struct Calls {
    votes: Mutex<Vec<ReviewVote>>,
    statuses: Mutex<Vec<ThreadStatus>>,
}

#[test]
fn bitbucket_pull_request_offers_only_what_bitbucket_can_do() {
    let scratch = ScratchDir::new("bitbucket-page");
    let (mut harness, calls) = start(&scratch);
    open(&mut harness, 1);
    wait_until(&mut harness, "the overview with its thread", |harness| {
        has(harness, "Rename the login page") && has(harness, THREAD)
    });
    wait_until(&mut harness, "the merge button", |harness| button(harness, "Merge options"));

    // What Bitbucket lacks is not offered.
    assert!(!shows(&harness, "Labels") && !button(&harness, "Edit labels"), "no labels");

    // The header declines; the menu names Bitbucket's word for it.
    press(&mut harness, "More actions");
    assert!(menu_item(&harness, "Decline"), "the header declines the pull request");
    assert!(!menu_item(&harness, "Close"), "Bitbucket's word is Decline");
    harness.key_press(egui::Key::Escape);
    harness.run_steps(3);

    // Both votes: Approve on the button, Request changes in its menu, without a comment.
    press(&mut harness, "More votes");
    wait_until(&mut harness, "the vote menu", |harness| menu_item(harness, "Request changes"));
    assert!(menu_item(&harness, "Approve"), "the menu approves too");
    harness.key_press(egui::Key::Escape);
    harness.run_steps(3);
    let approve = harness
        .query_all_by_role_and_label(Role::Button, "Approve")
        .next()
        .expect("Approve is offered")
        .rect();
    harness.click_at(approve);
    wait_until(&mut harness, "the vote", |_| !calls.votes.lock().unwrap().is_empty());
    assert_eq!(calls.votes.lock().unwrap()[0], ReviewVote::Approved);

    // Threads resolve.
    assert!(harness.query_by_label("Status: Active").is_some(), "the thread shows its status");
    press_button(&mut harness, "Resolve");
    wait_until(&mut harness, "the resolved thread", |_| !calls.statuses.lock().unwrap().is_empty());
    assert_eq!(calls.statuses.lock().unwrap()[0], ThreadStatus::Resolved);

    // The pipeline shows in its own tab.
    assert!(harness.query_by_role_and_label(Role::Tab, "Checks").is_none(), "no Checks tab");
    harness.click_at(harness.get_by_role_and_label(Role::Tab, "Pipelines").rect());
    wait_until(&mut harness, "the pipeline", |harness| has(harness, PIPELINE));
}

/// A pull request Bitbucket's merge checks block merges now or not at all: Bitbucket has no
/// auto-merge, where the other platforms offer it for just this state.
#[test]
fn a_blocked_bitbucket_pull_request_offers_no_auto_merge() {
    let scratch = ScratchDir::new("bitbucket-blocked");
    let (mut harness, _calls) = start(&scratch);
    open(&mut harness, BLOCKED);
    wait_until(&mut harness, "the blocked pull request", |harness| {
        has(harness, "Blocked change") && button(harness, "Merge options")
    });
    assert!(has(&harness, "Merge checks are not met"), "the card names Bitbucket's merge checks");
    assert!(!button(&harness, "Enable auto-merge"), "no auto-merge on Bitbucket");
    press(&mut harness, "Merge options");
    assert!(!has(&harness, "Merge automatically"), "the dropdown offers no auto-merge");
}

/// Bitbucket reopens no declined pull request: its header menu has no "Reactivate".
#[test]
fn a_declined_bitbucket_pull_request_offers_no_reactivate() {
    let scratch = ScratchDir::new("bitbucket-declined");
    let (mut harness, _calls) = start(&scratch);
    open(&mut harness, DECLINED);
    wait_until(&mut harness, "the declined pull request", |harness| {
        has(harness, "Declined change")
    });
    press(&mut harness, "More actions");
    assert!(menu_item(&harness, "Copy link"), "the menu is open");
    assert!(!menu_item(&harness, "Reactivate"), "Bitbucket reopens no declined pull request");
    assert!(!menu_item(&harness, "Decline"), "a declined pull request is not declined again");
}

/// The wizard goes from Bitbucket's row straight to the token step (one host, nothing to ask),
/// which lists the token's scopes and leads to Atlassian's token page; the last step chooses
/// workspaces, and the saved connection is Bitbucket Cloud with the chosen workspace.
#[test]
fn bitbucket_onboarding_skips_the_host_and_chooses_workspaces() {
    let scratch = ScratchDir::new("bitbucket-onboarding");
    let paths = scratch.app_paths();
    let builder = Harness::builder().with_size([1280.0, 1000.0]);
    let mut harness = app_with(builder, paths.clone(), |_, _| Arc::new(Scripted(SignInScript)));

    wait_until(&mut harness, "the welcome screen", |harness| {
        has(harness, "Bitbucket Cloud at bitbucket.org")
    });
    harness.click_at(harness.get_by_label_contains("Bitbucket Cloud at bitbucket.org").rect());
    wait_until(&mut harness, "the token step", |harness| {
        harness.query_by_role(Role::PasswordInput).is_some()
    });
    assert!(has(&harness, "Sign in to bitbucket.org"), "the one host is named");
    assert!(harness.query_by_role(Role::TextInput).is_none(), "no host to type");
    for scope in ["read:pullrequest:bitbucket", "write:pullrequest:bitbucket"] {
        assert!(has(&harness, scope), "the token step lists {scope}");
    }
    assert!(
        harness.query_by_label("Open token page on id.atlassian.com").is_some(),
        "the token page is Atlassian's"
    );

    harness.get_by_role(Role::PasswordInput).focus();
    harness.step();
    harness.get_by_role(Role::PasswordInput).type_text(TOKEN);
    harness.step();
    wait_until(&mut harness, "the access report", |harness| {
        has(harness, "Everything works with this token")
    });
    press_button(&mut harness, "Continue");
    wait_until(&mut harness, "the workspaces step", |harness| has(harness, "Choose workspaces"));
    harness.click_at(harness.get_by_label_contains("Only selected workspaces").rect());
    wait_until(&mut harness, "the discovered workspace", |harness| {
        harness.query_by_label("Northwind").is_some()
    });
    assert!(has(&harness, "Workspace, northwind"), "the scope is named a workspace");
    harness.click_at(harness.get_by_label("Northwind").rect());
    harness.run_steps(4);
    press_button(&mut harness, "Save connection");
    wait_until(&mut harness, "the saved confirmation", |harness| has(harness, "is connected"));

    let store = ConnectionStore::open(&paths).expect("saved store");
    let saved = store.all().first().expect("one connection");
    assert_eq!(saved.kind, ProviderKind::Bitbucket);
    assert_eq!(saved.base_url, BASE_URL);
    assert_eq!(saved.organizations, ["northwind"]);
    assert_eq!(saved.token(), Some(TOKEN));
}

fn start(scratch: &ScratchDir) -> (Harness<'static, ReviewApp>, Arc<Calls>) {
    let calls = Arc::new(Calls::default());
    let script_calls = calls.clone();
    let origin = origin(scratch);
    let connection = Connection {
        name: "Northwind Bitbucket".to_owned(),
        organizations: vec!["northwind".to_owned()],
        token: Some(TOKEN.to_owned()),
        ..samples::connection(CONNECTION, ProviderKind::Bitbucket, BASE_URL)
    };
    let builder = Harness::builder().with_size([1280.0, 860.0]).with_step_dt(1.0 / 30.0);
    let harness = app_with(builder, saved_paths(scratch, &[connection]), move |_, _| {
        Arc::new(Scripted(PageScript { calls: script_calls.clone(), origin: origin.clone() }))
    });
    (harness, calls)
}

fn open(harness: &mut Harness<'_, ReviewApp>, number: u64) {
    let key = PullRequestKey {
        connection_id: CONNECTION.to_owned(),
        repository_key: REPOSITORY.to_owned(),
        number,
    };
    harness.state_mut().navigator.go(Route::PullRequest(key));
    harness.step();
}

/// A button labelled exactly `label`.
fn button(harness: &Harness<'_, ReviewApp>, label: &str) -> bool {
    harness.query_by_role_and_label(Role::Button, label).is_some()
}

fn menu_item(harness: &Harness<'_, ReviewApp>, label: &str) -> bool {
    harness.query_by_role_and_label(Role::MenuItem, label).is_some()
}

fn summary(number: u64) -> PullRequestSummary {
    let (title, state) = match number {
        DECLINED => ("Declined change", PullRequestState::Closed),
        BLOCKED => ("Blocked change", PullRequestState::Open),
        _ => ("Rename the login page", PullRequestState::Open),
    };
    PullRequestSummary {
        title: title.to_owned(),
        state,
        updated_at: Some(time::macros::datetime!(2026-10-18 15:00 UTC)),
        web_url: format!("{BASE_URL}/{REPOSITORY}/pull-requests/{number}"),
        ..samples::summary(REPOSITORY, number)
    }
}

/// Bitbucket on the pull request page: pull request 1 open with one resolvable comment and one
/// pipeline, 2 blocked by merge checks, 7 declined.
struct PageScript {
    calls: Arc<Calls>,
    origin: Origin,
}

#[async_trait]
impl Script for PageScript {
    fn capabilities(&self) -> &Capabilities {
        &CAPABILITIES
    }

    async fn git_remote(&self, _repo: &str) -> Result<GitRemote> {
        Ok(GitRemote { clone_url: self.origin.clone_url.clone(), authorization_header: None })
    }

    async fn rows(&self, _ask: &ListAsk) -> Result<Vec<PullRequestSummary>> {
        Ok(vec![summary(1)])
    }

    async fn pull_request(&self, _repo: &str, number: u64) -> Result<PullRequestDetail> {
        Ok(PullRequestDetail {
            summary: summary(number),
            description: "Renames the page and keeps the old route.".to_owned(),
            target_sha: self.origin.target.clone(),
            head_sha: self.origin.head.clone(),
            merge_status: if number == BLOCKED {
                MergeStatus::Blocked
            } else {
                MergeStatus::Mergeable
            },
            git_fetch_refs: vec!["refs/heads/feature".to_owned(), "refs/heads/main".to_owned()],
            ..samples::detail(REPOSITORY, number)
        })
    }

    async fn set_vote(
        &self,
        _repo: &str,
        _number: u64,
        vote: ReviewVote,
        _comment: Option<&str>,
    ) -> Result<()> {
        self.calls.votes.lock().unwrap().push(vote);
        cv_testkit::signal::notify();
        Ok(())
    }

    async fn threads(&self, _repo: &str, number: u64) -> Result<Vec<ReviewThread>> {
        if number != 1 {
            return Ok(Vec::new());
        }
        let status = if self.calls.statuses.lock().unwrap().is_empty() {
            ThreadStatus::Active
        } else {
            ThreadStatus::Resolved
        };
        let comment = ThreadComment {
            id: "4071".to_owned(),
            author: samples::author(),
            body: THREAD.to_owned(),
            created_at: time::macros::datetime!(2026-10-17 10:00 UTC),
            updated_at: None,
        };
        Ok(vec![samples::thread("4071", status, None, vec![comment])])
    }

    async fn set_thread_status(
        &self,
        _repo: &str,
        _number: u64,
        _thread_id: &str,
        status: ThreadStatus,
    ) -> Result<()> {
        self.calls.statuses.lock().unwrap().push(status);
        cv_testkit::signal::notify();
        Ok(())
    }

    async fn pipeline_runs(&self, _repo: &str, number: u64) -> Result<Vec<PipelineRun>> {
        if number != 1 {
            return Ok(Vec::new());
        }
        Ok(vec![PipelineRun {
            id: "42".to_owned(),
            name: PIPELINE.to_owned(),
            status: RunStatus::Succeeded,
            web_url: Some(format!("{BASE_URL}/{REPOSITORY}/pipelines/results/42")),
            has_jobs: true,
            is_head: true,
            ..PipelineRun::default()
        }])
    }
}

/// Bitbucket as the connection wizard meets it: a token that may do everything, and one
/// workspace.
struct SignInScript;

fn user() -> UserIdentity {
    UserIdentity {
        id: "557058:ada".to_owned(),
        display_name: "Ada Lovelace".to_owned(),
        login: Some("ada".to_owned()),
        avatar_url: None,
    }
}

#[async_trait]
impl Script for SignInScript {
    fn capabilities(&self) -> &Capabilities {
        &CAPABILITIES
    }

    async fn current_user(&self) -> Result<UserIdentity> {
        Ok(user())
    }

    async fn inspect_access(&self) -> Result<AccessReport> {
        let checks = Feature::ALL
            .iter()
            .map(|feature| FeatureCheck::new(*feature, Access::Granted, "Granted by its scope."))
            .collect();
        Ok(AccessReport {
            user: user(),
            token_kind: "API token".to_owned(),
            scopes: Vec::new(),
            expires_at: Some("2027-10-18".to_owned()),
            checks,
            notes: Vec::new(),
        })
    }

    async fn discover_scopes(&self) -> Result<Vec<ScopeCandidate>> {
        Ok(vec![ScopeCandidate {
            key: "northwind".to_owned(),
            display_name: "Northwind".to_owned(),
            kind: ScopeKind::Workspace,
        }])
    }
}
