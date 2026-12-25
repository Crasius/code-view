//! Clipping audit: the real app walks every screen and major state with deliberately long data
//! (organization, repository, branch and file names, titles, job and stage names, many labels and
//! reviewers, 3,000 changed files, a 100,000-line file) and [`super::clip_check`] inspects each
//! state at 960, 1280 and 1920 points wide, at 1x and 2x pixels per point, and in a short window
//! (960 × 540 at 2x, a minimum-size window at a zoom above 100 %); the list of the user's pull
//! requests, with its empty Favorites card, also at 720 points (a 960-pixel window at 133 %
//! zoom); Settings → Assistant; the assistant's prompt view before a first question and in a
//! conversation older than stored prompts, in the card and in the panel with the side column at
//! its narrowest: no text cut without an ellipsis, drawn over other text or past the window, no
//! colliding controls, no popup off the window, and every text cut with "…" tells its full
//! wording on hover. In the card at that width, the prompt view's buttons are also within the
//! wheel's reach and inside the card. On the overview of a connection without a token, the
//! reviewers card's controls stay inside the card.
//! Offline: a local git repository is the remote and a scripted Azure DevOps provider describes
//! the pull requests.

use std::fmt::Write as _;
use std::path::Path;
use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use egui::{Modifiers, Role, Vec2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use review_core::listing::ListAsk;
use review_core::{
    Capabilities, Connection, DiffStat, GitRemote, ItemKind, ItemRef, Label, LinkedItem,
    LinkedState, MergePolicy, MergeStrategy, PipelineAttempt, PipelineJob, PipelineRun,
    ProviderError, ProviderKind, PullRequestDetail, PullRequestSummary, RerunAction, RerunKind,
    Result, ReviewThread, ReviewVote, Reviewer, RunStatus, ThreadAnchor, ThreadComment,
    ThreadOrigin, ThreadStatus, Timestamp, UserIdentity,
};
use review_store::{AppPaths, AssistantChats, Chat, ChatTurn, DiffLayout, TurnEnd, chats_dir};
use time::macros::datetime;
use tokio::io::{AsyncWrite, AsyncWriteExt};

use super::assistant_script::{chip, chips, install_claude, open_chip_menu};
use super::github_mock::{FolderBytes, solid_png};
use super::walkthrough::{
    app_with, files_tab, has, has_group, press_role, pump, pump_in_flight, saved_paths,
    settle_background, shows, shows_file_view, tab_rect, wait_until, wait_until_still, wheel,
};
use super::{ReviewApp, clip_check};
use cv_base::platform::FOCUS_MODE_KEY;
use cv_pr_diff::find::bar::last_bar as last_find_bar;
use cv_runtime::route::{PullRequestKey, Route};
use cv_shell::focus_mode::EXIT_HINT;
use cv_testkit::provider::{Script, Scripted};
use cv_testkit::{Clicks, History, ScratchDir, samples};

const CONNECTION: &str = "clip-audit";
/// The same host without a token: its stage cards offer to add one.
const ANONYMOUS: &str = "clip-audit-anonymous";
/// Hosts whose lists never answer, fail and come back empty: the list's other card states. Only the
/// lists' part has the first: its load stays in flight, and the others wait for work to end.
const SLOW: &str = "clip-audit-slow";
const BROKEN: &str = "clip-audit-broken";
const EMPTY: &str = "clip-audit-empty";
const ORGANIZATION: &str = "Fabrikam-Industries-Enterprise-Platform";
const REPOSITORY: &str = "Fabrikam-Industries-Enterprise-Platform/Fabrikam Logistics Platform/fabrikam-logistics-service-backend-orchestrator";
/// A repository whose mirror never finishes preparing: the Files tab shows its loading log.
const SLOW_REPOSITORY: &str = "Fabrikam-Industries-Enterprise-Platform/Fabrikam Logistics Platform/fabrikam-logistics-legacy-monolith-mirror";
const NUMBER: u64 = 74_123;
const TITLE: &str = "Issue an invoice for every successful charge and keep the composition keyed by (PackageId, DepotId) end to end across the downloads orchestrator";
const SOURCE_BRANCH: &str =
    "feature/CDS-48213-issue-invoices-for-every-successful-charge-and-keep-composition-keyed";
const TARGET_BRANCH: &str = "release/2026.10-fabrikam-logistics-hotfix-integration-branch";
const LONG_PATH: &str = "src/Backend/Apps/FabrikamLogistics.Creator/v1/Features/Orders/Handlers/OrderFabrikamShipmentHandlerWithRetriesAndCompensation.cs";
const LARGE_PATH: &str =
    "data/fixtures/invoices/fabrikam-logistics-invoices-large-regression-fixture.csv";
const IMAGE_PATH: &str =
    "assets/brand/fabrikam-logistics-logo-with-an-unusually-long-file-name-for-the-preview.png";
const GENERATED: usize = 3_000;
/// The pull requests in each list.
const LISTED: usize = 24;
/// The first rows of a list, counted from git: as many as the app counts at once
/// (`cv_services::diff_stats`, `MAX_RUNNING`).
const COUNTED: usize = 4;
const LARGE_LINES: usize = 100_000;
const RUN: &str =
    "Fabrikam Logistics Service - Build, Test and Publish Container Images #20261019.47";
const RETRIED_JOB: &str =
    "Run the integration test suite against the staging database cluster (eu-west-1, shard 3 of 4)";
const WAITING_JOB: &str =
    "Publish the signed container images to the regional registries (waiting for an agent)";
const BASE_SIZE: Vec2 = Vec2::new(1280.0, 900.0);
/// The sizes every state is inspected at: (width, height, pixels per point).
const SIZES: [(f32, f32, f32); 7] = [
    (960.0, 800.0, 1.0),
    (1280.0, 900.0, 1.0),
    (1920.0, 1080.0, 1.0),
    (960.0, 800.0, 2.0),
    (1280.0, 900.0, 2.0),
    (1920.0, 1080.0, 2.0),
    (960.0, 540.0, 2.0),
];
/// The list's cards are also inspected this narrow: their notes put a sentence and a button in
/// one row.
const NARROW: (f32, f32, f32) = (720.0, 800.0, 1.0);

#[derive(Clone)]
struct Fixture {
    clone_url: String,
    target: String,
    /// The first commit of the feature branch, where the outdated thread was written.
    first: String,
    head: String,
}

/// Each part of the app is a test of its own, so they run beside each other.
#[test]
fn the_lists_keep_their_text_and_controls_inside() {
    let mut connections = connections();
    connections.insert(2, connection(SLOW, "Fabrikam Slow Host Behind A Very Distant Proxy", true));
    Audit::run_with("clip-audit-lists", &connections, Audit::walk_lists);
}

#[test]
fn the_overview_keeps_its_text_and_controls_inside() {
    Audit::run("clip-audit-overview", Audit::walk_overview);
}

#[test]
fn the_files_and_diffs_keep_their_text_and_controls_inside() {
    Audit::run("clip-audit-files", Audit::walk_files);
}

#[test]
fn the_previews_and_commits_keep_their_text_and_controls_inside() {
    Audit::run("clip-audit-previews", Audit::walk_previews);
}

#[test]
fn the_pipelines_keep_their_text_and_controls_inside() {
    Audit::run("clip-audit-pipelines", Audit::walk_pipelines);
}

#[test]
fn a_connection_without_a_token_keeps_its_text_and_controls_inside() {
    Audit::run("clip-audit-no-token", Audit::walk_without_token);
}

#[test]
fn the_shell_and_settings_keep_their_text_and_controls_inside() {
    Audit::run("clip-audit-shell", Audit::walk_shell);
}

#[test]
fn the_assistant_keeps_its_text_and_controls_inside() {
    Audit::run("clip-audit-assistant", Audit::walk_assistant);
}

struct Audit {
    harness: Harness<'static, ReviewApp>,
    findings: Vec<String>,
}

impl Audit {
    /// Walks one part of a freshly started app, whose folders go into the scratch folder `name`,
    /// and fails with every layout problem found.
    fn run(name: &str, walk: fn(&mut Self)) {
        Self::run_with(name, &connections(), walk);
    }

    fn run_with(name: &str, connections: &[Connection], walk: fn(&mut Self)) {
        let scratch = ScratchDir::new(name);
        let fixture = remote(&scratch);
        let paths = saved_paths(&scratch, connections);
        keep_older_conversation(&paths, EMPTY);
        let mut audit = Self { harness: harness(paths, fixture), findings: Vec::new() };
        walk(&mut audit);
        let report = audit.findings.join("\n");
        assert!(audit.findings.is_empty(), "{} layout problems:\n{report}", audit.findings.len());
    }

    /// Inspects the state on screen at every size.
    fn check(&mut self, state: &str) {
        self.check_at(state, &SIZES);
    }

    /// Inspects the state on screen at `sizes`; the first also for elided text without a tooltip.
    fn check_at(&mut self, state: &str, sizes: &[(f32, f32, f32)]) {
        for (index, &(width, height, pixels_per_point)) in sizes.iter().enumerate() {
            resize(&mut self.harness, vec2(width, height), pixels_per_point);
            wait_for_rest(&mut self.harness);
            let size = format!("{width:.0}x{height:.0}@{pixels_per_point:.0}x");
            assert_eq!(
                self.harness.ctx.content_rect().size(),
                vec2(width, height),
                "{state} is inspected at {size}"
            );
            let mut found = clip_check::inspect(&mut self.harness);
            if index == 0 {
                found.extend(clip_check::untold_elisions(&mut self.harness));
            }
            for finding in found {
                let line = format!("{state} {size}: {finding}");
                println!("{line}");
                self.findings.push(line);
            }
        }
        resize(&mut self.harness, BASE_SIZE, 1.0);
        wait_for_rest(&mut self.harness);
        println!("checked {state}");
    }

    fn walk_lists(&mut self) {
        let harness = &mut self.harness;
        harness.state_mut().navigator.go(Route::MyPullRequests);
        wait_until(harness, "the list", |harness| has(harness, &TITLE[..40]));
        wait_for_line_counts(harness);
        assert!(has(harness, "Browse repositories"), "the empty Favorites card shows");
        self.check("01-list-mine");
        self.check_at("01-list-mine", &[NARROW]);
        let harness = &mut self.harness;
        harness.click_at(
            harness
                .get_by(|node| {
                    node.role() == Role::ComboBox
                        && node.label().is_some_and(|label| label.starts_with("Repository:"))
                })
                .rect(),
        );
        wait_until(harness, "the repository picker", |harness| {
            egui::Popup::is_any_open(&harness.ctx)
        });
        self.check("02-list-repository-picker");
        let harness = &mut self.harness;
        harness.key_press(egui::Key::Escape);
        wait_for_rest(harness);
        harness.state_mut().navigator.go(Route::RepositoryPullRequests {
            connection_id: CONNECTION.to_owned(),
            repository_key: REPOSITORY.to_owned(),
        });
        wait_until(harness, "the repository's list", |harness| {
            harness.query_by_role_and_label(Role::Tab, "Merged").is_some()
                && has(harness, &TITLE[..40])
        });
        wait_for_line_counts(harness);
        self.check("03-list-repository");
    }

    /// Opens the long pull request on its overview.
    fn open_overview(&mut self) {
        let harness = &mut self.harness;
        open(harness, CONNECTION, REPOSITORY);
        wait_until(harness, "the overview", |harness| {
            has(harness, "Fabrikam Logistics Platform Reviewers")
        });
    }

    fn walk_overview(&mut self) {
        self.open_overview();
        self.check("04-overview");
        let harness = &mut self.harness;
        // Over the main column, below the header.
        harness.hover_at(egui::pos2(BASE_SIZE.x * 0.35, BASE_SIZE.y * 0.6));
        for _ in 0..12 {
            harness.event(wheel(-400.0, egui::TouchPhase::Move, egui::MouseWheelSource::Wheel));
            harness.step();
        }
        wait_for_rest(harness);
        self.check("05-overview-activity");
        let harness = &mut self.harness;
        // The scroll slid the header away; the keyboard focus on the merge button brings it back.
        harness.get_by_role_and_label(Role::Button, "Merge options").focus();
        let window = harness.ctx.content_rect();
        wait_until_still(harness, "the merge button back in view", |harness| {
            let button = harness.query_by_role_and_label(Role::Button, "Merge options")?;
            Some(button.rect()).filter(|rect| window.contains_rect(*rect))
        });
        press_role(harness, Role::Button, "Merge options");
        wait_until(harness, "the merge options", |harness| egui::Popup::is_any_open(&harness.ctx));
        self.check("06-merge-options");
        self.harness.key_press(egui::Key::Escape);
        wait_for_rest(&mut self.harness);
    }

    /// Opens the long pull request's Files tab, every line counted.
    fn open_files(&mut self) {
        self.open_overview();
        let harness = &mut self.harness;
        files_tab(harness);
        wait_until(harness, "the file tree", |harness| {
            harness.query_by_label("File categories").is_some()
        });
        // A card's height waits on its file's line counts: counted later, the cards move.
        wait_until(harness, "the line counts", |harness| {
            harness.state().pull_requests.iter().all(|(_, page)| !page.is_counting_lines())
        });
        pump(harness, 2.0);
    }

    fn walk_files(&mut self) {
        self.open_files();
        self.check("07-files-summary");
        filter_tree(&mut self.harness, "Handlers");
        let harness = &mut self.harness;
        wait_until(harness, "the handler's folder", |harness| {
            tree_node(harness, "Handlers").is_some()
        });
        settle_background(harness);
        harness.click_at(tree_node(harness, "Handlers").expect("the folder").rect());
        pump(harness, 2.0);
        self.check("08-folder-summary-with-comments");
        let harness = &mut self.harness;
        harness.click_at(
            tree_node(harness, LONG_PATH.rsplit('/').next().unwrap_or(LONG_PATH))
                .expect("the handler")
                .rect(),
        );
        wait_until(harness, "the long diff", |harness| shows_file_view(harness, LONG_PATH));
        pump(harness, 1.0);
        self.check("09-diff-side-by-side");
        self.find_in_diff();
        let harness = &mut self.harness;
        harness.click_at(harness.get_by_role_and_label(Role::RadioButton, "Inline").rect());
        wait_until(harness, "the inline diff", |harness| {
            harness.state().services.settings.diff_layout == DiffLayout::Inline
        });
        wait_for_rest(harness);
        self.check("10-diff-inline");
        // The same diff with the file tree at the right edge.
        let harness = &mut self.harness;
        harness.click_at(harness.get_by_label("Move the file tree to the right").rect());
        wait_until(harness, "the file tree at the right", |harness| {
            shows(harness, "Move the file tree to the left")
        });
        wait_for_rest(harness);
        self.check("10b-diff-inline-tree-right");
        let harness = &mut self.harness;
        harness.click_at(harness.get_by_label("Move the file tree to the left").rect());
        wait_for_rest(harness);
        let harness = &mut self.harness;
        open_origin(harness);
        self.check("11-diff-original-version");
        let harness = &mut self.harness;
        harness.key_press(egui::Key::Escape);
        wait_for_rest(harness);
        harness.key_press_modifiers(FOCUS_MODE_KEY.modifiers, FOCUS_MODE_KEY.logical_key);
        wait_for_focus_mode(harness);
        self.check("12-focus-files");
    }

    fn walk_previews(&mut self) {
        self.open_files();
        for (filter, name, state) in [
            ("README", "README.md", "13-preview-markdown"),
            ("logo", IMAGE_PATH, "14-preview-image"),
            ("invoices-large", LARGE_PATH, "15-diff-large-file"),
        ] {
            filter_tree(&mut self.harness, filter);
            let harness = &mut self.harness;
            let file = name.rsplit('/').next().unwrap_or(name);
            wait_until(harness, file, |harness| tree_node(harness, file).is_some());
            settle_background(harness);
            harness.click_at(tree_node(harness, file).expect("the file").rect());
            pump(harness, 2.0);
            self.check(state);
        }
        let harness = &mut self.harness;
        harness.click_at(tab_rect(harness, "Commits").expect("the Commits tab"));
        wait_until(harness, "the commits", |harness| has(harness, "Keep the composition keyed"));
        self.check("16-commits");
    }

    /// The find widget open over the diff's focused pane with hits, then closed again.
    fn find_in_diff(&mut self) {
        let harness = &mut self.harness;
        let diff = harness.get_by_label(&format!("Diff of {LONG_PATH}")).rect();
        harness.hover_at(diff.center());
        harness.step();
        harness.key_press_modifiers(Modifiers::COMMAND, egui::Key::F);
        harness.event(egui::Event::Text("compositionKey".to_owned()));
        wait_until(harness, "the find widget's hits", |harness| {
            last_find_bar(&harness.ctx).is_some_and(|shown| shown.count.contains(" of "))
        });
        self.check("09b-diff-find-widget");
        let harness = &mut self.harness;
        harness.key_press(egui::Key::Escape);
        wait_for_rest(harness);
        assert!(last_find_bar(&harness.ctx).is_none(), "Esc closed the find widget");
    }

    fn walk_pipelines(&mut self) {
        self.open_overview();
        let harness = &mut self.harness;
        harness.click_at(harness.get_by_role_and_label(Role::Tab, "Pipelines").rect());
        wait_until(harness, "the checks table", |harness| {
            harness.query_by_label("Filter checks").is_some()
        });
        pump(harness, 1.0);
        self.check("17-checks");
        let harness = &mut self.harness;
        harness.click_at(harness.get_by_label(&format!("{RUN}, Failed")).rect());
        wait_until(harness, "the stage graph", |harness| has(harness, "Stage Build and unit test"));
        pump(harness, 1.0);
        self.check("18-stages-100");
        for (steps, state) in [(-4_i32, "19-stages-50"), (9, "20-stages-200")] {
            let harness = &mut self.harness;
            let canvas = harness.get_by_label_contains("Stage Build and unit test").rect().center();
            harness.hover_at(canvas);
            harness.step();
            let key = if steps < 0 { egui::Key::Minus } else { egui::Key::Plus };
            for _ in 0..steps.unsigned_abs() {
                harness.key_press_modifiers(Modifiers::COMMAND, key);
                harness.step();
            }
            pump(harness, 1.0);
            self.check(state);
        }
        let harness = &mut self.harness;
        harness.click_at(harness.get_by_label_contains("Zoom 200 %").rect());
        pump(harness, 1.0);
        harness.click_at(
            harness.get_by_label(&format!("{RETRIED_JOB}, 3 attempts. Switch attempt")).rect(),
        );
        wait_until(harness, "the attempts list", |harness| egui::Popup::is_any_open(&harness.ctx));
        wait_for_rest(harness);
        self.check("21-attempts");
        let harness = &mut self.harness;
        // The list closes by itself at a size where its stage card is off-canvas; Esc then
        // would leave the run.
        if egui::Popup::is_any_open(&harness.ctx) {
            harness.key_press(egui::Key::Escape);
            wait_for_rest(harness);
        }
        wait_until(harness, "the retried job", |harness| {
            harness.query_by_role_and_label(Role::Link, RETRIED_JOB).is_some()
        });
        settle_background(harness);
        harness.click_at(harness.get_by_role_and_label(Role::Link, RETRIED_JOB).rect());
        wait_until(harness, "the log", |harness| harness.query_by_label("Copy log").is_some());
        pump(harness, 1.0);
        self.check("22-log");
        let harness = &mut self.harness;
        harness.key_press_modifiers(FOCUS_MODE_KEY.modifiers, FOCUS_MODE_KEY.logical_key);
        wait_for_focus_mode(harness);
        self.check("23-focus-log");
        let harness = &mut self.harness;
        harness.key_press(egui::Key::Escape);
        wait_for_rest(harness);
        harness.click_at(harness.get_by_role_and_label(Role::TreeItem, WAITING_JOB).rect());
        wait_until(harness, "the waiting job", |harness| has(harness, "Waiting for an agent"));
        self.check("24-job-state");
    }

    fn walk_without_token(&mut self) {
        let harness = &mut self.harness;
        open(harness, ANONYMOUS, REPOSITORY);
        wait_until(harness, "the anonymous pull request", |harness| {
            harness.query_by_role_and_label(Role::Tab, "Pipelines").is_some()
                && has(harness, ADD_ME)
                && has(harness, ADD_TOKEN)
        });
        settle_background(harness);
        self.check_reviewers_without_token();
        let harness = &mut self.harness;
        harness.click_at(harness.get_by_role_and_label(Role::Tab, "Pipelines").rect());
        wait_until(harness, "the checks table", |harness| {
            harness.query_by_label("Filter checks").is_some()
        });
        settle_background(harness);
        harness.click_at(harness.get_by_label(&format!("{RUN}, Failed")).rect());
        wait_until(harness, "the stage graph", |harness| has(harness, "Stage Build and unit test"));
        pump(harness, 1.0);
        self.check("25-stages-without-token");
    }

    /// The overview of a connection without a token: the reviewers card offers "Add me as
    /// reviewer" off, with the way to a token beside it. The card can sit below the window, so it
    /// is brought into the window at each size before its controls are measured against its
    /// width and the screen is inspected.
    fn check_reviewers_without_token(&mut self) {
        let state = "24b-overview-without-token";
        for (width, height, pixels_per_point) in SIZES {
            let harness = &mut self.harness;
            resize(harness, vec2(width, height), pixels_per_point);
            assert!(
                bring_into_window(harness, ADD_ME),
                "the reviewers card's {ADD_ME} {:?} in reach of the window {:?} at \
                 {width}x{height}@{pixels_per_point}",
                harness.get_by_role_and_label(Role::Button, ADD_ME).rect(),
                harness.ctx.content_rect()
            );
            let size = format!("{width:.0}x{height:.0}@{pixels_per_point:.0}x");
            self.findings.extend(
                reviewer_controls_problems(&self.harness)
                    .into_iter()
                    .map(|problem| format!("{state} {size}: {problem}")),
            );
            self.check_at(state, &[(width, height, pixels_per_point)]);
        }
    }

    fn walk_shell(&mut self) {
        let harness = &mut self.harness;
        open(harness, CONNECTION, SLOW_REPOSITORY);
        wait_until(harness, "the slow pull request", |harness| {
            tab_rect(harness, "Files").is_some()
        });
        files_tab(harness);
        // The mirror never finishes preparing: it stays in flight up to the end of this walk.
        pump_in_flight(harness, 2.0);
        self.check("26-files-preparing");
        let harness = &mut self.harness;
        harness.key_press_modifiers(Modifiers::COMMAND, egui::Key::K);
        // The listed rows with the long title: the open pull request of the slow repository is
        // listed by no unit, so the search does not hold it (a detail stores no such row).
        harness.event(egui::Event::Text("invoice".to_owned()));
        wait_until(harness, "the search's results", |harness| {
            shows(harness, &format!("!{NUMBER} {TITLE}"))
        });
        wait_for_rest(harness);
        self.check("27-search");
        let harness = &mut self.harness;
        harness.key_press(egui::Key::Escape);
        wait_for_rest(harness);
        let services = &mut harness.state_mut().services;
        let retry = cv_runtime::toasts::ToastAction::retry(egui::Id::unique("layout_audit.retry"));
        services.toasts.error(format!("Could not reach {REPOSITORY}: the connection to dev.azure.com was reset while the request was in flight."), retry);
        let rerun = format!("Rerun of {RETRIED_JOB} started.");
        services.toasts.success(rerun.clone());
        wait_until(harness, "the toasts", |harness| shows(harness, &rerun));
        wait_for_rest(harness);
        self.check("28-toasts");
        let harness = &mut self.harness;
        harness.state_mut().navigator.go(Route::Settings);
        pump_in_flight(harness, 1.0);
        self.check("29-settings");
    }

    /// Settings → Assistant with the assistant on (the instructions field in its scroll area,
    /// "Reset to default" beside the state), then the prompt view's two empty states in the card
    /// and the panel with the side column at its narrowest.
    fn walk_assistant(&mut self) {
        let harness = &mut self.harness;
        harness.state_mut().services.settings.assistant.enabled = true;
        install_claude(harness, true);
        harness.state_mut().navigator.go(Route::Settings);
        press_role(harness, Role::Tab, "Assistant");
        wait_until(harness, "the Assistant section", |harness| {
            has(harness, "Applies from the next question.") && shows(harness, "Reset to default")
        });
        self.check("30-settings-assistant");

        let harness = &mut self.harness;
        // Below its least width: the side column clamps it to its narrowest.
        harness.state_mut().services.settings.panes.overview_side = 0.0;
        open(harness, CONNECTION, REPOSITORY);
        self.check_prompt_view(
            "31-prompt-view-not-yet",
            PROMPT_NOT_YET,
            "Edit the instructions in Settings",
        );
        let harness = &mut self.harness;
        open(harness, EMPTY, REPOSITORY);
        wait_until(harness, "the kept conversation", |harness| has(harness, KEPT_QUESTION));
        self.check_prompt_view("32-prompt-view-older", PROMPT_BEFORE, "New conversation");
    }

    /// The prompt view of the pull request on screen, saying `text` over the buttons `first` and
    /// "Back to the conversation", at [`SMALLEST`]. In the card, low in the side column, the wheel
    /// brings each button into the window, and each must lie inside the card; then the card and
    /// the expanded panel are each inspected whole.
    fn check_prompt_view(&mut self, state: &str, text: &str, first: &str) {
        let harness = &mut self.harness;
        show_prompt_view(harness, false);
        // The clicks into the card armed it, so the wheel over it scrolls its own conversation; a
        // pass on another tab disarms it, and the wheel scrolls the page again.
        press_role(harness, Role::Tab, "Pipelines");
        press_role(harness, Role::Tab, "Overview");
        wait_until(harness, "the prompt view's empty state", |harness| has(harness, text));
        for &(width, height, pixels_per_point) in &SMALLEST {
            resize(harness, vec2(width, height), pixels_per_point);
            wait_for_rest(harness);
            for label in [first, PROMPT_BACK] {
                let size = format!("{width:.0}x{height:.0}@{pixels_per_point:.0}x");
                if let Some(problem) = card_button_problem(harness, label) {
                    self.findings.push(format!("{state}-card {size}: {problem}"));
                }
            }
        }
        // The card whole, its title line with the controls among it.
        self.check_at(&format!("{state}-card"), &SMALLEST);
        let harness = &mut self.harness;
        show_prompt_view(harness, true);
        wait_until(harness, "the prompt view's empty state", |harness| has(harness, text));
        self.check_at(&format!("{state}-panel"), &SMALLEST);
    }
}

/// The smallest windows of [`SIZES`]: the side column is at its narrowest in each.
const SMALLEST: [(f32, f32, f32); 2] = [SIZES[0], SIZES[6]];
const PROMPT_BACK: &str = "Back to the conversation";
const PROMPT_NOT_YET: &str = "The prompt is built when the first question is sent.";
const PROMPT_BEFORE: &str = "This conversation started before Code View kept prompts.";
/// The question of the conversation [`keep_older_conversation`] stores.
const KEPT_QUESTION: &str = "Which charges miss an invoice?";

/// Shows the conversation's prompt from the chip's menu, in the expanded panel (the side column's
/// width) when `is_panel`, else in the card. A pull request opens with the assistant as a card.
fn show_prompt_view(harness: &mut Harness<'_, ReviewApp>, is_panel: bool) {
    // A pull request opens on the tab it was left on.
    press_role(harness, Role::Tab, "Overview");
    wait_until(harness, "the assistant's chip", |harness| chips(harness).next().is_some());
    if is_panel && !has_group(harness, "Assistant panel") {
        harness.key_press_modifiers(Modifiers::ALT, egui::Key::A);
        wait_until(harness, "the panel", |harness| has_group(harness, "Assistant panel"));
    }
    if has_group(harness, "Conversation prompt") {
        return;
    }
    // The card sits low in the side column: its chip may be below the window, and what still loads
    // above it moves it.
    settle_background(harness);
    assert!(
        wheel_into_sight(harness, chip),
        "the card's chip is out of reach: {:?}",
        chip(harness)
    );
    open_chip_menu(harness);
    harness.click_at(harness.get_by_label("Show this conversation's prompt").rect());
    wait_until(harness, "the prompt view", |harness| has_group(harness, "Conversation prompt"));
}

/// What is wrong with the card's button labelled `label`, if anything: neither the card's own
/// scrolling nor the wheel over the side column brings it into the window, or it runs past the
/// card's sides. Scroll-to-me moves the scroll areas inside the card, the wheel the side column.
fn card_button_problem(harness: &mut Harness<'_, ReviewApp>, label: &str) -> Option<String> {
    let button = |harness: &Harness<'_, ReviewApp>| {
        harness.get_by_role_and_label(Role::Button, label).rect()
    };
    let mut is_reached = false;
    for _ in 0..2 {
        harness.get_by_role_and_label(Role::Button, label).scroll_to_me();
        wait_for_rest(harness);
        is_reached = wheel_into_sight(harness, button);
        if is_reached {
            break;
        }
    }
    let card = harness.get_by_role_and_label(Role::Group, "Assistant card").rect();
    let rect = button(harness);
    if !is_reached {
        return Some(format!("button \"{label}\" {rect:?} in the card {card:?} is out of reach"));
    }
    (!card.x_range().contains(rect.left()) || !card.x_range().contains(rect.right()))
        .then(|| format!("button \"{label}\" {rect:?} runs past the card {card:?}"))
}

