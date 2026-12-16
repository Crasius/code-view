//! A GitBucket pull request, offline: a GitBucket connection with a path prefix answered by a
//! scripted provider with GitBucket's capabilities (no votes, no line comments, no resolving, no
//! reviewers, no draft toggle after opening, merge, squash and rebase) and a local git origin.
//! Pull request 1 is mergeable and has one general comment; 2 is blocked.
//!
//! Checks that the page offers only what GitBucket can do: no vote button, no Reviewers card, no
//! "Add me as reviewer", no Resolve and no Active/Resolved filter, no draft entries in the header
//! menu, no auto-merge on the blocked pull request and no "Add comment" on diff lines; while a
//! general comment posts, the labels can be edited, the header offers "Close" and the merge button
//! merges. Pull request 3 embeds an attachment GitBucket shows to signed-in browsers only: with no
//! password saved, its card offers "Add password", which leads to the password field. Pull request
//! 4 embeds two whose sign-in GitBucket refused: the access banner says so once.
//! `cargo test -p review-app --bin CodeView app::gitbucket_walkthrough`

use std::sync::{Arc, LazyLock, Mutex};

use async_trait::async_trait;
use egui::{Role, pos2};
use egui_kittest::Harness;
use egui_kittest::kittest::{AccessKitNode, NodeT, Queryable};
use review_core::http::image::{Body, Validators};
use review_core::listing::ListAsk;
use review_core::{
    AccessProblem, Capabilities, Connection, GitRemote, MergeOptions, MergeStatus, MergeStrategy,
    NewThread, ProblemAction, ProviderKind, PullRequestDetail, PullRequestSummary, Result,
    ReviewThread, RunningLogs, ThreadComment, ThreadStatus,
};

use super::ReviewApp;
use super::scripted_platforms::{Origin, origin};
use super::walkthrough::{
    app_with, files_tab, has, open_in_tree, press, press_button, saved_paths, shows, type_into,
    wait_for_diff, wait_until,
};
use cv_runtime::route::{PullRequestKey, Route};
use cv_services::self_review;
use cv_testkit::provider::{Script, Scripted};
use cv_testkit::{ScratchDir, samples};

const CONNECTION: &str = "gb";
const BASE_URL: &str = "https://git.example.com/gitbucket";
const REPOSITORY: &str = "acme/site";
const COMMENT: &str = "Please keep the old name working.";
const ATTACHMENT: &str =
    "https://git.example.com/gitbucket/acme/site/_attached/179741190734233a55d3pUq";
/// Two attachments whose sign-in GitBucket refused.
const REFUSED: [&str; 2] = [
    "https://git.example.com/gitbucket/acme/site/_attached/1797412251781Kz1tof5Zyr",
    "https://git.example.com/gitbucket/acme/site/_attached/1797412704352oTUkKiqjIE",
];
const REFUSED_TITLE: &str = "GitBucket refused the password saved for this connection.";

/// What GitBucket's API can do, as the provider declares it.
static CAPABILITIES: LazyLock<Capabilities> = LazyLock::new(|| Capabilities {
    votes: Vec::new(),
    merge_strategies: vec![MergeStrategy::Merge, MergeStrategy::Squash, MergeStrategy::Rebase],
    has_label_catalog: true,
    running_logs: RunningLogs::WhenFinished,
    line_comments: false,
    thread_status: false,
    reviewers: false,
    draft_toggle: false,
});

/// The general comments and merges the scripted provider was asked for.
#[derive(Default)]
struct Calls {
    comments: Mutex<Vec<NewThread>>,
    merges: Mutex<Vec<MergeOptions>>,
}

#[test]
fn gitbucket_pull_request_offers_only_what_gitbucket_can_do() {
    let scratch = ScratchDir::new("gitbucket-page");
    let (mut harness, calls) = start(&scratch);
    open(&mut harness, 1);
    wait_until(&mut harness, "the overview with its comment", |harness| {
        has(harness, "Rename the login page") && has(harness, "Ship it once the build passes.")
    });
    wait_until(&mut harness, "the merge button", |harness| button(harness, "Merge commit"));

    // What GitBucket lacks is not offered.
    for label in ["Approve", "More votes", self_review::LABEL, "Resolve", "Reopen"] {
        assert!(!button(&harness, label), "no {label:?} on GitBucket");
    }
    assert!(!shows(&harness, "Reviewers"), "no Reviewers card");
    assert!(!has(&harness, "All 1"), "no Active/Resolved filter without resolving");

    // What it has is.
    assert!(shows(&harness, "Labels") && button(&harness, "Edit labels"), "labels can be edited");
    press(&mut harness, "More actions");
    assert!(menu_item(&harness, "Close"), "the header closes the pull request");
    assert!(
        !menu_item(&harness, "Mark as draft") && !menu_item(&harness, "Publish"),
        "GitBucket sets a draft only when a pull request is opened"
    );
    harness.key_press(egui::Key::Escape);
    harness.run_steps(3);

    type_into(&mut harness, "Leave a comment", COMMENT);
    press_button(&mut harness, "Comment");
    wait_until(&mut harness, "the general comment", |_| !calls.comments.lock().unwrap().is_empty());
    let posted = calls.comments.lock().unwrap()[0].clone();
    assert_eq!((posted.body.as_str(), posted.anchor), (COMMENT, None), "a general comment");

    press(&mut harness, "Merge commit");
    press(&mut harness, "Click again to merge");
    wait_until(&mut harness, "the merge", |_| !calls.merges.lock().unwrap().is_empty());
    let merged = calls.merges.lock().unwrap()[0].clone();
    assert_eq!(merged.strategy, MergeStrategy::Merge);

    // A blocked pull request merges now or not at all: GitBucket has no auto-merge.
    open(&mut harness, 2);
    wait_until(&mut harness, "the blocked pull request", |harness| {
        has(harness, "Blocked change") && button(harness, "Merge options")
    });
    assert!(!button(&harness, "Enable auto-merge"), "no auto-merge on GitBucket");
    press(&mut harness, "Merge options");
    assert!(!has(&harness, "Merge automatically"), "the dropdown offers no auto-merge");
    harness.key_press(egui::Key::Escape);
    harness.run_steps(3);
}

#[test]
fn gitbucket_diff_lines_offer_no_comment() {
    let scratch = ScratchDir::new("gitbucket-diff");
    let (mut harness, _calls) = start(&scratch);
    open(&mut harness, 1);
    wait_until(&mut harness, "the pull request", |harness| has(harness, "Rename the login page"));
    files_tab(&mut harness);
    open_in_tree(&mut harness, "README.md");

    // The Markdown preview opens first: its gutter leads to the text diff instead of a comment.
    wait_until(&mut harness, "the rendered change", |harness| has(harness, "Fast now."));
    let added = harness.get_all_by_label("Fast now.").map(|node| node.rect()).collect::<Vec<_>>();
    let gutter = added.iter().find_map(|block| {
        let mut x = block.left() - 60.0;
        while x < block.right() {
            harness.hover_at(pos2(x, block.center().y));
            harness.step();
            assert!(!has(&harness, "Comment on"), "the preview takes no comment on GitBucket");
            if has(&harness, "in the text diff") {
                return Some(());
            }
            x += 4.0;
        }
        None
    });
    assert!(gutter.is_some(), "hovering the added paragraph shows its way to the text diff");

    press(&mut harness, "Preview");
    wait_for_diff(&mut harness, "README.md");
    let diff = harness.get_by_label("Diff of README.md").rect();
    // Down both panes over the changed lines: a line's "Add comment" shows only while hovered.
    for column in [0.25, 0.75] {
        let x = diff.left() + diff.width() * column;
        let mut y = diff.top() + 2.0;
        while y < diff.top() + 120.0 {
            harness.hover_at(pos2(x, y));
            harness.step();
            assert!(
                harness.query_by_label("Add comment").is_none() && !has(&harness, "Comment on"),
                "GitBucket takes no comment on a diff line"
            );
            y += 3.0;
        }
    }
}