/// "Add me as reviewer", the reviewers card's button on a connection without a token.
const ADD_ME: &str = "Add me as reviewer";
/// Its way to a token, beside or under it.
const ADD_TOKEN: &str = "Add a token";

/// Where the reviewers card's controls run past the card's width, one line each: the reviewer
/// rows span the card's content, and a row of controls wider than that widens the card past the
/// side column, and with it past the window, while no text or control of its own is cut.
fn reviewer_controls_problems(harness: &Harness<'_, ReviewApp>) -> Vec<String> {
    let Some(content) = harness
        .query_all_by(|node| {
            node.role() == Role::ListItem
                && node.label().is_some_and(|label| label.starts_with("Reviewer "))
        })
        .map(|row| row.rect().x_range())
        .next()
    else {
        return vec![String::from("no reviewer row to measure the card by")];
    };
    let inside = content.expand(1.0);
    [ADD_ME, ADD_TOKEN]
        .into_iter()
        .filter_map(|label| {
            let rect = harness.query_by_role_and_label(Role::Button, label)?.rect();
            (!inside.contains(rect.left()) || !inside.contains(rect.right())).then(|| {
                format!("button \"{label}\" {rect:?} runs past the reviewers card {content:?}")
            })
        })
        .collect()
}

/// Brings the button labelled `label` wholly into the window, at rest: where it stands already,
/// else through scroll-to-me, else the wheel. False when none of them gets it there. The page
/// keeps the scroll offset of the overview shown before, which the new overview's content clamps
/// or not by how much of it has arrived, so the button starts above the window, in it or below it
/// from run to run (observed at 960 x 800: y -466 in one run, 615 in the next). Demanding the
/// lower band of [`wheel_into_sight`] wherever it starts fails where the page's scroll range
/// cannot put it there; the band is only the wheel's target.
fn bring_into_window(harness: &mut Harness<'_, ReviewApp>, label: &str) -> bool {
    let rect_of = |harness: &Harness<'_, ReviewApp>| {
        harness.get_by_role_and_label(Role::Button, label).rect()
    };
    let is_shown = |harness: &mut Harness<'_, ReviewApp>| {
        wait_for_rest(harness);
        harness.ctx.content_rect().contains_rect(rect_of(harness))
    };
    if is_shown(harness) {
        return true;
    }
    harness.get_by_role_and_label(Role::Button, label).scroll_to_me();
    is_shown(harness) || wheel_into_sight(harness, rect_of) || is_shown(harness)
}

/// Turns the wheel over the column of the widget at `rect_of` until the widget rests in the
/// window's lower part, clear of the page's header above; false when the column cannot
/// scroll it there. The card sits below a long side column, which egui's scroll-to-me does not
/// move. Each turn is let come to rest before the next look: the scroll glides on.
fn wheel_into_sight(
    harness: &mut Harness<'_, ReviewApp>,
    rect_of: impl Fn(&Harness<'_, ReviewApp>) -> egui::Rect,
) -> bool {
    for _ in 0..40 {
        wait_for_rest(harness);
        let window = harness.ctx.content_rect();
        let band = egui::Rangef::new(
            window.top() + window.height() * 0.4,
            window.bottom() - window.height() * 0.05,
        );
        let rect = rect_of(harness);
        if band.contains(rect.top()) && band.contains(rect.bottom()) {
            return true;
        }
        // Over the card's part in the window (unarmed, it passes the wheel to the page), else
        // over the column's middle; the page's header above takes no wheel.
        let card = harness.query_by_role_and_label(Role::Group, "Assistant card");
        let over = card
            .map(|card| card.rect().intersect(window))
            .filter(egui::Rect::is_positive)
            .unwrap_or(window);
        let x = rect.center().x.clamp(window.left() + 1.0, window.right() - 1.0);
        harness.hover_at(egui::pos2(x, over.center().y));
        let delta = if rect.bottom() > band.max { -200.0 } else { 200.0 };
        harness.event(wheel(delta, egui::TouchPhase::Move, egui::MouseWheelSource::Wheel));
        harness.step();
    }
    false
}

/// Stores a conversation of `connection_id`'s pull request as a version before stored prompts
/// wrote it: a session id and one answered turn, no prompt.
fn keep_older_conversation(paths: &AppPaths, connection_id: &str) {
    let key = PullRequestKey {
        connection_id: connection_id.to_owned(),
        repository_key: REPOSITORY.to_owned(),
        number: NUMBER,
    };
    let mut chats = AssistantChats::load(&chats_dir(paths), &key.storage_key()).expect("chats");
    chats.put(Chat {
        session_id: Some("s-older".to_owned()),
        turns: vec![ChatTurn {
            question: KEPT_QUESTION.to_owned(),
            prompt: KEPT_QUESTION.to_owned(),
            answer: "Those of orders compensated before the dead-letter queue existed.".to_owned(),
            end: TurnEnd::Done,
            ..ChatTurn::default()
        }],
        ..Chat::default()
    });
    chats.snapshot().write().expect("the stored conversation");
}

/// Gives the window `size` points at `pixels_per_point`. The scale goes first, in a frame of its
/// own: in the frame a scale changes, egui takes the window from the frame before, scaled to the
/// new points, instead of the size the harness sends (so 1920 × 1080 at 1x became 960 × 540 at 2x).
#[expect(clippy::float_cmp, reason = "a scale the harness was given back unchanged, not computed")]
fn resize(harness: &mut Harness<'_, ReviewApp>, size: Vec2, pixels_per_point: f32) {
    if harness.ctx.pixels_per_point() != pixels_per_point {
        harness.set_pixels_per_point(pixels_per_point);
        harness.step();
    }
    harness.set_size(size);
}

/// The file tree's row whose path ends with `name`.
fn tree_node<'tree>(
    harness: &'tree Harness<'_, ReviewApp>,
    name: &str,
) -> Option<egui_kittest::Node<'tree>> {
    let (name, suffix) = (name.to_owned(), format!("/{name}"));
    harness
        .query_all_by(move |node| {
            node.role() == Role::TreeItem
                && node.label().is_some_and(|label| label == name || label.ends_with(&suffix))
        })
        .next()
}