/// A private attachment with no password saved: its card says why, keeps the browser as a way
/// on, and "Add password" opens the connection's sign-in step, whose password field takes one.
#[test]
fn a_private_attachment_leads_to_the_password_field() {
    let scratch = ScratchDir::new("gitbucket-image");
    let (mut harness, _calls) = start(&scratch);
    open(&mut harness, 3);
    wait_until(&mut harness, "the attachment's card", |harness| {
        has(harness, "Needs your password: the host shows this image to signed-in browsers only")
    });
    assert!(button(&harness, "Open in browser"), "the browser is a way on");

    press(&mut harness, "Add password");
    wait_until(&mut harness, "the sign-in step", |harness| {
        harness.state().route == Route::Settings && shows(harness, "Password (optional)")
    });
    // A password field shows dots, never what was typed.
    let typed = "correct horse";
    let is_field = |node: &AccessKitNode<'_>| node.placeholder() == Some("Your GitBucket password");
    harness.get_by(is_field).focus();
    harness.step();
    let field = harness.get_by(is_field);
    let id = field.accesskit_node().id();
    field.type_text(typed);
    wait_until(&mut harness, "the typed password, masked", |harness| {
        harness.query_by(|node| node.id() == id).is_some_and(|field| {
            field.value().is_some_and(|shown| {
                shown.chars().count() == typed.chars().count() && !shown.contains("horse")
            })
        })
    });
}

/// A password GitBucket refused while two images signed in: the access banner says so once, with
/// GitBucket's sign-in page as a way on; both cards name the refusal and offer "Add password", and
/// the banner's fix opens the connection's sign-in step with its password field.
#[test]
fn a_refused_password_is_reported_once_with_its_fix() {
    let scratch = ScratchDir::new("gitbucket-refused");
    let (mut harness, _calls) = start(&scratch);
    open(&mut harness, 4);
    let banner = format!("Acme GitBucket: {REFUSED_TITLE}");
    wait_until(&mut harness, "both cards and the banner", |harness| {
        harness.query_all_by_label(&format!("{REFUSED_TITLE} · git.example.com")).count() == 2
            && has(harness, &banner)
    });
    assert_eq!(harness.state().services.providers.issues().all().len(), 1, "one problem");
    let ways = harness.query_all_by_role_and_label(Role::Button, "Sign in on GitBucket").count();
    assert_eq!(ways, 1, "one banner for both images");

    let adds = harness.query_all_by_role_and_label(Role::Button, "Add password").count();
    assert_eq!(adds, 2, "each card leads to the password too");

    // The banner's own fix opens the same step.
    press(&mut harness, "Fix password");
    wait_until(&mut harness, "the sign-in step", |harness| {
        harness.state().route == Route::Settings
            && has(harness, "Fix the sign-in of Acme GitBucket")
            && shows(harness, "Password (optional)")
    });
}