/// Replaces the file tree's filter with `text`.
fn filter_tree(harness: &mut Harness<'_, ReviewApp>, text: &str) {
    let field = harness
        .query_all_by_role(Role::TextInput)
        .find(|node| {
            node.accesskit_node()
                .placeholder()
                .is_some_and(|placeholder| placeholder.contains("Filter files"))
                || node.value().is_some_and(|value| !value.is_empty())
        })
        .expect("the file filter");
    let id = field.accesskit_node().id();
    field.focus();
    harness.step();
    harness.key_press_modifiers(Modifiers::COMMAND, egui::Key::A);
    harness.event(egui::Event::Text(text.to_owned()));
    wait_until(harness, &format!("the file filter holding {text:?}"), |harness| {
        harness
            .query_by(|node| node.id() == id)
            .is_some_and(|field| field.value().as_deref() == Some(text))
    });
}

/// Opens the outdated thread's original version from the handler's diff.
fn open_origin(harness: &mut Harness<'_, ReviewApp>) {
    const SHOW_ORIGIN: &str = "Show original version";
    wait_until(harness, "the outdated thread", |harness| {
        harness.query_by_label(SHOW_ORIGIN).is_some() || has(harness, "not shown in this diff")
    });
    settle_background(harness);
    if harness.query_by_label(SHOW_ORIGIN).is_none() {
        harness.click_at(harness.get_by_label_contains("not shown in this diff").rect());
        wait_until(harness, "the outdated card", |harness| {
            harness.query_by_label(SHOW_ORIGIN).is_some()
        });
        settle_background(harness);
    }
    harness.click_at(harness.get_by_label(SHOW_ORIGIN).rect());
    wait_until(harness, "the original version", |harness| has(harness, "Showing the version from"));
}