fn start(scratch: &ScratchDir) -> (Harness<'static, ReviewApp>, Arc<Calls>) {
    let calls = Arc::new(Calls::default());
    let script_calls = calls.clone();
    let origin = origin(scratch);
    let connection = Connection {
        name: "Acme GitBucket".to_owned(),
        organizations: vec!["acme".to_owned()],
        token: Some("scripted".to_owned()),
        ..samples::connection(CONNECTION, ProviderKind::GitBucket, BASE_URL)
    };
    let builder = Harness::builder().with_size([1280.0, 860.0]).with_step_dt(1.0 / 30.0);
    let harness = app_with(builder, saved_paths(scratch, &[connection]), move |_, _| {
        Arc::new(Scripted(GitBucketScript { calls: script_calls.clone(), origin: origin.clone() }))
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

struct GitBucketScript {
    calls: Arc<Calls>,
    origin: Origin,
}

fn summary(number: u64) -> PullRequestSummary {
    let title = if number == 1 { "Rename the login page" } else { "Blocked change" };
    PullRequestSummary {
        title: title.to_owned(),
        updated_at: Some(time::macros::datetime!(2026-10-18 15:00 UTC)),
        web_url: format!("{BASE_URL}/{REPOSITORY}/pull/{number}"),
        ..samples::summary(REPOSITORY, number)
    }
}

/// A general comment as GitBucket's provider reads one: no anchor, no reply, no resolving.
fn general_comment(id: &str, body: &str) -> ReviewThread {
    let comment = ThreadComment {
        id: id.to_owned(),
        author: samples::author(),
        body: body.to_owned(),
        created_at: time::macros::datetime!(2026-10-17 10:00 UTC),
        updated_at: None,
    };
    ReviewThread {
        can_reply: false,
        can_resolve: false,
        ..samples::thread(id, ThreadStatus::Active, None, vec![comment])
    }
}

#[async_trait]
impl Script for GitBucketScript {
    fn capabilities(&self) -> &Capabilities {
        &CAPABILITIES
    }

    async fn git_remote(&self, _repo: &str) -> Result<GitRemote> {
        Ok(GitRemote { clone_url: self.origin.clone_url.clone(), authorization_header: None })
    }

    async fn rows(&self, _ask: &ListAsk) -> Result<Vec<PullRequestSummary>> {
        Ok((1..=2).map(summary).collect())
    }

    async fn pull_request(&self, _repo: &str, number: u64) -> Result<PullRequestDetail> {
        Ok(PullRequestDetail {
            summary: summary(number),
            description: if number == 3 {
                format!("The new page:\n\n![shot]({ATTACHMENT})")
            } else if number == 4 {
                format!(
                    "Before:\n\n![before]({})\n\nAfter:\n\n![after]({})",
                    REFUSED[0], REFUSED[1]
                )
            } else {
                "Renames the page and keeps the old route.".to_owned()
            },
            target_sha: self.origin.target.clone(),
            head_sha: self.origin.head.clone(),
            merge_status: if number == 1 { MergeStatus::Mergeable } else { MergeStatus::Blocked },
            git_fetch_refs: vec!["refs/heads/feature".to_owned(), "refs/heads/main".to_owned()],
            ..samples::detail(REPOSITORY, number)
        })
    }

    async fn threads(&self, _repo: &str, number: u64) -> Result<Vec<ReviewThread>> {
        Ok(if number == 1 {
            vec![general_comment("4", "Ship it once the build passes.")]
        } else {
            Vec::new()
        })
    }

    async fn create_thread(
        &self,
        _repo: &str,
        _number: u64,
        thread: &NewThread,
    ) -> Result<ReviewThread> {
        self.calls.comments.lock().unwrap().push(thread.clone());
        Ok(general_comment("5", &thread.body))
    }

    async fn merge(&self, _repo: &str, _number: u64, options: &MergeOptions) -> Result<()> {
        self.calls.merges.lock().unwrap().push(options.clone());
        Ok(())
    }

    /// GitBucket's provider for attachments only a session may see: with a password it refused,
    /// or without one.
    async fn fetch_image(
        &self,
        _repo: &str,
        url: &str,
        _limit: u64,
        _known: &Validators,
    ) -> Result<Body> {
        if REFUSED.contains(&url) {
            let problem = AccessProblem {
                status: 401,
                credential: review_core::Credential::Password,
                title: REFUSED_TITLE.to_owned(),
                fix: "Enter your current GitBucket password in the connection's sign-in step."
                    .to_owned(),
                actions: vec![ProblemAction {
                    label: "Sign in on GitBucket".to_owned(),
                    url: format!("{BASE_URL}/signin"),
                    organization: None,
                }],
            };
            return Ok(Body::NeedsPassword { refused: Some(Box::new(problem)) });
        }
        assert_eq!(url, ATTACHMENT, "the attachment as written");
        Ok(Body::NeedsPassword { refused: None })
    }
}