fn open(harness: &mut Harness<'_, ReviewApp>, connection_id: &str, repository_key: &str) {
    harness.state_mut().navigator.go(Route::PullRequest(PullRequestKey {
        connection_id: connection_id.to_owned(),
        repository_key: repository_key.to_owned(),
        number: NUMBER,
    }));
    harness.step();
}

fn harness(paths: AppPaths, fixture: Fixture) -> Harness<'static, ReviewApp> {
    let builder = Harness::builder().with_size(BASE_SIZE).with_step_dt(1.0 / 60.0);
    let mut harness = app_with(builder, paths, move |connection: Connection, _| {
        Arc::new(Scripted(ClipAuditScript {
            connection_id: connection.id,
            fixture: fixture.clone(),
        }))
    });
    clip_check::install(&harness.ctx);
    harness.state_mut().title_bar.integrate_for_test();
    harness
}

/// Waits until focus mode is on (its strip offers the way out) and the screen is at rest.
fn wait_for_focus_mode(harness: &mut Harness<'_, ReviewApp>) {
    wait_until(harness, "focus mode", |harness| shows(harness, EXIT_HINT));
    wait_for_rest(harness);
}

/// Waits until every row on screen shows its counted lines: a count that lands while the audit
/// hovers a row's cut text moves the row under the pointer. Those of the first [`COUNTED`] rows come
/// from git and must be the ones the other rows list.
fn wait_for_line_counts(harness: &mut Harness<'_, ReviewApp>) {
    wait_until(harness, "the rows' line counts", |harness| {
        harness.query_all_by_label_contains("Counting the lines of").next().is_none()
    });
    let counted: Vec<_> = harness
        .query_all_by(|_| true)
        .filter_map(|node| node.accesskit_node().value())
        .filter(|text| text.contains(" lines changed in "))
        .collect();
    assert!(counted.len() > COUNTED, "counted and listed rows are on screen: {counted:?}");
    assert!(
        counted.windows(2).all(|pair| pair[0] == pair[1]),
        "git counts the lines the other rows list: {counted:?}"
    );
}

/// Waits until no node on screen moved from one frame to the next: the state an audit inspects.
/// Background work may still run (a mirror that never finishes preparing).
fn wait_for_rest(harness: &mut Harness<'_, ReviewApp>) {
    wait_until_still(harness, "the screen", |harness| {
        let rects: Vec<_> = harness
            .query_all_by(|_| true)
            .filter_map(|node| node.accesskit_node().bounding_box())
            .collect();
        Some(rects)
    });
}

/// The long handler, every ninth line changed, some lines far wider than any pane.
fn handler(changed: bool) -> String {
    (0..1_500)
        .map(|index| {
            let edited = changed && index % 9 == 4;
            let value = if edited { index * 3 } else { index };
            if index % 50 == 7 {
                format!("        var compositionKey{index} = new CompositionKey(packageId: order.PackageId, depotId: order.DepotId, region: order.Region, attempt: {value}); // keyed by (PackageId, DepotId) end to end so retries and compensation never pick another invoice\n")
            } else {
                format!("        var step{index} = await handler.ExecuteAsync(order, {value});\n")
            }
        })
        .collect()
}

/// A repository whose feature branch changes the handler twice, a README, an image, a
/// 100,000-line fixture and 3,000 generated clients.
fn create_origin(origin: &Path) -> Fixture {
    let client = |index: usize, version: usize| {
        format!(
            "namespace Generated.Clients;\n\npublic sealed partial class FabrikamLogisticsClient{index} {{ public const int Version = {version}; }}\n"
        )
    };
    let readme = "# Fabrikam Logistics\n\nIssues invoices for every charge.\n\n## Usage\n\nCall `Orchestrator.Start()` once.\n";
    let mut history = History::of(origin);
    history.commit("refs/heads/main", "Add the downloads orchestrator", None);
    history.file(LONG_PATH, handler(false).as_bytes());
    history.file("README.md", readme.as_bytes());
    history.file(IMAGE_PATH, &solid_png(48, [40, 90, 200, 255]));
    for index in 0..GENERATED {
        history.file(&generated_path(index), client(index, 1).as_bytes());
    }

    let feature = "refs/heads/feature";
    let invoices = "Issue an invoice for every successful charge";
    history.commit(feature, invoices, Some("refs/heads/main"));
    let first_try = handler(true).replace("ExecuteAsync(order, 40)", "ExecuteAsync(order, 41)");
    history.file(LONG_PATH, first_try.as_bytes());

    let keyed = "Keep the composition keyed by (PackageId, DepotId) end to end across the downloads orchestrator and its generated clients";
    history.commit(feature, keyed, Some(feature));
    history.file(LONG_PATH, handler(true).as_bytes());
    let readme =
        readme.replace("every charge", "every successful charge, keyed by (PackageId, DepotId)");
    let readme = format!(
        "{readme}\n## Invoices\n\n| Field | Meaning |\n| --- | --- |\n| PackageId | The package bought |\n"
    );
    history.file("README.md", readme.as_bytes());
    history.file(IMAGE_PATH, &solid_png(48, [220, 120, 30, 255]));
    let large = (0..LARGE_LINES).fold(String::new(), |mut text, index| {
        writeln!(
            text,
            "{index},PKG-{:06},DEPOT-{:04},{}.{:02}",
            index * 7 % 1_000_000,
            index % 9_000,
            index % 500,
            index % 100
        )
        .unwrap();
        text
    });
    history.file(LARGE_PATH, large.as_bytes());
    for index in 0..GENERATED {
        history.file(&generated_path(index), client(index, 2).as_bytes());
    }
    let [target, first, head] = <[String; 3]>::try_from(history.write()).expect("three commits");
    Fixture { clone_url: cv_testkit::file_url(origin), target, first, head }
}

/// The origin of a test in `scratch/origin`, which goes with `scratch`. Its repository is built
/// once per test run and copied in as bytes: no test pushes to it.
fn remote(scratch: &ScratchDir) -> Fixture {
    static BUILT: LazyLock<(FolderBytes, Fixture)> = LazyLock::new(|| {
        let folder = ScratchDir::new("clip-audit-origin");
        let fixture = create_origin(folder.path());
        (FolderBytes::read(folder.path()), fixture)
    });
    let root = scratch.path().join("origin");
    BUILT.0.write(&root);
    Fixture { clone_url: cv_testkit::file_url(&root), ..BUILT.1.clone() }
}

fn generated_path(index: usize) -> String {
    format!(
        "generated/clients/fabrikam-logistics/module_{:02}/FabrikamLogisticsClient{index:04}.g.cs",
        index / 100
    )
}

fn connections() -> Vec<Connection> {
    vec![
        connection(CONNECTION, "Contoso Fabrikam Industries Enterprise (dev.azure.com)", true),
        connection(ANONYMOUS, "Contoso Fabrikam Industries Enterprise without a token", false),
        connection(BROKEN, "Northwind Broken Host With An Expired Certificate", true),
        connection(EMPTY, "Tailspin Toys Host Without Any Pull Requests", true),
    ]
}

fn connection(id: &str, name: &str, has_token: bool) -> Connection {
    let base_url = format!("https://dev.azure.com/{ORGANIZATION}");
    Connection {
        name: name.to_owned(),
        organizations: vec![ORGANIZATION.to_owned()],
        token: has_token.then(|| "scripted".to_owned()),
        ..samples::connection(id, ProviderKind::AzureDevOps, &base_url)
    }
}

struct ClipAuditScript {
    connection_id: String,
    fixture: Fixture,
}

fn person(id: &str, name: &str) -> UserIdentity {
    UserIdentity {
        id: id.to_owned(),
        display_name: name.to_owned(),
        login: Some(name.to_lowercase().replace(' ', ".")),
        avatar_url: None,
    }
}

fn at(day: u8, hour: u8) -> Timestamp {
    datetime!(2026-10-01 00:00 UTC)
        + time::Duration::days(i64::from(day))
        + time::Duration::hours(i64::from(hour))
}

const LABELS: [&str; 14] = [
    "needs-review",
    "performance",
    "backend",
    "breaking-change-requires-migration-guide",
    "invoicing",
    "fabrikam-logistics",
    "security-review-required-before-release",
    "eu-west-1",
    "hotfix",
    "database-schema",
    "good first issue",
    "do-not-merge-before-2026-10-31",
    "observability",
    "customer-escalation-CDS-48213",
];

fn labels(count: usize) -> Vec<Label> {
    LABELS
        .iter()
        .take(count)
        .map(|name| Label {
            name: (*name).to_owned(),
            color: Some("0e8a16".to_owned()),
            description: Some(format!("{name}: a label with a description")),
        })
        .collect()
}

fn reviewers() -> Vec<Reviewer> {
    let reviewer = |id: &str, name: &str, vote: ReviewVote, is_required: bool, is_group: bool| {
        Reviewer { identity: person(id, name), vote, is_required, is_group }
    };
    vec![
        reviewer(
            "g1",
            "[Fabrikam-Industries-Enterprise-Platform]\\Fabrikam Logistics Platform Reviewers (Backend Services)",
            ReviewVote::None,
            true,
            true,
        ),
        reviewer(
            "r1",
            "Maximiliane Theodora von Hohenzollern-Sigmaringen",
            ReviewVote::Approved,
            true,
            false,
        ),
        reviewer(
            "r2",
            "Bartholomew Fitzgerald-Okonkwo",
            ReviewVote::ApprovedWithSuggestions,
            false,
            false,
        ),
        reviewer("r3", "Anastasia Konstantinopoulou", ReviewVote::WaitingForAuthor, false, false),
        reviewer("r4", "Jean-Baptiste Emmanuel Zorg", ReviewVote::ChangesRequested, false, false),
        reviewer("r5", "Siobhán Ní Mhaolchatha", ReviewVote::None, false, false),
        reviewer(
            "g2",
            "[Fabrikam-Industries-Enterprise-Platform]\\Security Champions",
            ReviewVote::None,
            true,
            true,
        ),
        reviewer(
            "r6",
            "Wolfeschlegelsteinhausenbergerdorff Hubert",
            ReviewVote::Approved,
            false,
            false,
        ),
    ]
}

/// Row `index` of a list. All rows share the fixture's comparison, so only the first [`COUNTED`]
/// leave their lines to the count from git; the others list the same numbers ([`changes`]). Every
/// row counting for itself read the 3,004 files once per row.
fn listed(repository_key: &str, index: usize) -> PullRequestSummary {
    let diff_stat = if index < COUNTED { DiffStat::default() } else { changes() };
    PullRequestSummary { diff_stat, ..summary(NUMBER - index as u64 * 37, repository_key, index) }
}

/// What the fixture's feature branch changes ([`create_origin`]); [`wait_for_line_counts`] holds
/// it against the count from git.
fn changes() -> DiffStat {
    DiffStat::new(103_174, 3_168, 3_004)
}

fn summary(number: u64, repository_key: &str, index: usize) -> PullRequestSummary {
    let titles = [
        TITLE,
        "Move the regional registries to the new signing keys and rotate every service principal that publishes container images",
        "Fix",
        "Speed up the composition lookup by caching (PackageId, DepotId) pairs across requests without leaking memory under load",
    ];
    PullRequestSummary {
        title: titles[index % titles.len()].to_owned(),
        author: person("a1", "Maximiliane Theodora von Hohenzollern-Sigmaringen"),
        is_draft: index % 5 == 3,
        source_branch: SOURCE_BRANCH.to_owned(),
        target_branch: TARGET_BRANCH.to_owned(),
        created_at: at(2, 9),
        updated_at: Some(at(17, 15)),
        web_url: format!(
            "https://dev.azure.com/{ORGANIZATION}/_git/repository/pullrequest/{number}"
        ),
        labels: labels([14, 3, 0, 8][index % 4]),
        reviewers: reviewers(),
        checks: Some(
            [RunStatus::Failed, RunStatus::Running, RunStatus::Succeeded, RunStatus::Queued]
                [index % 4],
        ),
        ..samples::summary(repository_key, number)
    }
}

/// Markdown with every block the description renders: headings, lists, a table, code, a quote and
/// a link far longer than any column.
const DESCRIPTION: &str = "## Description\n\
Every successful charge now issues an invoice. Composition is keyed by `(PackageId, DepotId)` end to end, so retries and compensation never pick another invoice.\n\n\
### Changes\n\
- Fewer allocations in `OrderFabrikamShipmentHandlerWithRetriesAndCompensation.ExecuteAsync`\n\
- [x] Migration guide written\n\
- [ ] Load test in eu-west-1\n\n\
| Area | Before | After |\n| --- | --- | --- |\n| Invoices per charge | 0 or 1 | exactly 1 |\n| Lookup | 120 ms | 4 ms |\n\n\
```csharp\nvar compositionKey = new CompositionKey(packageId: order.PackageId, depotId: order.DepotId, region: order.Region, attempt: attempt); // keyed end to end\n```\n\n\
> Rollback: revert this pull request and run the compensation job for every order since the deployment.\n\n\
See https://dev.azure.com/Fabrikam-Industries-Enterprise-Platform/Fabrikam%20Logistics%20Platform/_workitems/edit/48213?view=history&fullScreen=true for the full history.";

fn comment(id: &str, author: &str, body: &str, day: u8) -> ThreadComment {
    ThreadComment {
        id: id.to_owned(),
        author: person(id, author),
        body: body.to_owned(),
        created_at: at(day, 10),
        updated_at: None,
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "fixture data: one thread per kind of row the audit draws"
)]
fn threads(fixture: &Fixture) -> Vec<ReviewThread> {
    let anchor = |line: u32| ThreadAnchor {
        path: LONG_PATH.to_owned(),
        old_path: None,
        old_line: None,
        new_line: Some(line),
        range: None,
    };
    let long = "Should the compensation also run when the invoice service answers with 409 Conflict? Today we retry three times, then give up silently, which leaves the order without an invoice and nobody notices until month end. A dead-letter queue with an alert would make this visible: https://learn.microsoft.com/en-us/azure/service-bus-messaging/service-bus-dead-letter-queues";
    let outdated = ReviewThread {
        is_outdated: true,
        origin: Some(ThreadOrigin {
            base_sha: Some(fixture.target.clone()),
            head_sha: fixture.first.clone(),
            anchor: anchor(41),
            diff_hunk: None,
            web_url: Some(format!(
                "https://dev.azure.com/{ORGANIZATION}/_git/repository/pullrequest/{NUMBER}?discussionId=9"
            )),
        }),
        ..samples::thread(
            "9",
            ThreadStatus::Active,
            Some(ThreadAnchor { new_line: None, ..anchor(41) }),
            vec![comment(
                "c9",
                "Anastasia Konstantinopoulou",
                "Is 41 the right attempt count here, or should it come from the retry policy settings?",
                4,
            )],
        )
    };
    vec![
        samples::thread(
            "1",
            ThreadStatus::Active,
            Some(anchor(5)),
            vec![
                comment("c1", "Bartholomew Fitzgerald-Okonkwo", long, 3),
                comment(
                    "c2",
                    "Maximiliane Theodora von Hohenzollern-Sigmaringen",
                    "Good point. I added a dead-letter queue and an alert on its length.",
                    4,
                ),
            ],
        ),
        samples::thread(
            "2",
            ThreadStatus::Resolved,
            Some(anchor(58)),
            vec![comment(
                "c3",
                "Jean-Baptiste Emmanuel Zorg",
                "Nit: `compositionKey58` is never read.",
                5,
            )],
        ),
        outdated,
        samples::thread(
            "3",
            ThreadStatus::Active,
            None,
            vec![comment(
                "c4",
                "Wolfeschlegelsteinhausenbergerdorff Hubert",
                "Deployed to the staging slot fabrikam-logistics-orchestrator-staging-eu-west-1-blue; invoices look right.",
                6,
            )],
        ),
        ReviewThread {
            is_system: true,
            can_reply: false,
            can_resolve: false,
            ..samples::thread(
                "4",
                ThreadStatus::Active,
                None,
                vec![comment(
                    "c5",
                    "Maximiliane Theodora von Hohenzollern-Sigmaringen",
                    "Maximiliane Theodora von Hohenzollern-Sigmaringen updated the pull request status to Active and added [Fabrikam-Industries-Enterprise-Platform]\\Fabrikam Logistics Platform Reviewers (Backend Services) as a required reviewer",
                    2,
                )],
            )
        },
    ]
}

fn job(id: &str, name: &str, status: RunStatus, minutes: (u8, u8), log: bool) -> PipelineJob {
    let started = (status != RunStatus::Queued)
        .then(|| at(17, 9) + time::Duration::minutes(i64::from(minutes.0)));
    let finished = status
        .is_finished()
        .then(|| at(17, 9) + time::Duration::minutes(i64::from(minutes.1)))
        .filter(|_| started.is_some());
    PipelineJob {
        id: id.to_owned(),
        name: name.to_owned(),
        status,
        started_at: started,
        finished_at: finished,
        log_id: log.then(|| format!("log-{id}")),
        web_url: Some(format!(
            "https://dev.azure.com/{ORGANIZATION}/_build/results?buildId=20261019&view=logs&j={id}"
        )),
        reruns: if status == RunStatus::Failed {
            vec![RerunAction::new(RerunKind::Job, id)]
        } else {
            Vec::new()
        },
        attempt: 1,
        ..PipelineJob::default()
    }
}

fn stage(id: &str, name: &str, after: &[&str], children: Vec<PipelineJob>) -> PipelineJob {
    let status = RunStatus::combined(children.iter().map(|job| job.status));
    let reruns = if status == RunStatus::Failed {
        vec![
            RerunAction::new(RerunKind::StageFailed, id),
            RerunAction::new(RerunKind::StageAll, id),
        ]
    } else {
        Vec::new()
    };
    PipelineJob {
        id: id.to_owned(),
        name: name.to_owned(),
        status,
        started_at: children.iter().filter_map(|job| job.started_at).min(),
        finished_at: children.iter().filter_map(|job| job.finished_at).max(),
        depends_on: after.iter().map(|before| (*before).to_owned()).collect(),
        children,
        reruns,
        attempt: 1,
        ..PipelineJob::default()
    }
}

fn stages() -> Vec<PipelineJob> {
    use RunStatus::*;
    let retried = PipelineJob {
        attempt: 3,
        previous_attempts: vec![
            PipelineAttempt {
                number: 1,
                source: review_core::AttemptSource::Lazy("attempt-1".to_owned()),
            },
            PipelineAttempt {
                number: 2,
                source: review_core::AttemptSource::Lazy("attempt-2".to_owned()),
            },
        ],
        ..job("retried", RETRIED_JOB, Failed, (20, 104), true)
    };
    vec![
        stage(
            "build",
            "Build and unit test all backend services (Release, x64, .NET 10, analyzers as errors)",
            &[],
            vec![
                job(
                    "restore",
                    "Restore NuGet packages from the internal feed (fabrikam-logistics-packages)",
                    Succeeded,
                    (0, 3),
                    true,
                ),
                job(
                    "compile",
                    "Compile the solution with analyzers as errors",
                    Succeeded,
                    (3, 14),
                    true,
                ),
                job("unit", "Unit tests", Succeeded, (14, 19), true),
            ],
        ),
        stage(
            "integration",
            "Integration tests against the staging database cluster (eu-west-1)",
            &["build"],
            vec![
                retried,
                job(
                    "contract",
                    "Consumer-driven contract tests for the invoicing API",
                    Succeeded,
                    (20, 31),
                    true,
                ),
                job("smoke", "Smoke", Succeeded, (20, 22), true),
            ],
        ),
        stage(
            "publish",
            "Publish signed container images to the regional registries",
            &["integration"],
            vec![
                job("waiting", WAITING_JOB, Queued, (0, 0), false),
                job("sbom", "Generate the software bill of materials", Skipped, (0, 0), false),
            ],
        ),
    ]
}

fn runs() -> Vec<PipelineRun> {
    let run =
        |id: &str, name: &str, status: RunStatus, description: &str, has_jobs: bool| PipelineRun {
            id: id.to_owned(),
            name: name.to_owned(),
            status,
            description: Some(description.to_owned()),
            web_url: Some(format!(
                "https://dev.azure.com/{ORGANIZATION}/_build/results?buildId={id}"
            )),
            started_at: Some(at(17, 9)),
            finished_at: status.is_finished().then(|| at(17, 11)),
            has_jobs,
            is_head: true,
            reruns: if status == RunStatus::Failed && has_jobs {
                vec![RerunAction::new(RerunKind::RunFailed, id)]
            } else {
                Vec::new()
            },
        };
    vec![
        run(
            "20261019",
            RUN,
            RunStatus::Failed,
            &format!("Triggered by {SOURCE_BRANCH} for refs/pull/{NUMBER}/merge"),
            true,
        ),
        run(
            "status-1",
            "Security scan: container images and third-party dependencies (Defender for DevOps)",
            RunStatus::Succeeded,
            "No vulnerabilities above the configured threshold in 1,284 packages",
            false,
        ),
        run(
            "status-2",
            "Code coverage",
            RunStatus::Neutral,
            "Coverage 81.4 % (-0.2 %) across 3,000 changed files and 100,000 changed lines",
            false,
        ),
    ]
}

fn log_text() -> String {
    let mut text = String::new();
    for index in 0..2_000 {
        match index % 40 {
            0 => writeln!(text, "##[section]Starting: {RETRIED_JOB} step {index}").unwrap(),
            7 => writeln!(text, "\u{1b}[31mFAILED\u{1b}[0m FabrikamLogistics.Orchestrator.IntegrationTests.InvoiceIssuedForEveryChargeWhenCompositionIsKeyedByPackageAndDepot(attempt: {index}) Expected exactly 1 invoice for order 7f3c2a9e-1b4d-4e8f-9a6c-2d5e8f1b3c7a in region eu-west-1 but found 0 after 3 retries; compensation did not run because the dead-letter queue fabrikam-logistics-invoices-dlq was not configured on the staging namespace").unwrap(),
            _ => writeln!(text, "2026-10-18T09:{:02}:{:02}.1234567Z \u{1b}[32mPASS\u{1b}[0m test {index}", index / 60 % 60, index % 60).unwrap(),
        }
    }
    text
}

static CAPABILITIES: LazyLock<Capabilities> = LazyLock::new(|| Capabilities {
    votes: vec![
        ReviewVote::Approved,
        ReviewVote::ApprovedWithSuggestions,
        ReviewVote::WaitingForAuthor,
        ReviewVote::ChangesRequested,
        ReviewVote::None,
    ],
    merge_strategies: MergeStrategy::ALL.to_vec(),
    labels: review_core::LabelSupport::FreeText,
    running_logs: review_core::RunningLogs::Growing,
    ..cv_testkit::provider::CAPABILITIES.clone()
});

#[async_trait]
impl Script for ClipAuditScript {
    fn capabilities(&self) -> &Capabilities {
        &CAPABILITIES
    }

    async fn current_user(&self) -> Result<UserIdentity> {
        Ok(person("a1", "Maximiliane Theodora von Hohenzollern-Sigmaringen"))
    }

    async fn git_remote(&self, repo: &str) -> Result<GitRemote> {
        if repo == SLOW_REPOSITORY {
            std::future::pending::<()>().await;
        }
        Ok(GitRemote { clone_url: self.fixture.clone_url.clone(), authorization_header: None })
    }

    async fn rows(&self, ask: &ListAsk) -> Result<Vec<PullRequestSummary>> {
        match self.connection_id.as_str() {
            SLOW => std::future::pending().await,
            BROKEN => Err(ProviderError::Network(format!(
                "error sending request for url (https://dev.azure.com/{ORGANIZATION}/_apis/git/pullrequests?searchCriteria.status=active&api-version=7.1): certificate has expired"
            ))),
            EMPTY | ANONYMOUS => Ok(Vec::new()),
            _ => {
                let repository = ask.repository.as_deref().unwrap_or(REPOSITORY);
                Ok((0..LISTED).map(|index| listed(repository, index)).collect())
            }
        }
    }

    async fn pull_request(&self, repo: &str, number: u64) -> Result<PullRequestDetail> {
        let mut summary = summary(number, repo, 0);
        summary.labels = labels(LABELS.len());
        Ok(PullRequestDetail {
            summary,
            description: DESCRIPTION.to_owned(),
            target_sha: self.fixture.target.clone(),
            head_sha: self.fixture.head.clone(),
            git_fetch_refs: vec!["refs/heads/feature".to_owned(), "refs/heads/main".to_owned()],
            ..samples::detail(repo, number)
        })
    }

    async fn merge_policy(&self, _repo: &str, _target_branch: &str) -> Result<MergePolicy> {
        let allowed = vec![MergeStrategy::Merge, MergeStrategy::Squash, MergeStrategy::Rebase];
        Ok(MergePolicy::reported(allowed, Some(MergeStrategy::Squash)).with_settings_url(Some(
            format!("https://dev.azure.com/{ORGANIZATION}/_settings/repositories"),
        )))
    }

    async fn threads(&self, _repo: &str, _number: u64) -> Result<Vec<ReviewThread>> {
        Ok(threads(&self.fixture))
    }

    async fn linked_references(&self, repo: &str, _number: u64) -> Result<Vec<ItemRef>> {
        Ok(vec![
            ItemRef {
                kind: ItemKind::WorkItem,
                repository_key: ORGANIZATION.to_owned(),
                number: 48_213,
            },
            ItemRef {
                kind: ItemKind::PullRequest,
                repository_key: repo.to_owned(),
                number: 74_001,
            },
        ])
    }

    async fn linked_items(&self, references: &[ItemRef]) -> Result<Vec<LinkedItem>> {
        Ok(references
            .iter()
            .map(|reference| LinkedItem {
                reference: reference.clone(),
                kind: reference.kind,
                repository_key: reference.repository_key.clone(),
                title: "Customers are charged but receive no invoice when the composition lookup races the compensation job in eu-west-1".to_owned(),
                state: LinkedState::Open,
                state_label: "Active".to_owned(),
                checks: Some(RunStatus::Failed),
                item_type: (reference.kind == ItemKind::WorkItem).then(|| "Customer Escalation Bug".to_owned()),
                web_url: format!("https://dev.azure.com/{ORGANIZATION}/_workitems/edit/{}", reference.number),
            })
            .collect())
    }

    async fn available_labels(&self, _repo: &str) -> Result<Vec<Label>> {
        Ok(labels(LABELS.len()))
    }

    async fn pipeline_runs(&self, _repo: &str, _number: u64) -> Result<Vec<PipelineRun>> {
        Ok(runs())
    }

    async fn pipeline_jobs(
        &self,
        _repo: &str,
        _number: u64,
        run_id: &str,
    ) -> Result<Vec<PipelineJob>> {
        Ok(if run_id == "20261019" { stages() } else { Vec::new() })
    }

    async fn pipeline_attempt(
        &self,
        _repo: &str,
        _number: u64,
        _run_id: &str,
        target: &str,
    ) -> Result<PipelineJob> {
        let number = if target == "attempt-1" { 1 } else { 2 };
        Ok(PipelineJob {
            attempt: number,
            ..job(target, RETRIED_JOB, RunStatus::Failed, (20, 50), true)
        })
    }

    async fn download_log(
        &self,
        _repo: &str,
        _number: u64,
        _log_id: &str,
        sink: &mut (dyn AsyncWrite + Unpin + Send),
    ) -> Result<()> {
        sink.write_all(log_text().as_bytes())
            .await
            .map_err(|error| ProviderError::Local(error.to_string()))
    }

    async fn rerun(
        &self,
        _repo: &str,
        _number: u64,
        _run_id: &str,
        _action: &RerunAction,
    ) -> Result<()> {
        Ok(())
    }
}
