//! Request budget: drives the real app headless (`egui_kittest`) against a mock GitLab that counts
//! every request by method and path template, and a local bare git repository as the mirror's
//! remote. Time is simulated through egui's input time, so minutes pass in seconds.
//!
//! `cargo test -p review-app --bin CodeView app::request_budget -- --nocapture --test-threads=1`
//! prints a report per screen and endpoint. No network, no real token: the token below only ever
//! reaches the mock.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use review_core::http::ProbeState;
use review_core::{Connection, ProviderKind};
use review_store::{AppPaths, AppSettings, ConnectionStore};
use serde_json::{Value, json};
use wiremock::{Request, Respond, ResponseTemplate};

use super::ReviewApp;
use super::gitlab_mock::{diff_stats_summaries, user};
use super::mock_host::MockHost;
use super::recording::{Recorder, iids, template};
use super::relay::Hold;
use super::startup;
use super::walkthrough::{
    self, LIMIT, NeighbourWrites, SharingWindow, click_first, filter_checks, has,
    long_session_builder, paint_while_hidden, pump, restore_unfocused, saved_paths, scroll_list,
    set_focus, set_minimized, wait_idle, wait_until_unsettled,
};
use cv_lists::pull_request_list::LIST_INTERVAL;
use cv_runtime::cache::page_cache::REVISIT_FRESH;
use cv_runtime::lists::policy::{Schedule, UNSEEN_INTERVAL};
use cv_runtime::route::{PullRequestKey, Route};
use cv_shell::attention::{Attention, PAUSE};
use cv_testkit::{Clicks, ScratchDir, fast_import, file_url, git_in, samples};

const MOCK_TOKEN: &str = "glpat-mock-only";
const PROJECT: &str = "group/app";
const PROJECT_ID: u64 = 42;
const IID: u64 = 7;
const PIPELINE_ID: u64 = 1001;
/// The first of the older pipelines, numbered upwards from here.
const OLDER_PIPELINE_ID: u64 = 901;

#[test]
fn browsing_300_files_stays_within_the_request_budget() {
    run_scenario(300);
}

#[test]
fn browsing_3000_files_stays_within_the_request_budget() {
    run_scenario(3000);
}

/// "First file" opens the Files tab on a file's diff, read from the local mirror like the folder
/// view's: no request beyond the live-update probe and no git fetch.
#[test]
fn files_tab_opening_on_the_first_file() {
    let fixture = Fixture::new("first-file", 300);
    let mut harness = fixture.harness();
    harness.state_mut().services.settings.files_start = review_store::FilesStart::FirstFile;
    harness.state_mut().navigator.go(Route::PullRequest(fixture.key()));
    wait_until_unsettled(&mut harness, "the overview", |harness| has(harness, "Budget scenario"));
    wait_idle(&mut harness);
    let files_label = format!("Files ({})", cv_widgets::numbers::group_digits(300));
    wait_until_unsettled(&mut harness, "the file list", |harness| {
        harness.query_by_label(&files_label).is_some()
    });
    wait_idle(&mut harness);
    let fetches = fixture.git_fetches();
    // The probe goes out 30 s after the last one, so a window that opens right after a probe holds
    // exactly the next one, wherever the page load left the schedule.
    fixture.recorder.enter("Until a probe");
    wait_until_unsettled(&mut harness, "a live-update probe", |_| {
        fixture.recorder.endpoints("Until a probe").contains_key(PROBE_APPROVALS)
    });
    wait_background_idle_without_frames(&harness);
    fixture.recorder.enter("Files, first file (30 s)");
    let started = harness_time(&harness);
    harness.click_at(harness.get_by_label(&files_label).rect());
    wait_in_real_time(&mut harness, "the first file's diff", |harness| {
        assert!(!has(harness, "300 changed files"), "the folder view showed before the first file");
        has(harness, "Diff of ")
    });
    let shown_after = harness_time(&harness) - started;
    assert!(shown_after < 30.0, "the first file's diff took {shown_after} s of the 30 s window");
    pump(&mut harness, 30.0 - shown_after);
    wait_background_idle_without_frames(&harness);
    let hits = fixture.recorder.endpoints("Files, first file (30 s)");
    assert_eq!(
        hits.get(PROBE_APPROVALS).copied(),
        Some(1),
        "one live-update probe per 30 s: {hits:?}"
    );
    // The overview kept behind the page may relist at its interval within the window (at most one
    // beat); every other request is the page's.
    assert_kept_beats(&hits, 30.0);
    let page_reads: usize =
        hits.iter().filter(|(endpoint, _)| !is_kept_listing(endpoint)).map(|(_, hits)| hits).sum();
    assert_eq!(page_reads, 3, "the diff comes from the git mirror; only the probe asks: {hits:?}");
    assert_eq!(fixture.git_fetches(), fetches, "no git fetch for the first file");
}

/// Threads of the merge request; every second one sits on a line of a changed file.
const THREADS: usize = 12;

/// Each live-update probe asks for the approvals once (with the merge request and its reviewers).
const PROBE_APPROVALS: &str = "GET /api/v4/projects/:project/merge_requests/:id/approvals";

/// The window's rules: an unfocused window that is still visible keeps the lists in use current
/// (the overview kept behind the merge request page loads at its interval, D10); the pull request
/// page's pipelines wait for the focus and catch up once; user actions pass.
#[test]
fn an_unfocused_visible_window_keeps_its_lists_current_and_holds_the_rest() {
    let fixture = Fixture::new("unfocused", 30);
    let mut harness = fixture.harness();
    open_pipelines(&mut harness, &fixture);
    // From the frame that sent a load of the kept overview on, 300 s hold exactly two more: each
    // 120 s to 132 s after the one before. Landed frames from that anchor to the Refresh below
    // fix every phase's simulated time on every machine (point 7 of the fix round: a slow machine
    // stepped more frames in the waits, and the Refresh met the third beat).
    let anchor = wait_for_listing(&mut harness, &fixture, "kept overview");

    // A full live interval passes, so the pipeline refresh is due while the window is unfocused.
    set_focus(&mut harness, false);
    fixture.recorder.enter("unfocused");
    pump_landed(&mut harness, 300.0);
    let hits = fixture.recorder.endpoints("unfocused");
    assert_eq!(hits.get(GROUP_LISTING).copied(), Some(2), "the kept overview: {hits:?}");
    let pipelines = "GET /api/v4/projects/:project/merge_requests/:id/pipelines".to_owned();
    assert_eq!(hits.get(&pipelines), None, "the pipelines wait for the focus: {hits:?}");
    assert_eq!(hits.get(PROBE_APPROVALS), None, "so does the live probe: {hits:?}");

    fixture.recorder.enter("refocused");
    set_focus(&mut harness, true);
    pump_landed(&mut harness, 2.0);
    let hits = fixture.recorder.endpoints("refocused");
    let jobs = "GET /api/v4/projects/:id/pipelines/:id/jobs".to_owned();
    assert_eq!(
        hits.get(&pipelines).copied(),
        Some(1),
        "one catch-up refresh of the runs: {hits:?}"
    );
    assert_eq!(
        hits.get(&jobs).copied(),
        Some(1),
        "one catch-up refresh of the running run's jobs: {hits:?}"
    );

    // User actions are never paused: a Refresh clicked just before the window lost focus still goes
    // out, although its request starts in an unfocused frame. A load of the kept list due at the
    // revisit lands before the click, so the Refresh is one listing of its own (a Refresh during a
    // running load would not join it: it goes out once that load landed). The click comes about
    // 306 s after the anchor, well before the third beat (360 s at the earliest).
    harness.state_mut().navigator.go(Route::MyPullRequests);
    pump_landed(&mut harness, 3.0);
    let since = harness_time(&harness) - anchor;
    let third_beat = 3.0 * LIST_INTERVAL.as_secs_f64();
    assert!(since + 2.0 < third_beat, "the Refresh {since} s after the anchor meets a beat");
    fixture.recorder.enter("user refresh");
    harness.click_at(harness.get_by_label("Refresh (F5)").rect());
    landed_frame(&mut harness);
    set_focus(&mut harness, false);
    pump_landed(&mut harness, 1.0);
    let hits = fixture.recorder.endpoints("user refresh");
    assert_eq!(hits.get("GET /api/v4/groups/group/merge_requests").copied(), Some(1), "{hits:?}");
}

/// D10: a minimized window keeps its leased lists current at the slow interval (300 s, ours; the
/// overview's card here) and nothing sooner; restored, it loads what is older than its normal
/// interval (120 s, ours) once, staggered, and then keeps the normal interval.
#[test]
fn a_minimized_window_refreshes_slowly_and_catches_up_on_return() {
    let fixture = Fixture::new("minimized", 30);
    let mut harness = fixture.harness();
    wait_until_unsettled(&mut harness, "the pull request list", |harness| {
        has(harness, "Change 27")
    });
    wait_idle(&mut harness);
    // From a load on, the slow interval is 300 s to 330 s.
    wait_for_listing(&mut harness, &fixture, "shown");
    // The window's frames from here on run `App::logic` alone, as eframe runs a minimized window
    // (`walkthrough::step`): the page draws nothing and leases its cards only through its keep.
    set_minimized(&mut harness, true);
    fixture.recorder.enter("minimized");
    // 10 s clear of the slow interval's edge: the listing reached the host a few frames after its
    // ask.
    pump(&mut harness, UNSEEN_INTERVAL.as_secs_f64() - 10.0);
    wait_background_idle_without_frames(&harness);
    let early = fixture.recorder.endpoints("minimized");
    assert_eq!(early.get(GROUP_LISTING), None, "nothing before the slow interval: {early:?}");
    // 460 s minimized: the slow load at 300 s to 330 s, the next not before 600 s; the card is
    // older than its normal interval at the return.
    pump(&mut harness, 170.0);
    wait_background_idle_without_frames(&harness);
    let minimized = fixture.recorder.endpoints("minimized");
    let journal = fixture.journal();
    assert_eq!(
        minimized.get(GROUP_LISTING).copied(),
        Some(1),
        "one slow load: {minimized:?}{journal}"
    );

    fixture.recorder.enter("restored");
    set_minimized(&mut harness, false);
    pump(&mut harness, 60.0);
    wait_background_idle_without_frames(&harness);
    let restored = fixture.recorder.endpoints("restored");
    assert_eq!(restored.get(GROUP_LISTING).copied(), Some(1), "caught up once: {restored:?}");
}

/// How long a sign-in of the scripted Azure CLI lasts: longer than the renewal's timer (40 min),
/// as an Entra token of up to an hour is.
const SIGN_IN_LASTS: Duration = Duration::from_mins(45);

/// The scripted Azure CLI and Azure DevOps host of
/// [`an_azure_cli_sign_in_that_lapses_while_minimized_keeps_its_list_current`]: each sign-in the
/// CLI hands out lasts [`SIGN_IN_LASTS`] on the app's clock, and the host lists only for a sign-in
/// that has not lapsed. The tokens look like the Azure CLI's (they are renewed) but name no expiry,
/// so only the renewal's timer renews them.
#[derive(Clone, Default)]
struct SignIns {
    /// The app's clock, once the app runs; before that, its time zero.
    clock: Arc<std::sync::OnceLock<Arc<dyn review_core::Clock>>>,
    /// When each sign-in handed out lapses, on the app's monotonic clock.
    lapses: Arc<Mutex<BTreeMap<String, Duration>>>,
    /// When the host listed for a valid sign-in, and how many listings it refused.
    listed: Arc<Mutex<(Vec<Duration>, usize)>>,
}

impl SignIns {
    fn now(&self) -> Duration {
        self.clock.get().map_or(Duration::ZERO, |clock| clock.mono())
    }

    fn issue(&self) -> String {
        let mut lapses = self.lapses.lock().unwrap_or_else(PoisonError::into_inner);
        let token = format!("eyJscripted.{}.signature", lapses.len());
        lapses.insert(token.clone(), self.now() + SIGN_IN_LASTS);
        token
    }

    fn list(
        &self,
        token: Option<&str>,
    ) -> review_core::Result<Vec<review_core::PullRequestSummary>> {
        let now = self.now();
        let lapses = self.lapses.lock().unwrap_or_else(PoisonError::into_inner);
        let is_valid = token.and_then(|token| lapses.get(token)).is_some_and(|lapse| now < *lapse);
        let mut listed = self.listed.lock().unwrap_or_else(PoisonError::into_inner);
        if !is_valid {
            listed.1 += 1;
            let path = "/_apis/git/pullrequests".to_owned();
            return Err(review_core::ProviderError::Status {
                status: 401,
                path,
                body: String::new(),
            });
        }
        listed.0.push(now);
        Ok(Vec::new())
    }

    fn listed(&self) -> (Vec<Duration>, usize) {
        self.listed.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

/// Azure DevOps as [`SignIns`] answers it, for the token of `connection`.
struct SignedInHost {
    sign_ins: SignIns,
    connection: Connection,
}

#[async_trait::async_trait]
impl cv_testkit::provider::Script for SignedInHost {
    async fn rows(
        &self,
        _ask: &review_core::listing::ListAsk,
    ) -> review_core::Result<Vec<review_core::PullRequestSummary>> {
        self.sign_ins.list(self.connection.token())
    }
}

/// Regression (the renewal proof the round before, schedule-fix3, left open): the hidden window's
/// renewal of Azure CLI sign-ins (`App::logic` calls `SettingsPage::renew_sign_ins`) had no test
/// through the app. A minimized window whose sign-in lapses while it stays minimized renews it
/// from the Azure CLI (scripted here, never the real `az`), and its list keeps loading: no listing
/// is refused, and one goes out after the first sign-in lapsed.
#[test]
fn an_azure_cli_sign_in_that_lapses_while_minimized_keeps_its_list_current() {
    let scratch = ScratchDir::new("cli-renewal-minimized");
    let sign_ins = SignIns::default();
    let azure = Connection {
        organizations: vec!["contoso".into()],
        token: Some(sign_ins.issue()),
        ..samples::connection(
            "ado",
            ProviderKind::AzureDevOps,
            ProviderKind::AzureDevOps.default_base_url().expect("a cloud platform"),
        )
    };
    let host = sign_ins.clone();
    let mut harness = walkthrough::app_with(
        long_session_builder(),
        saved_paths(&scratch, &[azure]),
        move |connection, _| {
            let sign_ins = host.clone();
            Arc::new(cv_testkit::provider::Scripted(SignedInHost { sign_ins, connection }))
        },
    );
    let clock = harness.state().services.clock.clone();
    assert!(sign_ins.clock.set(clock).is_ok(), "the app's clock, set once");
    let cli = sign_ins.clone();
    let settings = &mut harness.state_mut().settings;
    settings.script_azure_cli(move || std::future::ready(Ok(cli.issue())));
    settings.set_cli_tools(cv_settings::onboarding::CliTools { github: false, azure: true });
    // The first frame with the Azure CLI renews the stored sign-in.
    pump(&mut harness, 2.0);
    wait_idle(&mut harness);
    let first = sign_ins.lapses.lock().unwrap_or_else(PoisonError::into_inner).len();
    assert_eq!(first, 2, "the stored sign-in and the first renewal's");
    let lapsed = sign_ins.now() + SIGN_IN_LASTS;

    // A minute a frame, each frame's loads and renewal landed before the next (`App::logic`
    // alone, `walkthrough::step`), for 55 min: past the renewal's timer and the first sign-in.
    set_minimized(&mut harness, true);
    let started = harness_time(&harness);
    for minute in 1..=55 {
        harness.input_mut().time = Some(started + f64::from(minute) * 60.0);
        walkthrough::frame_and_land(&mut harness);
        wait_background_idle_without_frames(&harness);
        walkthrough::frame_and_land(&mut harness);
    }
    let (listed, refused) = sign_ins.listed();
    assert_eq!(refused, 0, "no listing went out with a lapsed sign-in: {listed:?}");
    assert!(
        listed.iter().any(|at| *at > lapsed),
        "the list loaded after the first sign-in lapsed at {lapsed:?}: {listed:?}"
    );
}

/// Regression (startup-unfocused-and-cli-hold, the start-up half): an app started behind other
/// windows (from a terminal, by the browser extension) waited for the focus before its lists
/// loaded. A visible window loads them focused or not. kittest's first frames are focused, so the
/// connection is held from the app's construction until the window lost the focus: the lists'
/// first decision to load is an unfocused one.
#[test]
fn a_start_in_the_background_loads_the_lists() {
    let fixture = Fixture::new("background-start", 30);
    fixture.recorder.enter("started");
    let (paths, held) = (fixture.paths.clone(), fixture.connection_id.clone());
    let mut harness = startup::first_frames(long_session_builder(), move |creation| {
        let mut app = ReviewApp::new(creation, paths, cv_providers::create_provider);
        app.services.lists.hold(&held);
        app
    });
    harness.state_mut().attention = Attention::without_pauses();
    set_focus(&mut harness, false);
    assert_eq!(fixture.recorder.endpoints("started").get(GROUP_LISTING), None, "held");
    harness.state_mut().services.lists.release(&fixture.connection_id);
    wait_until_unsettled(&mut harness, "the pull request list", |harness| {
        has(harness, "Change 27")
    });
    wait_background_idle_without_frames(&harness);
    let started = fixture.recorder.endpoints("started");
    assert_eq!(started.get(GROUP_LISTING).copied(), Some(1), "one listing: {started:?}");
}

/// The navigation entry of the list shown, clicked again, refreshes it like F5: the owner's load,
/// at once, also while the list is fresh.
#[test]
fn a_click_on_the_shown_lists_entry_refreshes_it() {
    let fixture = Fixture::new("entry-click", 30);
    let mut harness = fixture.harness();
    wait_until_unsettled(&mut harness, "the pull request list", |harness| {
        has(harness, "Change 27")
    });
    wait_idle(&mut harness);
    wait_background_idle_without_frames(&harness);
    fixture.recorder.enter("clicked");
    harness.click_at(harness.get_by_role_and_label(egui::Role::Button, "Pull requests").rect());
    pump(&mut harness, 2.0);
    wait_background_idle_without_frames(&harness);
    assert_before_the_first_beat(&harness);
    let clicked = fixture.recorder.endpoints("clicked");
    assert_eq!(clicked.get(GROUP_LISTING).copied(), Some(1), "a refresh: {clicked:?}");
    assert_eq!(harness.state().route, Route::MyPullRequests);
}

/// Regression (review of prl-schedule's fix rounds, finding 3): every request for the route shown
/// counted as a click on its navigation entry, so the title bar search's "Show all pull requests"
/// (a search without a hit) reloaded every list by the owner. Only the rail's entry of the list
/// shown refreshes it; the route shown, asked for from anywhere else, changes and loads nothing.
/// The walkthrough takes the owner's path: the title bar search (Ctrl+K), a text without a hit,
/// Enter on "Show all pull requests" (review of prl-schedule-followups' fix round, entry 4: the
/// test asked the navigator itself, so the search's own path had no test).
#[test]
fn the_list_shown_asked_for_from_elsewhere_loads_nothing() {
    let fixture = Fixture::new("same-route", 30);
    let mut harness = fixture.harness();
    wait_until_unsettled(&mut harness, "the pull request list", |harness| {
        has(harness, "Change 27")
    });
    wait_idle(&mut harness);
    wait_background_idle_without_frames(&harness);
    fixture.recorder.enter("asked again");
    harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::K);
    harness.event(egui::Event::Text("no such thing".to_owned()));
    wait_until_unsettled(&mut harness, "the search's way to the full list", |harness| {
        has(harness, "Show all pull requests")
    });
    harness.key_press(egui::Key::Enter);
    pump(&mut harness, 2.0);
    wait_background_idle_without_frames(&harness);
    assert!(!has(&harness, "Show all pull requests"), "the search closed");
    assert_before_the_first_beat(&harness);
    let asked = fixture.recorder.endpoints("asked again");
    assert_eq!(asked.get(GROUP_LISTING), None, "the list is fresh: nothing loads: {asked:?}");
    assert_eq!(harness.state().route, Route::MyPullRequests);
}

/// The other half of the rule above: of the rail's entries only "Pull requests", the overview's,
/// reloads its list when its page shows. A click on the entry of Settings while Settings shows
/// changes nothing and loads none of the lists the overview keeps behind it (review of
/// prl-schedule-followups' fix round, entry 4: no test held the overview-only condition).
#[test]
fn a_click_on_the_shown_settings_entry_loads_no_list() {
    let fixture = Fixture::new("settings-entry", 30);
    let mut harness = fixture.harness();
    wait_until_unsettled(&mut harness, "the pull request list", |harness| {
        has(harness, "Change 27")
    });
    wait_idle(&mut harness);
    let entry = "Settings and connections";
    harness.click_at(harness.get_by_role_and_label(egui::Role::Button, entry).rect());
    wait_until_unsettled(&mut harness, "Settings", |harness| {
        harness.state().route == Route::Settings
    });
    pump(&mut harness, 2.0);
    wait_background_idle_without_frames(&harness);
    fixture.recorder.enter("clicked again");
    harness.click_at(harness.get_by_role_and_label(egui::Role::Button, entry).rect());
    pump(&mut harness, 2.0);
    wait_background_idle_without_frames(&harness);
    assert_before_the_first_beat(&harness);
    let clicked = fixture.recorder.endpoints("clicked again");
    assert_eq!(clicked.get(GROUP_LISTING), None, "no list loads: {clicked:?}");
    assert_eq!(clicked.get(MINE_LISTING), None, "no list loads: {clicked:?}");
    assert_eq!(harness.state().route, Route::Settings);
}

/// D15: our quota guard holds a kept list while the host's quota runs low (below 20 % of it, ours),
/// and the list says so: "Checked {age} · slowed". A minimized window's shown card loads as a kept
/// one, so the guard holds it there. A click on the chip checks now, in the owner's class, which
/// the guard never holds.
#[test]
fn a_list_stopped_by_our_budget_says_slowed_and_a_click_checks_now() {
    let fixture = Fixture::new("slowed", 30);
    let mut harness = fixture.harness();
    wait_until_unsettled(&mut harness, "the pull request list", |harness| {
        has(harness, "Change 27")
    });
    wait_idle(&mut harness);
    // The host's answer to Refresh reports 100 of 2,000 requests left: 5 %.
    fixture.report_quota(100);
    harness.click_at(harness.get_by_label("Refresh (F5)").rect());
    pump(&mut harness, 2.0);
    wait_background_idle_without_frames(&harness);
    set_minimized(&mut harness, true);
    fixture.recorder.enter("minimized");
    pump(&mut harness, UNSEEN_INTERVAL.as_secs_f64() * 1.2);
    wait_background_idle_without_frames(&harness);
    pump(&mut harness, 1.0);
    let minimized = fixture.recorder.endpoints("minimized");
    assert_eq!(minimized.get(GROUP_LISTING), None, "the guard holds it: {minimized:?}");
    // The chip (a status) and the card's header (a button) both say so, in a frame the hidden
    // window is asked to paint; the click below lands in such a frame too.
    paint_while_hidden(&mut harness);
    let chip = || {
        harness
            .query_all_by_label_contains("slowed")
            .find(|node| node.accesskit_node().role() == egui::accesskit::Role::Status)
            .expect("the chip says slowed")
    };
    let label = chip().accesskit_node().label().unwrap_or_default();
    assert!(label.contains("Checked") && label.contains("slowed"), "{label}");
    let at = chip().rect();

    fixture.recorder.enter("clicked");
    harness.click_at(at);
    paint_while_hidden(&mut harness);
    pump(&mut harness, 2.0);
    wait_background_idle_without_frames(&harness);
    let clicked = fixture.recorder.endpoints("clicked");
    assert_eq!(clicked.get(GROUP_LISTING).copied(), Some(1), "checked now: {clicked:?}");
}

/// Coming back after a pause on a merge request page: its probe goes out at once. The overview,
/// where the user likely goes next, is kept current behind the page at its interval, so neither
/// the return nor going there asks for it: the return loads only what is older than its interval.
#[test]
fn a_return_after_a_pause_refreshes_ahead() {
    let listing = "GET /api/v4/groups/group/merge_requests";
    let fixture = Fixture::new("return", 30);
    let mut harness = fixture.harness();
    harness.state_mut().attention = Attention::default();
    wait_until_unsettled(&mut harness, "the pull request list", |harness| {
        has(harness, "Change 27")
    });
    harness.state_mut().navigator.go(Route::PullRequest(fixture.key()));
    wait_until_unsettled(&mut harness, "the overview", |harness| has(harness, "Budget scenario"));
    wait_idle(&mut harness);
    // The kept overview's beat first: the pause and both returns below fall within its interval.
    fixture.recorder.enter("kept beat");
    wait_until_unsettled(&mut harness, "the kept overview's beat", |_| {
        fixture.recorder.endpoints("kept beat").contains_key(listing)
    });
    wait_idle(&mut harness);
    // No input for longer than a pause; the probe goes on meanwhile, the list asks nothing.
    pump(&mut harness, PAUSE.as_secs_f64() + 5.0);
    wait_background_idle_without_frames(&harness);

    fixture.recorder.enter("returned");
    harness.input_mut().events.push(egui::Event::PointerMoved(egui::pos2(400.0, 300.0)));
    pump(&mut harness, 1.0);
    wait_background_idle_without_frames(&harness);
    let hits = fixture.recorder.endpoints("returned");
    assert_eq!(hits.get(PROBE_APPROVALS).copied(), Some(1), "the probe at once: {hits:?}");
    assert_eq!(hits.get(listing), None, "the kept overview is current: {hits:?}");

    fixture.recorder.enter("back to the list");
    harness.state_mut().navigator.go(Route::MyPullRequests);
    pump(&mut harness, 1.0);
    wait_background_idle_without_frames(&harness);
    let hits = fixture.recorder.endpoints("back to the list");
    assert_eq!(hits.get(listing), None, "the kept rows are current: {hits:?}");
}

/// A 429 shows a calm banner with a countdown; "Retry now" sends the queued request at once.
#[test]
fn rate_limit_banner_retries_now() {
    let fixture = Fixture::new("banner", 30);
    fixture.limit_once("/api/v4/groups/group/merge_requests", 120);
    fixture.recorder.enter("limited");
    let mut harness = fixture.harness();
    wait_until_unsettled(&mut harness, "the rate-limit banner", |harness| {
        has(harness, "GitLab is rate-limiting this connection — retrying in")
    });
    assert!(has(&harness, "Open GitLab rate limit docs"));
    assert!(!has(&harness, "Change 27"), "the list waits for the host");

    harness.click_at(harness.get_by_label("Retry now").rect());
    wait_until_unsettled(&mut harness, "the list after Retry now", |harness| {
        has(harness, "Change 27")
    });
    pump(&mut harness, 1.0);
    assert!(!has(&harness, "is rate-limiting"), "the banner is gone once the host answers");
    // The rows' line counts and checks are asked once the rows show, the line counts in the
    // background class: under load they can still be on their way after the pump, and leaving the
    // list for Settings drops what has not started. The totals below count them, so the
    // walkthrough waits until the host has seen both before it leaves.
    wait_until_unsettled(&mut harness, "the rows' line counts and checks", |_| {
        let sent = fixture.recorder.endpoints("limited");
        sent.contains_key(GRAPHQL) && sent.contains_key(STATUSES)
    });
    let limited = fixture.recorder.endpoints("limited");
    assert_eq!(
        limited.get("GET /api/v4/groups/group/merge_requests").copied(),
        Some(1),
        "exactly one retry reached the host after the 429: {limited:?}"
    );

    // The request counter in Settings shows what this connection sent, rate limits included.
    harness.state_mut().navigator.go(Route::Settings);
    pump(&mut harness, 1.0);
    harness.click_at(harness.get_by_role_and_label(egui::Role::Tab, "Network activity").rect());
    pump(&mut harness, 1.0);
    // The listing twice (429, then the retry), the user's created and review lists, and the
    // GraphQL requests for its line counts and its rows' checks. The per-minute figure before
    // them counts the last minute of real time (`http::traffic`), which a test process paused by
    // a loaded machine can leave: the totals are what the walkthrough measures.
    assert!(has(
        &harness,
        "6 sent, 0 unchanged (304), 0 shared with an identical request, 1 rate-limited"
    ));
    assert!(
        has(&harness, "GET /api/v4/groups/group/merge_requests")
            && has(&harness, "POST /api/graphql")
    );
}

/// gitlab.com limits anonymous GraphQL per IP far below REST and answers 429 with a `Retry-After`
/// up to the next full hour. That pause once covered the whole host, so the Pipelines tab (whose
/// stage loads ask GraphQL for the jobs' needs) stayed a skeleton until the hour was over. Now the
/// jobs come at once without their needs, and the banner names GraphQL with a way to a token.
#[test]
fn graphql_limit_does_not_hold_back_the_pipelines() {
    let fixture = Fixture::with_token("graphql-limit", 30, None);
    fixture.limit_once("/api/graphql", 2391);
    let mut harness = fixture.harness();
    harness.state_mut().navigator.go(Route::PullRequest(fixture.key()));
    wait_until_unsettled(&mut harness, "the overview", |harness| has(harness, "Budget scenario"));
    harness.click_at(harness.get_by_label("Pipelines").rect());
    wait_until_unsettled(&mut harness, "the jobs despite the GraphQL limit", |harness| {
        has(harness, "test-3-1")
    });
    wait_until_unsettled(&mut harness, "the GraphQL rate-limit banner", |harness| {
        has(
            harness,
            "GitLab is rate-limiting this connection's GraphQL requests — retrying in 40 min",
        )
    });
    assert!(has(
        &harness,
        "row statuses, line counts and pipeline job dependencies read through GraphQL wait"
    ));
    assert!(has(&harness, "Add a token"), "an anonymous connection is offered a token");
    // The banner shows from the frame the gate paused: a GraphQL read sent before the pause may
    // still be on its way and would count in the phase below.
    let origin = fixture.host.uri().trim_end_matches('/').to_owned();
    wait_for_the_paused_gate_to_drain(&origin, review_core::http::Api::GraphQl);
    fixture.recorder.enter("probe armed");
    harness.click_at(harness.get_by_label("Retry now").rect());
    // "Retry now" arms one probe: only a GraphQL request that the host answers ends the pause.
    // The tab's GraphQL reads were left out already and none goes out here, so the probe waits for
    // the next one. Regression: the banner said "trying one request now" with a disabled button
    // although no request went out; it says what waits for the next one and keeps Retry now.
    wait_until_unsettled(&mut harness, "the banner saying the next request is the test", |h| {
        has(h, "the next request to GitLab goes out as a test")
    });
    pump(&mut harness, 1.0);
    let pause = review_core::http::pause_of(&origin, review_core::http::Api::GraphQl);
    assert!(pause.is_some_and(|pause| pause.probe == ProbeState::Armed), "armed: {pause:?}");
    let sent = fixture.recorder.endpoints("probe armed");
    assert_eq!(sent.get("POST /api/graphql"), None, "no GraphQL request went out: {sent:?}");
    assert!(!has(&harness, "trying one request now"), "nothing is being tried");
    assert!(has(
        &harness,
        "GitLab is rate-limiting this connection's GraphQL requests — retrying in"
    ));
    assert!(harness.query_by_label("Retry now").is_some(), "Retry now stays usable");
    assert!(has(&harness, "test-3-1"), "the jobs stay on screen");
}

/// The list chip's own "Retry now" sends the probe: the card's waiting listing goes out as the
/// test, the banner says one request is being tried, and the chip shows the load that tries
/// instead of the countdown. Before, nothing tested that the chip probes, nor that a pause whose
/// probe is out leaves the chip's holds.
#[test]
fn the_list_chips_retry_now_sends_the_probe() {
    let listing = "/api/v4/groups/group/merge_requests";
    // "All" asks the user's own lists beside the group's: any of the card's waiting units may
    // carry the probe, so the next listing of either kind is held.
    let mine = "/api/v4/merge_requests";
    let listings = [format!("GET {listing}"), format!("GET {mine}")];
    let fixture = Fixture::new("chip-probe", 30);
    fixture.limit_once(listing, 2391);
    fixture.recorder.enter("limited");
    let mut harness = fixture.harness();
    wait_until_unsettled(&mut harness, "the chip waiting for GitLab", |harness| {
        has(harness, "Waiting for GitLab")
    });
    // The chip waits from the frame the gate paused, while the first load's own listings may still
    // be on their way: one that reached the host after the hold was armed took it, and the probe
    // went out unheld (the one failure seen, a run of 180 s).
    let origin = fixture.host.uri().trim_end_matches('/').to_owned();
    wait_for_the_paused_gate_to_drain(&origin, review_core::http::Api::Rest);
    fixture.opening.hold_next(&[listing, mine]);
    fixture.recorder.enter("probe");
    let chip = harness
        .query_all_by(|node| node.label().is_some_and(|label| label.starts_with("Retry now ")))
        .next()
        .expect("the chip's Retry now")
        .rect();
    harness.click_at(chip);
    wait_until_unsettled(&mut harness, "the probe out at the host", |harness| {
        fixture.opening.is_holding() && has(harness, "trying one request now")
    });
    let pause = review_core::http::pause_of(&origin, review_core::http::Api::Rest);
    assert!(pause.is_some_and(|pause| pause.probe == ProbeState::Out), "out: {pause:?}");
    assert!(has(&harness, "GitLab is rate-limiting this connection — trying one request now"));
    assert!(has(&harness, "one request is on its way as a test"));
    assert!(harness.query_by_label("Trying").is_some(), "the banner's button waits for it");
    assert!(harness.query_by_label("Retry now").is_none(), "no second probe meanwhile");
    assert!(!has(&harness, "Waiting for GitLab"), "the chip shows the load that tries");
    let out = fixture.recorder.endpoints("probe");
    let sent = |endpoints: &BTreeMap<String, usize>| -> usize {
        listings.iter().filter_map(|name| endpoints.get(name)).sum()
    };
    assert_eq!(sent(&out), 1, "exactly one listing is out as the probe: {out:?}");

    fixture.opening.let_go();
    wait_until_unsettled(&mut harness, "the list after the probe", |harness| {
        has(harness, "Change 27") && !has(harness, "is rate-limiting")
    });
    let probed = fixture.recorder.endpoints("probe");
    assert!(sent(&probed) >= 1, "the probe was one of the card's listings: {probed:?}");
}

/// A GraphQL pause holds the list rows' checks back for as long as it lasts (gitlab.com's
/// anonymous one up to the full hour): the rows say they wait for GitLab, quietly, and the app
/// rests meanwhile. Before, their updating edge asked for every frame for the whole pause (83353
/// frames in 90 s in a walkthrough), and the banner's countdown woke the app every second although
/// its text changes once a minute.
#[test]
fn rows_held_by_a_rate_limit_let_the_app_rest() {
    let fixture = Fixture::new("held-rows", 30);
    fixture.limit_row_statuses_once(2391);
    let mut harness = fixture.loading_harness();
    wait_until_unsettled(&mut harness, "the GraphQL rate-limit banner", |harness| {
        has(harness, "rate-limiting this connection's GraphQL requests — retrying in 40 min")
    });
    wait_until_unsettled(&mut harness, "the pull request list", |harness| {
        has(harness, "Change 27")
    });
    // The banner and the rows fade in; then nothing changes until the countdown's next minute.
    pump(&mut harness, 5.0);
    let mut soon = Vec::new();
    for _ in 0..40 {
        harness.step();
        let delay = repaint_delay(&harness);
        if delay <= Duration::from_secs(1) {
            let causes: Vec<String> =
                harness.ctx.repaint_causes().iter().map(ToString::to_string).collect();
            soon.push(format!("{delay:?} for {causes:?}"));
        }
    }
    assert!(
        soon.is_empty(),
        "{} of 40 frames without input asked for the next within a second: {soon:?}",
        soon.len()
    );
    let held = "!27 waits for GitLab to accept requests again";
    assert!(has(&harness, held), "the rows say what they wait for");
    assert!(!has(&harness, "Updating the checks and approvals"), "nothing is under way");

    harness.click_at(harness.get_by_label("Retry now").rect());
    wait_until_unsettled(&mut harness, "the banner gone and the rows' checks in", |harness| {
        !has(harness, "is rate-limiting")
            && !has(harness, held)
            && !has(harness, "Updating the checks and approvals")
    });
}

/// The delay after which the last frame asked for the next one.
fn repaint_delay(harness: &Harness<'_, ReviewApp>) -> Duration {
    harness
        .output()
        .viewport_output
        .get(&egui::ViewportId::ROOT)
        .map_or(Duration::MAX, |viewport| viewport.repaint_delay)
}

/// A click held while the rate-limit banner opens above the page still counts at its release:
/// the banner moves the page down but renames none of its widgets. Before, every widget under it
/// took another id in the frame it opened, egui dropped the press of a widget that was gone, and
/// the click on the Pipelines tab went to nobody (a busy macOS runner, GitHub run 45886166305).
#[test]
fn a_click_held_while_the_banner_opens_still_counts() {
    let fixture = Fixture::with_token("banner-click", 30, None);
    fixture.limit_once_after("/api/graphql", 2391, Duration::from_secs(2));
    let mut harness = fixture.harness();
    harness.state_mut().navigator.go(Route::PullRequest(fixture.key()));
    wait_until_unsettled(&mut harness, "the overview", |harness| has(harness, "Budget scenario"));
    assert!(!has(&harness, "is rate-limiting"), "the limit is still on its way");
    // egui's clock stands still while the button is down, so the press stays a click.
    let time = harness_time(&harness);
    let at = harness.get_by_label("Pipelines").rect().center();
    let button = |pressed| egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    harness.event(button(true));
    let started = Instant::now();
    while !has(&harness, "is rate-limiting") {
        assert!(started.elapsed() < LIMIT, "the banner never opened");
        harness.input_mut().time = Some(time);
        harness.step();
        cv_testkit::let_threads_run(Duration::from_millis(10));
    }
    harness.event(button(false));
    harness.input_mut().time = Some(time);
    harness.step();
    harness.input_mut().time = None;
    wait_until_unsettled(&mut harness, "the Pipelines tab opened by the click", |harness| {
        let pipelines = harness.get_by_role_and_label(egui::Role::Tab, "Pipelines");
        pipelines.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
    });
}

/// gitlab.com gives an IP without a token 60 requests an hour; past that its CI endpoints answer
/// 429 until the full hour. The Pipelines tab then says what it waits for, with a token, Retry now
/// and the merge request on GitLab, instead of a skeleton that lasts up to an hour.
#[test]
fn rate_limited_jobs_show_a_waiting_state_with_ways_out() {
    let fixture = Fixture::with_token("jobs-limit", 30, None);
    fixture
        .limit_once(&format!("/api/v4/projects/{PROJECT_ID}/pipelines/{PIPELINE_ID}/jobs"), 2391);
    let mut harness = fixture.harness();
    harness.state_mut().navigator.go(Route::PullRequest(fixture.key()));
    wait_until_unsettled(&mut harness, "the overview", |harness| has(harness, "Budget scenario"));
    harness.click_at(harness.get_by_label("Pipelines").rect());
    wait_until_unsettled(&mut harness, "the waiting state", |harness| {
        has(harness, "Waiting for GitLab")
    });
    assert!(has(&harness, "The pipelines load on their own in 40 min; a token raises the limit."));
    assert!(has(&harness, "Add a token") && has(&harness, "Open on GitLab"), "the ways forward");
    assert!(!has(&harness, "test-3-1"));
    // The banner above offers Retry now as well; either sends the waiting jobs read as the probe,
    // and the tab says it checks while that one is out.
    let jobs = format!("/api/v4/projects/{PROJECT_ID}/pipelines/{PIPELINE_ID}/jobs");
    let origin = fixture.host.uri().trim_end_matches('/').to_owned();
    wait_for_the_paused_gate_to_drain(&origin, review_core::http::Api::Rest);
    fixture.opening.hold_next(&[&jobs]);
    harness.click_at(harness.query_all_by_label("Retry now").next().expect("Retry now").rect());
    // The probe is taken on a background thread, maybe between the banner's and the tab's drawing
    // in one frame: wait until both drew it out.
    wait_until_unsettled(&mut harness, "the tab checking GitLab", |harness| {
        fixture.opening.is_holding()
            && has(harness, "Checking GitLab")
            && has(harness, "trying one request now")
    });
    assert!(has(&harness, "One request is on its way to see whether GitLab accepts requests"));
    assert!(harness.query_by_label("Retry now").is_none(), "no second probe meanwhile");
    fixture.opening.let_go();
    wait_until_unsettled(&mut harness, "the jobs after Retry now", |harness| {
        has(harness, "test-3-1")
    });
    assert!(!has(&harness, "Waiting for GitLab"));
}

/// gitlab.com lists every pipeline of a merge request, and an IP without a token gets about 60 CI
/// and GraphQL requests an hour. The Pipelines tab of a merge request with 10 pipelines loads the
/// jobs of the head commit's pipeline only (its jobs, bridges and needs), not those of the nine
/// older ones, which are rows of the cheap pipeline list. An older pipeline loads its jobs when it
/// is opened, once: opening it again, or the tab again, costs nothing.
#[test]
fn pipelines_tab_loads_jobs_of_the_head_run_only() {
    let fixture = Fixture::with_older_pipelines("lazy-pipelines", 9);
    let mut harness = fixture.harness();
    fixture.recorder.enter("open the tab");
    harness.state_mut().navigator.go(Route::PullRequest(fixture.key()));
    wait_until_unsettled(&mut harness, "the overview", |harness| has(harness, "Budget scenario"));
    harness.click_at(harness.get_by_label("Pipelines").rect());
    wait_until_unsettled(&mut harness, "the head run's jobs", |harness| has(harness, "test-3-1"));
    // Less than the live refresh's first 15 s, so the running head run is asked for once.
    pump(&mut harness, 2.0);
    // The pipelines whose jobs were asked for, and how many GraphQL requests (the jobs' needs) went out.
    let job_requests = |phase: &str| {
        let paths = fixture.recorder.details(|hit, _| hit == phase);
        // Jobs and bridges load concurrently.
        let mut pipelines: Vec<String> = paths
            .iter()
            .filter_map(|path| {
                path.strip_prefix(&format!("/api/v4/projects/{PROJECT_ID}/pipelines/"))
            })
            .map(str::to_owned)
            .collect();
        pipelines.sort();
        (pipelines, paths.iter().filter(|path| *path == "/api/graphql").count())
    };
    let head = vec![format!("{PIPELINE_ID}/bridges"), format!("{PIPELINE_ID}/jobs")];
    let opened = fixture.recorder.endpoints("open the tab");
    assert_eq!(
        job_requests("open the tab"),
        (head.clone(), 2),
        "jobs, bridges and needs of the head run only, and the pipelines' names once although the runs loaded twice: {opened:?}"
    );
    assert!(
        has(&harness, "Budget pipeline, Running"),
        "the head pipeline carries the name GraphQL gave it"
    );
    // 10 pipelines and the head run's 40 jobs: the filter brings the oldest pipeline into view.
    filter_checks(&mut harness, &format!("#{OLDER_PIPELINE_ID} ·"));
    // Without a `workflow:name` a pipeline is named by its kind; its number is on the line below.
    let older = "Merge request pipeline, Succeeded, older run";
    assert!(
        harness.query_by_label(older).is_some(),
        "older pipelines are rows of the list, named as such"
    );
    filter_checks(&mut harness, "old-check");
    assert!(!has(&harness, "old-check-1"), "without their jobs");
    filter_checks(&mut harness, &format!("#{OLDER_PIPELINE_ID} ·"));

    fixture.recorder.enter("open an older run");
    harness.click_at(harness.get_by_label(older).rect());
    wait_until_unsettled(&mut harness, "the older run's stages", |harness| {
        harness.query_by_label("Stage check").is_some()
    });
    let (pipelines, needs) = job_requests("open an older run");
    let opened_run = [format!("{OLDER_PIPELINE_ID}/bridges"), format!("{OLDER_PIPELINE_ID}/jobs")];
    assert_eq!(
        pipelines.iter().filter(|path| !head.contains(path)).collect::<Vec<_>>(),
        opened_run.iter().collect::<Vec<_>>(),
        "the opened run loads its own jobs"
    );
    assert!(needs >= 1, "and its needs");

    fixture.recorder.enter("back and again");
    harness.click_at(harness.get_by_role_and_label(egui::Role::Link, "Pipelines").rect());
    wait_until_unsettled(&mut harness, "the checks table", |harness| {
        harness.query_by_label("Filter checks").is_some()
    });
    filter_checks(&mut harness, "old-check");
    assert!(has(&harness, "old-check-1 in Merge request pipeline"), "its jobs are rows now");
    filter_checks(&mut harness, &format!("#{OLDER_PIPELINE_ID} ·"));
    harness.click_at(harness.get_by_label(older).rect());
    wait_until_unsettled(&mut harness, "the older run again", |harness| {
        harness.query_by_label("Stage check").is_some()
    });
    harness.click_at(harness.get_by_role_and_label(egui::Role::Link, "Pipelines").rect());
    wait_until_unsettled(&mut harness, "the checks table again", |harness| {
        harness.query_by_label("Filter checks").is_some()
    });
    let (pipelines, _) = job_requests("back and again");
    assert!(
        pipelines.iter().all(|path| head.contains(path)),
        "a finished run's jobs stay loaded; only the running head run refreshes: {pipelines:?}"
    );
}

/// The Favorites card asks nothing while it is collapsed; expanding it (a user action) loads the
/// starred project once. Behind another page the overview keeps the open lane current, and an
/// unfocused, visible window keeps it current at its interval too: the focus coming back has
/// nothing to catch up.
#[test]
fn favorites_load_while_open_and_visible() {
    let fixture = Fixture::new("favorites", 30);
    let mut settings = AppSettings::load(&fixture.paths.settings_file()).expect("no settings yet");
    settings.favorites.toggle(&fixture.connection_id, PROJECT);
    settings.favorites.is_collapsed = true;
    settings.save(&fixture.paths.settings_file()).expect("save the favorite");
    let favorites = "GET /api/v4/projects/:project/merge_requests";
    let hits = |phase: &str| fixture.recorder.endpoints(phase).get(favorites).copied().unwrap_or(0);

    fixture.recorder.enter("collapsed");
    let mut harness = fixture.harness();
    wait_until_unsettled(&mut harness, "the pull request list", |harness| {
        has(harness, "Change 27")
    });
    pump(&mut harness, 30.0);
    assert!(has(&harness, "Favorites (1 repository), collapsed"));
    assert_eq!(hits("collapsed"), 0, "a collapsed card asks nothing");

    fixture.recorder.enter("expanded");
    harness.click_at(harness.get_by_label_contains("Favorites (1 repository), collapsed").rect());
    wait_until_unsettled(&mut harness, "the favorite's rows", |harness| {
        has(harness, "Favorites (1 repository), 30 pull requests, expanded")
    });
    pump(&mut harness, 60.0);
    assert_eq!(hits("expanded"), 1, "one listing of the starred project, no polling");

    // Behind Settings the lane stays current: its next load comes at its interval. From there on
    // one interval and a little more holds exactly one more load (each 120 s to 132 s after the
    // one before).
    harness.state_mut().navigator.go(Route::Settings);
    fixture.recorder.enter("kept");
    wait_until_unsettled(&mut harness, "the kept lane's load", |_| hits("kept") == 1);
    wait_background_idle_without_frames(&harness);
    set_focus(&mut harness, false);
    fixture.recorder.enter("unfocused revisit");
    harness.state_mut().navigator.go(Route::MyPullRequests);
    pump(&mut harness, LIST_INTERVAL.as_secs_f64() + 15.0);
    wait_background_idle_without_frames(&harness);
    assert!(
        has(&harness, "Favorites (1 repository), 30 pull requests, expanded"),
        "the known rows stay"
    );
    assert_eq!(hits("unfocused revisit"), 1, "a visible window keeps the lane current");

    fixture.recorder.enter("refocused");
    set_focus(&mut harness, true);
    pump(&mut harness, 60.0);
    assert_eq!(hits("refocused"), 0, "nothing waited for the focus");
}

/// The overview's listings: the fixture's connection card's, and the Favorites card's of the
/// starred project.
const GROUP_LISTING: &str = "GET /api/v4/groups/group/merge_requests";
const PROJECT_LISTING: &str = "GET /api/v4/projects/:project/merge_requests";
/// The user's own lists, which "All" asks beside a group's.
const MINE_LISTING: &str = "GET /api/v4/merge_requests";

/// Whether `endpoint` is a listing of the overview kept behind a page: its connection card's group
/// listing and the user's own lists. Line counts and row checks are asked only for rows on screen,
/// so behind a page every other request is the page's own.
fn is_kept_listing(endpoint: &str) -> bool {
    [GROUP_LISTING, MINE_LISTING].contains(&endpoint)
}

/// Asserts that the kept overview's listings in `hits`, a phase of `seconds`, are at most one beat
/// per interval the phase started (each beat one group listing and the user's two own lists).
fn assert_kept_beats(hits: &BTreeMap<String, usize>, seconds: f64) {
    let phase = Duration::from_secs_f64(seconds).as_millis();
    let at_most = usize::try_from(phase.div_ceil(LIST_INTERVAL.as_millis())).expect("a few beats");
    let count = |endpoint: &str| hits.get(endpoint).copied().unwrap_or(0);
    assert!(count(GROUP_LISTING) <= at_most, "the kept overview's beats: {hits:?}");
    assert!(count(MINE_LISTING) <= 2 * at_most, "the kept overview's beats: {hits:?}");
}

/// Only the cards on screen load. The Favorites card's 30 rows fill the window, so the cards of
/// the three connections below it are off screen: Refresh, the periodic refresh and the overview
/// kept behind a merge request page ask the starred project only (before this was measured: the
/// project and all three connections on Refresh and on a warm, 4 each); a revisit asks nothing, the
/// kept lane is current. A card that scrolls in loads then; Refresh down there asks only the cards
/// on screen (before: 4 again).
/// `--nocapture` prints the listings of each phase.
#[test]
fn the_overview_asks_only_for_cards_on_screen() {
    let fixture = Fixture::new("on-screen", 30);
    fixture.add_connection("2");
    fixture.add_connection("3");
    let mut settings = AppSettings::load(&fixture.paths.settings_file()).expect("no settings yet");
    settings.favorites.toggle(&fixture.connection_id, PROJECT);
    settings.save(&fixture.paths.settings_file()).expect("save the favorite");
    // (the starred project's listings, the connections' group listings)
    let hits = |phase: &str| {
        let endpoints = fixture.recorder.endpoints(phase);
        let groups = endpoints.iter().filter(|(name, _)| {
            name.starts_with("GET /api/v4/groups/") && name.ends_with("/merge_requests")
        });
        (
            endpoints.get(PROJECT_LISTING).copied().unwrap_or(0),
            groups.map(|(_, hits)| hits).sum::<usize>(),
        )
    };

    fixture.recorder.enter("opened");
    let mut harness = fixture.harness();
    wait_until_unsettled(&mut harness, "the Favorites card", |harness| {
        has(harness, "Favorites (1 repository), 30 pull requests, expanded")
    });
    wait_idle(&mut harness);
    wait_background_idle_without_frames(&harness);

    fixture.recorder.enter("refresh");
    harness.click_at(harness.get_by_label("Refresh (F5)").rect());
    pump(&mut harness, 2.0);
    wait_background_idle_without_frames(&harness);

    harness.state_mut().navigator.go(Route::Settings);
    pump(&mut harness, REVISIT_FRESH.as_secs_f64() + 5.0);
    fixture.recorder.enter("revisit");
    harness.state_mut().navigator.go(Route::MyPullRequests);
    pump(&mut harness, 5.0);
    wait_background_idle_without_frames(&harness);

    fixture.recorder.enter("periodic");
    let beat = landed_frames_until(&mut harness, "the lane's beat", |_| hits("periodic").0 >= 1);
    // Half an interval after the beat, wherever it fell: a load on leaving lands well inside the
    // interval `keep_behind_a_page` checks.
    let rest = beat + LIST_INTERVAL.as_secs_f64() / 2.0 - harness_time(&harness);
    pump(&mut harness, rest.max(0.0));
    wait_background_idle_without_frames(&harness);

    fixture.recorder.enter("kept");
    let route = Route::PullRequest(fixture.key());
    let kept_beats = keep_behind_a_page(&mut harness, route, beat, || hits("kept").0);

    harness.state_mut().navigator.go(Route::MyPullRequests);
    pump(&mut harness, 2.0);
    // The return's requests land before the scrolled phase is entered, so that phase counts only
    // what the scroll asks. This does not explain the one failure seen ("scrolled 0 + 4"): one
    // card asked twice by the owner during the scroll, in the app's own journal. That double ask
    // is open (handover, "Timing findings of walkthroughs, open"; `Leasing::follow_asks`).
    wait_background_idle_without_frames(&harness);
    fixture.recorder.enter("scrolled");
    scroll_list(&mut harness, 20_000.0);
    pump(&mut harness, 2.0);
    wait_background_idle_without_frames(&harness);

    fixture.recorder.enter("refresh below");
    harness.click_at(harness.get_by_label("Refresh (F5)").rect());
    pump(&mut harness, 2.0);
    wait_background_idle_without_frames(&harness);

    let phases = ["opened", "refresh", "revisit", "periodic", "kept", "scrolled", "refresh below"];
    let mut report = String::from("\n=== Overview listings (starred project, connections) ===\n");
    for phase in phases {
        let (lane, cards) = hits(phase);
        writeln!(report, "{phase}: {lane} + {cards}").unwrap();
    }
    println!("{report}");
    // The open asks the cards on screen with their skeletons: the Favorites card and, below it, the
    // first two connection cards; the third starts below the fold. These are leased on the first
    // frame, while every card shows its skeleton and before any answer lands. A card keeps its
    // skeleton's height until every unit of its list answered or failed (with a token "All" asks
    // the user's own lists beside the group's, and they answer first and empty), and every list
    // here ends with 30 rows, so the change of height once complete makes a card taller and no
    // card below comes on screen; the assertion holds the rest.
    // Before, a card drew shorter as soon as its own lists answered, and whether the third card
    // loaded depended on which answer came first (1 + 3, or 1 + 2 in 2 of about 10 runs).
    assert_eq!(hits("opened"), (1, 2), "the open asks the cards on screen: {report}");
    assert_eq!(hits("refresh"), (1, 0), "Refresh asks the card on screen: {report}");
    assert_eq!(hits("revisit"), (0, 0), "the kept card is current at a revisit: {report}");
    assert_eq!(hits("periodic"), (1, 0), "the card on screen refreshes on its own: {report}");
    let (lane, cards) = hits("kept");
    assert_eq!(cards, 0, "the overview kept behind a page keeps the cards it showed: {report}");
    assert!(kept_beats.contains(&lane), "the lane at its interval ({kept_beats:?}): {report}");
    // The scroll passes the cards above the last one: each loads its stale answer as it comes on
    // screen, once.
    let (lane, scrolled) = hits("scrolled");
    assert_eq!(lane, 0, "the Favorites card is off screen now: {report}");
    let journal = fixture.journal();
    let log = fixture.phase_log("scrolled");
    assert!((1..=3).contains(&scrolled), "the cards that scrolled in load: {report}{log}{journal}");
    let (lane, below) = hits("refresh below");
    assert_eq!(lane, 0, "Refresh skips the Favorites card off screen: {report}");
    let log = fixture.phase_log("refresh below");
    assert!(
        (1..3).contains(&below),
        "Refresh asks the cards on screen, not all three: {report}{log}{journal}"
    );
}

/// How far a load may go out after its due time, on the frames' clock: the frame after the due
/// time sends it, a stagger later behind another load. Both anchors below are frames that sent a
/// request ([`landed_frames_until`]). Ours.
const KEPT_SLACK: f64 = 2.0;

/// Behind the merge request page of `route` the overview keeps the cards it showed current: leaving
/// asks nothing (review of prl-schedule, findings 5 and 8: the frame the route changed in ended the
/// kept leases, and the next one loaded the lane as newly leased), and the lane's next load
/// (`lane_hits`) comes one interval after its `beat`, counted from that load on the frames' clock.
/// How many lane loads the phase may hold: one more per interval the page took to open.
fn keep_behind_a_page(
    harness: &mut Harness<'_, ReviewApp>,
    route: Route,
    beat: f64,
    lane_hits: impl Fn() -> usize,
) -> std::ops::RangeInclusive<usize> {
    harness.state_mut().navigator.go(route);
    let kept = landed_frames_until(harness, "the kept lane's beat", |_| lane_hits() >= 1);
    let interval = LIST_INTERVAL.as_secs_f64();
    let longest = interval * (1.0 + Schedule::unseen().interval_jitter);
    let (shortest, latest) = (interval - KEPT_SLACK, longest + KEPT_SLACK);
    let since = kept - beat;
    assert!(since >= shortest, "the lane loaded {since} s after its beat, not at its interval");
    assert!(since <= latest, "the lane loaded {since} s after its beat");
    wait_until_unsettled(harness, "the merge request", |harness| has(harness, "Budget scenario"));
    wait_idle(harness);
    wait_background_idle_without_frames(harness);
    let kept_for = harness_time(harness) - kept;
    (1 + (kept_for / longest) as usize)..=(1 + (kept_for / interval) as usize)
}

/// A list's answer that arrives while another page shows ages from its arrival, not from the
/// revisit that shows it: Refresh, Settings before the answer came, and a revisit after the
/// freshness window asks again. Before, the list took the answer in only at the revisit, counted
/// it as new there and asked nothing; on a busy runner Refresh's own answer came that late.
#[test]
fn an_answer_that_lands_on_another_page_ages_from_its_arrival() {
    let fixture = Fixture::new("hidden-answer", 30);
    let mut harness = fixture.harness();
    wait_until_unsettled(&mut harness, "the pull request list", |harness| {
        has(harness, "Change 27")
    });
    wait_idle(&mut harness);
    wait_background_idle_without_frames(&harness);

    // Long enough for the three frames below on a busy machine.
    fixture.delay_listing(Duration::from_secs(2));
    fixture.recorder.enter("refresh");
    harness.click_at(harness.get_by_label("Refresh (F5)").rect());
    harness.step();
    harness.state_mut().navigator.go(Route::Settings);
    harness.step();
    assert!(harness.state().services.background.running() > 0, "Refresh's answer is on its way");
    // It arrives while Settings shows, between two frames.
    wait_background_idle_without_frames(&harness);
    let refresh = fixture.recorder.endpoints("refresh");
    assert_eq!(refresh.get(GROUP_LISTING).copied(), Some(1), "Refresh asked: {refresh:?}");
    fixture.delay_listing(Duration::ZERO);
    pump(&mut harness, REVISIT_FRESH.as_secs_f64() + 5.0);

    fixture.recorder.enter("revisit");
    harness.state_mut().navigator.go(Route::MyPullRequests);
    pump(&mut harness, 5.0);
    wait_background_idle_without_frames(&harness);
    // The list stayed kept behind Settings and took the answer in as it arrived: at the revisit it
    // is younger than its interval and asks nothing.
    let revisit = fixture.recorder.endpoints("revisit");
    assert_eq!(revisit.get(GROUP_LISTING), None, "the kept answer is current: {revisit:?}");
}

/// Coming back to the window after a minimize, on the overview: a return asks nothing of its own,
/// the schedule loads what is older than its interval. The starred project's lane fills the screen
/// with its 30 rows; the connection's card below it is off screen and leases nothing. After a short
/// minimize (20 s) the lane is current and nothing goes out; after a long one (200 s, longer than
/// the interval, shorter than the minimized window's) its listing goes out once, and its rows ask
/// for their checks and votes again, which a GitLab approval may not show in the listing; the card
/// off screen still asks nothing. Regression (review of the provider units, entry 13): a return set
/// the owner's-class want on every unit of every leased list, whatever its age.
#[test]
fn a_return_loads_only_what_is_older_than_its_interval() {
    let fixture = Fixture::new("overview-return", 30);
    let mut settings = AppSettings::load(&fixture.paths.settings_file()).expect("no settings yet");
    settings.favorites.toggle(&fixture.connection_id, PROJECT);
    settings.save(&fixture.paths.settings_file()).expect("save the favorite");
    let mut harness = fixture.harness();
    harness.state_mut().attention = Attention::default();
    wait_until_unsettled(&mut harness, "the pull request list", |harness| {
        has(harness, "Change 27")
    });
    wait_idle(&mut harness);
    wait_background_idle_without_frames(&harness);
    let returned = |harness: &mut Harness<'_, ReviewApp>, away: f64, phase: &str| {
        set_minimized(harness, true);
        // eframe runs no `ui` while minimized: simulated time jumps.
        harness.input_mut().time = Some(harness_time(harness) + away);
        walkthrough::step(harness);
        fixture.recorder.enter(phase);
        set_minimized(harness, false);
        harness.input_mut().time = None;
        pump(harness, 2.0);
        wait_background_idle_without_frames(harness);
        pump(harness, 1.0);
        wait_background_idle_without_frames(harness);
        fixture.recorder.endpoints(phase)
    };
    let short = returned(&mut harness, 20.0, "short");
    assert_eq!(short.get(PROJECT_LISTING), None, "the lane is current: {short:?}");
    assert_eq!(short.get(GROUP_LISTING), None, "the card is off screen: {short:?}");
    assert_eq!(short.get(STATUSES), None, "no relist, no checks again: {short:?}");

    let long = returned(&mut harness, 200.0, "long");
    assert_eq!(long.get(PROJECT_LISTING).copied(), Some(1), "the lane's listing once: {long:?}");
    assert_eq!(long.get(GROUP_LISTING), None, "the card is still off screen: {long:?}");
    assert_eq!(long.get(STATUSES).copied(), Some(1), "the rows' checks and votes: {long:?}");
}

const GRAPHQL: &str = "POST /api/graphql";
/// The GraphQL request for the list rows' checks, counted apart from the line counts.
const STATUSES: &str = "POST /api/graphql statuses";

/// The size column's line counts: one GraphQL request for every listed merge request of the
/// project, also in an unfocused window that is still visible, held back while it is minimized.
/// The rows' checks and votes go out in that unfocused window too. Scrolling and a revisit ask
/// nothing more for merge requests whose head did not move. The phases follow the connection's
/// hold: the rows can only arrive once the window is minimized, however fast the machine is.
#[test]
fn line_counts_are_one_graphql_request_per_project() {
    let fixture = Fixture::new("line-counts", 30);
    let graphql =
        |phase: &str| fixture.recorder.endpoints(phase).get(GRAPHQL).copied().unwrap_or(0);
    fixture.recorder.enter("minimized");
    let (paths, held) = (fixture.paths.clone(), fixture.connection_id.clone());
    let mut harness = startup::first_frames(long_session_builder(), move |creation| {
        let mut app = ReviewApp::new(creation, paths, cv_providers::create_provider);
        app.services.lists.hold(&held);
        app
    });
    harness.state_mut().attention = Attention::without_pauses();
    set_minimized(&mut harness, true);
    harness.state_mut().services.lists.release(&fixture.connection_id);
    wait_until_unsettled(&mut harness, "the listing while minimized", |_| {
        fixture.recorder.endpoints("minimized").contains_key(GROUP_LISTING)
    });
    pump(&mut harness, 60.0);
    wait_background_idle_without_frames(&harness);
    assert_eq!(graphql("minimized"), 0, "a minimized window counts nothing");
    // A frame the hidden window is asked to paint shows the rows, which still ask nothing.
    paint_while_hidden(&mut harness);
    assert!(has(&harness, "Counting the lines of !27"), "the rows wait, reserving their place");
    wait_background_idle_without_frames(&harness);
    let minimized = fixture.recorder.endpoints("minimized");
    assert_eq!(graphql("minimized"), 0, "nor does a painted hidden window: {minimized:?}");
    assert_eq!(minimized.get(STATUSES), None, "the rows' checks wait too: {minimized:?}");

    fixture.recorder.enter("unfocused");
    // Back beside another window that keeps the focus: visible, so the rows count their lines and
    // ask their checks and votes.
    restore_unfocused(&mut harness);
    // !27: 270 added, 27 deleted (see `diff_stats_summaries`).
    wait_until_unsettled(&mut harness, "the counted lines", |harness| {
        has(harness, "297 lines changed in 2 files: 270 added, 27 deleted")
    });
    pump(&mut harness, 30.0);
    wait_background_idle_without_frames(&harness);
    let unfocused = fixture.recorder.endpoints("unfocused");
    assert_eq!(
        graphql("unfocused"),
        1,
        "one request for all 30 merge requests of the project, unfocused: {unfocused:?}"
    );
    assert_eq!(
        unfocused.get(STATUSES).copied(),
        Some(1),
        "the rows' checks and votes, unfocused: {unfocused:?}"
    );
    set_focus(&mut harness, true);

    fixture.recorder.enter("scrolled");
    scroll_list(&mut harness, 1600.0);
    pump(&mut harness, 30.0);
    assert!(
        has(&harness, "11 lines changed in 2 files"),
        "the lowest row came counted with the others"
    );
    assert_eq!(
        graphql("scrolled"),
        0,
        "scrolling asks nothing: {:?}",
        fixture.recorder.endpoints("scrolled")
    );

    // The list's own beat first, so the revisit below falls well inside its interval.
    wait_for_listing(&mut harness, &fixture, "beat");
    harness.state_mut().navigator.go(Route::Settings);
    pump(&mut harness, REVISIT_FRESH.as_secs_f64() + 5.0);
    fixture.recorder.enter("revisit");
    harness.state_mut().navigator.go(Route::MyPullRequests);
    pump(&mut harness, REVISIT_STAY);
    wait_background_idle_without_frames(&harness);
    // The list stayed kept behind Settings: the revisit asks nothing of its own.
    let revisit = fixture.recorder.endpoints("revisit");
    let journal = fixture.journal();
    assert_eq!(revisit.get(GROUP_LISTING), None, "the kept list is current: {revisit:?}{journal}");
    assert_eq!(graphql("revisit"), 0, "unchanged heads keep their counts: {revisit:?}");
}

/// How long a revisit stays on the list after a beat and [`REVISIT_FRESH`] on Settings: the beat,
/// the time away and the stay keep 30 s or more clear of the next beat (ours).
const REVISIT_STAY: f64 = 30.0;

/// Azure DevOps lists no sizes, so the size column asks each pull request's iterations and the
/// latest one's changes: for the rows on screen only, once per head commit, never while the window
/// is inactive. 25 changed files are more than are counted from git on their own, so the rows
/// show their files and "Count lines", and no mirror is made.
#[test]
fn azure_devops_sizes_are_asked_for_the_rows_on_screen() {
    let fixture = AzureFixture::new("azure-sizes");
    fixture.recorder.enter("listed");
    let mut harness = harness_for(fixture.paths.clone());
    wait_until_unsettled(&mut harness, "the pull request list", |harness| {
        has(harness, "Change 40")
    });
    pump(&mut harness, 30.0);
    wait_background_idle_without_frames(&harness);
    let listed = asked_pull_requests(&fixture.recorder, "listed");
    let on_screen = uncounted_rows(&harness);
    let endpoints = fixture.recorder.endpoints("listed");
    assert!(
        !listed.is_empty() && listed.len() < AZURE_ROWS as usize,
        "the rows on screen, not all {AZURE_ROWS}: {endpoints:?}"
    );
    assert_eq!(
        listed.keys().copied().collect::<BTreeSet<_>>(),
        on_screen,
        "every row on screen got its files, nothing else"
    );
    assert!(listed.values().all(|&asked| asked == 1), "once each: {listed:?}");
    let changes =
        "GET /north/Web/_apis/git/repositories/site/pullrequests/:id/iterations/:id/changes";
    assert_eq!(
        fixture.recorder.endpoints("listed").get(changes).copied(),
        Some(listed.len()),
        "and the latest iteration's changes"
    );
    assert!(
        !fixture.paths.mirrors_dir().exists()
            || std::fs::read_dir(fixture.paths.mirrors_dir())
                .is_ok_and(|mut dir| dir.next().is_none()),
        "no mirror for large pull requests"
    );

    set_minimized(&mut harness, true);
    fixture.recorder.enter("minimized");
    // The wheel turns in frames the hidden window is asked to paint (`scroll_list` steps them);
    // the rest of the half minute runs `App::logic` alone.
    scroll_list(&mut harness, 1200.0);
    pump(&mut harness, 30.0);
    paint_while_hidden(&mut harness);
    wait_background_idle_without_frames(&harness);
    assert_eq!(
        fixture.recorder.count("minimized"),
        0,
        "a minimized window asks nothing: {:?}",
        fixture.recorder.endpoints("minimized")
    );
    assert!(has(&harness, "Counting the lines of !"), "rows that scrolled in wait in place");

    // Visible again, though not focused: the sizes are asked (rule 1 counts a visible window).
    fixture.recorder.enter("visible");
    set_minimized(&mut harness, false);
    set_focus(&mut harness, false);
    pump(&mut harness, 30.0);
    wait_background_idle_without_frames(&harness);
    let visible = asked_pull_requests(&fixture.recorder, "visible");
    assert!(!visible.is_empty(), "the rows that scrolled in are asked once the window shows");
    assert!(
        visible.keys().all(|number| !listed.contains_key(number)),
        "counted rows are not asked again: {visible:?}"
    );
    assert!(
        visible.keys().copied().collect::<BTreeSet<_>>().is_subset(&uncounted_rows(&harness)),
        "only rows on screen: {visible:?}"
    );
    set_focus(&mut harness, true);
    assert_azure_revisit_asks_nothing(&mut harness, &fixture.recorder);
}

/// "All" is the organization's page and its two role units: one list request each per beat, sent
/// a stagger apart (200 ms, ours) within one second. The list's beat first, anchored on the frame
/// that sent its first request in the phase, as [`kept_beat`] is: so a revisit after the time on
/// Settings falls well inside its interval and asks nothing of its own; a relist asks no files of
/// unchanged pull requests. The phase may start inside a beat and hold its tail only, so it counts
/// one to three listings and nothing else (review of prl-schedule-followups' fix round, entry 5:
/// waiting for three listings met the next beat's first ones when the phase began inside a beat,
/// and the count of exactly three failed).
fn assert_azure_revisit_asks_nothing(harness: &mut Harness<'_, ReviewApp>, recorder: &Recorder) {
    let listing = "GET /north/_apis/git/pullrequests";
    wait_background_idle_without_frames(harness);
    recorder.enter("beat");
    landed_frames_until(harness, "the list's beat", |_| {
        recorder.endpoints("beat").contains_key(listing)
    });
    pump_landed(harness, 2.0);
    let beat = recorder.endpoints("beat");
    let listed = beat.get(listing).copied().unwrap_or(0);
    assert!((1..=3).contains(&listed), "one beat's listings: {beat:?}");
    assert_eq!(
        recorder.count("beat"),
        listed,
        "unchanged pull requests keep their files: {beat:?}"
    );
    harness.state_mut().navigator.go(Route::Settings);
    pump_landed(harness, REVISIT_FRESH.as_secs_f64() + 5.0);
    recorder.enter("revisit");
    harness.state_mut().navigator.go(Route::MyPullRequests);
    pump_landed(harness, REVISIT_STAY);
    // The list stayed kept behind Settings: the revisit asks nothing of its own.
    let revisit = recorder.endpoints("revisit");
    let relisted = revisit.get(listing).copied().unwrap_or(0);
    assert_eq!(relisted, 0, "the kept list is current: {revisit:?}");
    assert_eq!(recorder.count("revisit"), 0, "nor any file: {revisit:?}");
}

/// Favorites count their lines whatever their size. The starred repository's pull requests change
/// 25 files, more than are counted on their own (the test above keeps "Count lines" for them while
/// nothing is starred), and are counted from git all the same, without asking for their iterations:
/// the mirror's file list counts the files too. Only rows on screen are counted.
#[test]
fn favorites_always_count_their_lines() {
    let fixture = AzureFixture::with_git("azure-favorites");
    fixture.star_the_repository();
    fixture.recorder.enter("listed");
    let mut harness = harness_for(fixture.paths.clone());
    wait_until_unsettled(&mut harness, "the Favorites card", |harness| {
        has(harness, "Favorites (1 repository), 40 pull requests, expanded")
    });
    // Each file of the fixture's head changes three lines and adds one.
    wait_until_unsettled(&mut harness, "the counted lines of a large favorite", |harness| {
        has(harness, "175 lines changed in 25 files: 100 added, 75 deleted")
    });
    wait_until_unsettled(&mut harness, "every favorite on screen counted", |harness| {
        !has(harness, "Counting the lines of !")
    });
    wait_background_idle_without_frames(&harness);
    assert!(!has(&harness, "not counted"), "no favorite waits for Count lines");
    let endpoints = fixture.recorder.endpoints("listed");
    assert!(
        !endpoints
            .contains_key("GET /north/Web/_apis/git/repositories/site/pullrequests/:id/iterations"),
        "{endpoints:?}"
    );
    let details = endpoints
        .get("GET /north/Web/_apis/git/repositories/site/pullrequests/:id")
        .copied()
        .unwrap_or(0);
    assert!(
        details >= 1 && details < AZURE_ROWS as usize,
        "the rows on screen prepare their page, not all {AZURE_ROWS}: {endpoints:?}"
    );
}

/// How often each Azure DevOps pull request's iterations were asked for in `phase`.
fn asked_pull_requests(recorder: &Recorder, phase: &str) -> BTreeMap<u64, usize> {
    let mut asked = BTreeMap::new();
    for path in recorder.details(|hit, _| hit == phase) {
        let number = path
            .strip_prefix(AZURE_PULL_REQUESTS)
            .and_then(|rest| rest.strip_suffix("/iterations"))
            .and_then(|number| number.parse().ok());
        if let Some(number) = number {
            *asked.entry(number).or_default() += 1;
        }
    }
    asked
}

/// The Azure DevOps rows on screen whose size column shows files without lines.
fn uncounted_rows(harness: &Harness<'_, ReviewApp>) -> BTreeSet<u64> {
    (1..=AZURE_ROWS)
        .filter(|number| {
            harness.query_by_label(&format!("Lines of !{number} not counted")).is_some()
        })
        .collect()
}

/// The git fetches of [`drive_scenario`]'s page steps.
struct ScenarioFetches {
    /// The objects of each fetch until the Files tab listed the files.
    before_files: Vec<usize>,
    /// Fetches while 20 diffs were browsed.
    while_browsing: usize,
}

fn run_scenario(file_count: usize) {
    let (fixture, fetches, opening) = drive_scenario(file_count);
    assert_list_phases(&fixture);
    assert_browsing_reads_the_mirror(&fixture, &fetches, &opening);
    assert_pipeline_rounds(&fixture);
    assert_blob_chunks(file_count, &fetches);
}

/// The list, a merge request's overview, its Files tab with 20 diffs, its running pipelines, a job
/// log and the list again, each phase recorded; prints the report. Also returns the writes other
/// tests finished while the merge request opened.
fn drive_scenario(file_count: usize) -> (Fixture, ScenarioFetches, NeighbourWrites) {
    let fixture = Fixture::new(&format!("scenario-{file_count}"), file_count);
    let mut phases: Vec<(&'static str, f64)> = Vec::new();

    fixture.recorder.enter("My pull requests (60 s)");
    let mut harness = fixture.harness();
    // The phase is anchored on the list's first ask, which the start's frames sent: it ends 60 s
    // after them, well before the next beat (120 s after the ask and its jitter), however long a
    // loaded machine takes to answer the first listing.
    let started = harness_time(&harness);
    wait_in_real_time(&mut harness, "the pull request list", |harness| has(harness, "Change 27"));
    let waited = harness_time(&harness) - started;
    pump(&mut harness, (60.0 - waited).max(0.0));
    phases.push(("My pull requests (60 s)", 60.0));

    enter_phase(&fixture.recorder, &harness, "Open MR + Overview (20 s)");
    let window = SharingWindow::open(api_writes(&fixture.recorder));
    fixture.opening.arm();
    harness.state_mut().navigator.go(Route::PullRequest(fixture.key()));
    wait_until_unsettled(&mut harness, "the overview", |harness| has(harness, "Budget scenario"));
    pump(&mut harness, 20.0);
    // Simulated seconds pass faster than git works; a person reading the overview gives the
    // chunked download of the changed blobs (line counts) this time.
    wait_idle(&mut harness);
    // The changed files' grammar compiles while the overview shows, from the mirror's file list:
    // the phase's request counts below hold with it.
    wait_until_unsettled(&mut harness, "the files' grammar warmed on the overview", |harness| {
        held_languages(harness, &fixture).iter().any(|language| language == "Rust")
    });
    phases.push(("Open MR + Overview (20 s)", 20.0));
    let fetched_before_files = fixture.git_fetch_objects();
    let fetches_before_files = fetched_before_files.len();

    let files_label = format!("Files ({})", cv_widgets::numbers::group_digits(file_count));
    wait_until_unsettled(&mut harness, "the file list", |harness| {
        harness.query_by_label(&files_label).is_some()
    });
    // The phase starts once the Files tab shows: a probe while the Overview still shows refreshes
    // its running checks too (the click lands over a few frames), and belongs to the Overview,
    // also when its requests are still on the way.
    harness.click_at(harness.get_by_label(&files_label).rect());
    wait_until_unsettled(&mut harness, "the Files tab", |harness| {
        harness.query_by_label(&files_label).is_some_and(|tab| {
            tab.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
        })
    });
    wait_idle(&mut harness);
    enter_phase(&fixture.recorder, &harness, "Files + 20 diffs (60 s)");
    let opening = window.close(api_writes(&fixture.recorder));
    let started = harness_time(&harness);
    for _ in 0..20 {
        harness.key_press(egui::Key::J);
        pump(&mut harness, 2.0);
    }
    let browsed = harness_time(&harness) - started;
    pump(&mut harness, (60.0 - browsed).max(0.0));
    phases.push(("Files + 20 diffs (60 s)", 60.0));
    let fetches_while_browsing = fixture.git_fetches() - fetches_before_files;

    enter_phase(&fixture.recorder, &harness, "Pipelines, running (3 min)");
    let started = harness_time(&harness);
    harness.click_at(harness.get_by_label("Pipelines").rect());
    wait_until_unsettled(&mut harness, "the jobs", |harness| has(harness, "test-3-1"));
    // A loaded machine stretches the wait over simulated seconds; the phase stays 3 min.
    let waited = harness_time(&harness) - started;
    pump(&mut harness, (180.0 - waited).max(0.0));
    phases.push(("Pipelines, running (3 min)", 180.0));

    enter_phase(&fixture.recorder, &harness, "Job log (10 s)");
    // 40 job rows: the filter brings the job into view, its row opens the log.
    filter_checks(&mut harness, "test-3-2");
    click_first(&mut harness, "test-3-2 in");
    pump(&mut harness, 10.0);
    phases.push(("Job log (10 s)", 10.0));

    let beat = kept_beat(&mut harness, &fixture);
    enter_phase(&fixture.recorder, &harness, "Back to list + idle (5 min)");
    harness.state_mut().navigator.go(Route::MyPullRequests);
    let since_beat = harness_time(&harness) - beat;
    // Landed frames: each relist's answer lands, and its rows ask their checks, before the next
    // frame, so the phase holds the same requests on every machine.
    pump_landed(&mut harness, (300.0 - since_beat).max(0.0));
    phases.push(("Back to list + idle (5 min)", 300.0));

    let report = fixture.report(&phases);
    println!(
        "{report}git: {fetches_before_files} fetches until the files were listed, {fetches_while_browsing} while browsing 20 diffs\n"
    );
    let fetches = ScenarioFetches {
        before_files: fetched_before_files,
        while_browsing: fetches_while_browsing,
    };
    (fixture, fetches, opening)
}

/// The phase "Kept beat" of the scenario: a beat of the overview kept behind the page, and the
/// egui time it is anchored on, its first list request. A beat whose last request came a few
/// frames later is not taken for the start (review of prl-schedule's fix rounds, finding 12). Its
/// three listings (the group's and the user's two own lists) go out a stagger apart (200 ms, ours),
/// all within the next 2 s: 5 min from the anchor hold exactly two more beats. The phase itself is
/// not counted: when it starts inside a beat, it holds only that beat's tail. The anchor is the
/// frame that sent the request (landed frames): before, it was the first frame that saw it, which
/// a loaded machine put frames later, so the 5 min could reach the third beat (point 7 of the
/// fix round: three group listings where two were expected, under load).
fn kept_beat(harness: &mut Harness<'_, ReviewApp>, fixture: &Fixture) -> f64 {
    enter_phase(&fixture.recorder, harness, "Kept beat");
    let is_listing = |endpoint: &String| endpoint == GROUP_LISTING || endpoint == MINE_LISTING;
    let beat = landed_frames_until(harness, "the kept overview's beat", |_| {
        fixture.recorder.endpoints("Kept beat").keys().any(is_listing)
    });
    pump_landed(harness, 2.0);
    beat
}

/// The API writes the mock GitLab received so far, as `review_core::http` tells them: every
/// request but a GET and a GraphQL query (the GitLab provider sends no GraphQL mutation).
fn api_writes(recorder: &Recorder) -> usize {
    let is_read =
        |endpoint: &str| endpoint.starts_with("GET ") || endpoint.starts_with("POST /api/graphql");
    recorder.details(|_, endpoint| !is_read(endpoint)).len()
}

/// The list asks once and its rows' checks once; back on it, the card on screen refreshes every
/// interval, with its rows' checks.
fn assert_list_phases(fixture: &Fixture) {
    let count = |phase: &str| fixture.recorder.count(phase);
    let listed = fixture.recorder.endpoints("My pull requests (60 s)");
    let journal = fixture.journal();
    assert_eq!(
        count("My pull requests (60 s)"),
        5,
        "the group's listing and the user's created and review lists, one GraphQL request for its line counts and one for its rows' checks, no refresh within its interval: {listed:?}{journal}"
    );
    assert_eq!(listed.get(MINE_LISTING).copied(), Some(2), "{listed:?}");
    assert_eq!(listed.get(GRAPHQL).copied(), Some(1), "{listed:?}");
    assert_eq!(listed.get(STATUSES).copied(), Some(1), "{listed:?}");
    // The overview stayed kept behind the merge request page at its interval, so the revisit finds
    // it current and asks nothing of its own. The phase starts with a whole kept beat behind it
    // (`drive_scenario`), and the card on screen refreshes every interval (120 s and the
    // connection's jitter of up to 10 %, ours): exactly two beats in 5 min, each the group's
    // listing and the user's two own lists. Every relist renews its rows' checks and votes (one
    // GraphQL request for the project's rows); the rows that show again ask for theirs once,
    // relisted behind the page since their last request.
    let revisit = fixture.recorder.endpoints("Back to list + idle (5 min)");
    let hits = |endpoint: &str| revisit.get(endpoint).copied().unwrap_or(0);
    let log = fixture.phase_log("Back to list + idle (5 min)");
    assert_eq!(hits(GROUP_LISTING), 2, "two beats: {revisit:?}{log}{journal}");
    assert_eq!(hits(MINE_LISTING), 4, "two beats: {revisit:?}{log}{journal}");
    assert_eq!(hits(STATUSES), 3, "the revisit and each beat: {revisit:?}{journal}");
    let listed = hits(GROUP_LISTING) + hits(MINE_LISTING) + hits(STATUSES);
    assert_eq!(count("Back to list + idle (5 min)"), listed, "nothing else: {revisit:?}");
}

/// The overview loads the merge request once; the Files tab reads its diffs from the mirror and
/// asks the API only for the live-update probe: the merge request, its approvals and reviewers
/// every 30 s, never the discussions. `opening`: the writes of other tests while it opened.
fn assert_browsing_reads_the_mirror(
    fixture: &Fixture,
    fetches: &ScenarioFetches,
    opening: &NeighbourWrites,
) {
    let endpoint = |endpoints: &BTreeMap<String, usize>, name: &str| {
        endpoints
            .get(&format!("GET /api/v4/projects/:project/merge_requests/:id{name}"))
            .copied()
            .unwrap_or(0)
    };
    let browsing = fixture.recorder.endpoints("Files + 20 diffs (60 s)");
    let probes = endpoint(&browsing, "/approvals");
    assert!(probes <= 2, "one live-update probe per 30 s: {browsing:?}");
    // The overview kept behind the page may relist at its interval within the phase (at most one
    // beat); every other request is the page's.
    assert_kept_beats(&browsing, 60.0);
    let page_reads: usize = browsing
        .iter()
        .filter(|(endpoint, _)| !is_kept_listing(endpoint))
        .map(|(_, hits)| hits)
        .sum();
    assert_eq!(
        page_reads,
        3 * probes,
        "diffs come from the git mirror; only the probe asks the API: {browsing:?}"
    );
    let open = fixture.recorder.endpoints("Open MR + Overview (20 s)");
    // Every merge request read goes with its approvals (the detail, a probe) or its pipelines (a
    // runs load); the threads' read joins the runs' as the page opens ([`OpeningReads`]; one read
    // more when a neighbour's write ends the sharing).
    opening.assert_count(
        endpoint(&open, ""),
        endpoint(&open, "/approvals") + endpoint(&open, "/pipelines"),
        1,
        &format!("{open:?}"),
    );
    assert_eq!(
        endpoint(&open, "/discussions"),
        1,
        "an unchanged merge request is not reloaded: {open:?}"
    );
    assert_eq!(fetches.while_browsing, 0, "diffs and syntax colors read the local mirror");
}

/// The running pipelines refresh once per 15 s.
fn assert_pipeline_rounds(fixture: &Fixture) {
    let live = fixture.recorder.endpoints("Pipelines, running (3 min)");
    let rounds = live
        .get("GET /api/v4/projects/:project/merge_requests/:id/pipelines")
        .copied()
        .unwrap_or(0);
    assert!(
        rounds <= 13,
        "the first load, then one round per 15 s while a run is going: {rounds} rounds"
    );
}

/// The mirror fetches commits and trees, then the changed blobs in chunks. The thread excerpts'
/// diffs wait in the mirror for the count's chunks: no file is fetched on its own.
fn assert_blob_chunks(file_count: usize, fetches: &ScenarioFetches) {
    let chunks = review_git::download_chunk_sizes(file_count);
    assert_eq!(
        fetches.before_files.len(),
        1 + chunks.len(),
        "commits and trees, then the changed blobs in chunks of {chunks:?} files: objects per fetch {:?}",
        fetches.before_files
    );
}

/// Starts `phase` and lets landed frames pass ([`landed_frames_until`]) until the overview's group
/// listing reached the host in it; the frames' time of the frame that sent it. A phase that starts
/// after that knows when the list's next load is due, on every machine.
fn wait_for_listing(harness: &mut Harness<'_, ReviewApp>, fixture: &Fixture, phase: &str) -> f64 {
    wait_background_idle_without_frames(harness);
    fixture.recorder.enter(phase);
    landed_frames_until(harness, "the overview's next listing", |_| {
        fixture.recorder.endpoints(phase).contains_key(GROUP_LISTING)
    })
}

fn open_pipelines(harness: &mut Harness<'_, ReviewApp>, fixture: &Fixture) {
    wait_until_unsettled(harness, "the pull request list", |harness| has(harness, "Change 27"));
    harness.state_mut().navigator.go(Route::PullRequest(fixture.key()));
    wait_until_unsettled(harness, "the overview", |harness| has(harness, "Budget scenario"));
    harness.click_at(harness.get_by_label("Pipelines").rect());
    wait_until_unsettled(harness, "the jobs", |harness| has(harness, "test-3-1"));
    pump(harness, 20.0);
}

/// Starts `phase` once the background work in flight has finished
/// ([`wait_background_idle_without_frames`]): what the last phase started (a job log's download, a
/// probe) reaches the host in that phase, however long a loaded machine takes to send it.
fn enter_phase(recorder: &Recorder, harness: &Harness<'_, ReviewApp>, phase: &str) {
    wait_background_idle_without_frames(harness);
    recorder.enter(phase);
}

/// The phase just counted ended before the lists' first beat can be due: every listing was asked
/// at or after time 0, so none is due again before [`LIST_INTERVAL`] (2 s clear of it). The waits
/// before the count step frames while real work finishes, so a slow machine moves the phase on
/// the frames' clock; it then fails here, naming the cause, and not with a beat's listing counted.
fn assert_before_the_first_beat(harness: &Harness<'_, ReviewApp>) {
    let now = harness_time(harness);
    let first_beat = LIST_INTERVAL.as_secs_f64();
    assert!(
        now + 2.0 < first_beat,
        "slow start: the phase reaches the lists' first beat ({now} s)"
    );
}

/// Waits in real time, without a frame, until the background work in flight has finished, so the
/// requests it sends land in the current phase and no simulated time passes.
fn wait_background_idle_without_frames(harness: &Harness<'_, ReviewApp>) {
    let _step = cv_testkit::step("waiting without a frame for the background work to end");
    let started = Instant::now();
    while harness.state().services.background.running() > 0 {
        assert!(started.elapsed() < LIMIT, "background work did not finish");
        cv_testkit::let_threads_run(Duration::from_millis(2));
    }
}

/// Waits in real time, without a frame, until no request to `origin`'s `api` holds a slot of its
/// paused gate or waits for one. A request let through before the pause holds its slot until the
/// head of its answer is back, so it has reached the host by then; every later one waits out the
/// pause or fails at the gate. So the next request of this `api` that the host sees is "Retry
/// now"'s probe, for as long as the pause lasts; requests of the host's other API are not covered.
/// A hold or a phase of this `api` armed after this one meets no request of an earlier phase still
/// on its way. Not [`wait_background_idle_without_frames`]: a request that waits out the pause
/// keeps its work running until the pause ends.
fn wait_for_the_paused_gate_to_drain(origin: &str, api: review_core::http::Api) {
    let _step = cv_testkit::step(format!("waiting without a frame for {origin}'s {api:?} gate"));
    assert!(
        review_core::http::pause_of(origin, api).is_some(),
        "{origin}'s {api:?} gate is paused"
    );
    let started = Instant::now();
    loop {
        let slots = review_core::http::slots(origin, api);
        if slots.held.iter().all(|held| *held == 0) && slots.queued == 0 {
            return;
        }
        assert!(started.elapsed() < LIMIT, "requests stayed at the paused gate: {slots:?}");
        cv_testkit::let_threads_run(Duration::from_millis(2));
    }
}

/// One frame ([`walkthrough::step`]), then real time without a frame until the background work in
/// flight has finished: what the frame sent reached the host and landed before the next frame. A
/// count over landed frames covers the same simulated time on every machine: a slow answer, a
/// slow git job or a starved test thread costs real time, never frames (review of
/// prl-schedule-followups' fix round, point 7). Not [`walkthrough::frame_and_land`], which waits
/// only until the lists are quiet: the walkthroughs here count also the rows' checks and the git
/// jobs an answer starts, which run as background work after the list load landed.
fn landed_frame(harness: &mut Harness<'_, ReviewApp>) {
    walkthrough::step(harness);
    wait_background_idle_without_frames(harness);
}

/// [`pump`] in landed frames ([`landed_frame`]): `seconds` of simulated time pass, and every
/// request they sent, and every request an answer of theirs led to, went out at a fixed time.
fn pump_landed(harness: &mut Harness<'_, ReviewApp>, seconds: f64) {
    let _step = cv_testkit::step(format!("letting {seconds} s pass in landed frames"));
    let (started, end) = (Instant::now(), harness_time(harness) + seconds);
    while harness_time(harness) < end {
        assert!(started.elapsed() < LIMIT, "{seconds} s of simulated time did not pass");
        landed_frame(harness);
    }
}

/// Landed frames ([`landed_frame`]) until `is_done` holds; the frames' time of the frame it held
/// at. When `is_done` waits for a request, that is the time of the frame that sent it: the anchor
/// of a phase counted from a list's load, which its next load is due from.
fn landed_frames_until(
    harness: &mut Harness<'_, ReviewApp>,
    what: &str,
    is_done: impl Fn(&Harness<'_, ReviewApp>) -> bool,
) -> f64 {
    let _step = cv_testkit::step(format!("landed frames until {what}"));
    let started = Instant::now();
    while !is_done(harness) {
        assert!(started.elapsed() < LIMIT, "timed out waiting for {what}");
        landed_frame(harness);
    }
    harness_time(harness)
}

/// The languages whose compiled grammars the fixture's pull request page keeps.
fn held_languages(harness: &Harness<'_, ReviewApp>, fixture: &Fixture) -> Vec<String> {
    let key = fixture.key();
    harness
        .state()
        .pull_requests
        .iter()
        .find(|(open, _)| *open == key)
        .map(|(_, page)| page.held_languages())
        .unwrap_or_default()
}

fn harness_time(harness: &Harness<'_, ReviewApp>) -> f64 {
    harness.ctx.input(|input| input.time)
}

/// [`wait_until_unsettled`] for work that takes real time, such as git reading a diff: egui's time
/// follows the wall clock meanwhile instead of going on by [`walkthrough::LONG_SESSION_STEP`] a
/// frame, so a loaded machine does not stretch the work over simulated minutes. Afterwards it goes
/// on by the step again.
fn wait_in_real_time(
    harness: &mut Harness<'_, ReviewApp>,
    what: &str,
    is_done: impl Fn(&Harness<'_, ReviewApp>) -> bool,
) {
    let _step = cv_testkit::step(format!("waiting in real time for {what}"));
    let (started, time) = (Instant::now(), harness_time(harness));
    loop {
        harness.input_mut().time = Some(time + started.elapsed().as_secs_f64());
        harness.step();
        if is_done(harness) {
            break;
        }
        assert!(started.elapsed() < LIMIT, "timed out waiting for {what}");
        cv_testkit::let_threads_run(Duration::from_millis(10));
    }
    harness.input_mut().time = None;
}

struct Fixture {
    host: MockHost,
    recorder: Arc<Recorder>,
    paths: AppPaths,
    /// Unique per test: request counters and rate-limit notices are kept per connection id.
    connection_id: String,
    /// Real time the group listing takes to answer.
    listing_delay: Arc<Mutex<Duration>>,
    /// The requests left the group listing reports of [`QUOTA`]; nothing reported while `None`.
    quota_left: Arc<Mutex<Option<u64>>>,
    /// Holds the merge request read the page's loads share as it opens.
    opening: Arc<OpeningReads>,
    _scratch: ScratchDir,
}

impl Fixture {
    fn new(name: &str, file_count: usize) -> Self {
        Self::with_token(name, file_count, Some(MOCK_TOKEN))
    }

    fn with_token(name: &str, file_count: usize, token: Option<&str>) -> Self {
        Self::build(name, file_count, token, 0)
    }

    /// An anonymous connection whose merge request lists `older` finished pipelines of earlier
    /// commits after the head commit's running one.
    fn with_older_pipelines(name: &str, older: u64) -> Self {
        Self::build(name, 30, None, older)
    }

    fn build(name: &str, file_count: usize, token: Option<&str>, older_pipelines: u64) -> Self {
        let scratch = ScratchDir::new(&format!("budget-{name}"));
        let (repository, base, head) =
            build_repository(&scratch.path().join("remote.git"), file_count);
        let recorder = Arc::new(Recorder::default());
        let listing_delay = Arc::new(Mutex::new(Duration::ZERO));
        let quota_left = Arc::new(Mutex::new(None));
        let opening = Arc::new(OpeningReads::default());
        let mock = |base_url: &str| MockGitLab {
            recorder: recorder.clone(),
            base_url: base_url.to_owned(),
            clone_url: file_url(&repository),
            base,
            head,
            older_pipelines,
            listing_delay: listing_delay.clone(),
            quota_left: quota_left.clone(),
        };
        let host = MockHost::relayed(mock, opening.clone());
        let connection_id = format!("budget-{name}");
        let connection = Connection {
            name: "Mock GitLab".to_owned(),
            organizations: vec!["group".to_owned()],
            token: token.map(str::to_owned),
            ..samples::connection(&connection_id, ProviderKind::GitLab, &host.uri())
        };
        let paths = saved_paths(&scratch, &[connection]);
        Self {
            host,
            recorder,
            paths,
            connection_id,
            listing_delay,
            quota_left,
            opening,
            _scratch: scratch,
        }
    }

    /// The app on the fixture. Its phases let simulated minutes pass without a pointer, which
    /// would count as the user's pauses; the return after one is measured on its own.
    fn harness(&self) -> Harness<'static, ReviewApp> {
        let mut harness = harness_for(self.paths.clone());
        harness.state_mut().attention = Attention::without_pauses();
        harness
    }

    /// [`Self::harness`] after its first frames only ([`startup::first_frames`]): for a test that
    /// checks a state while the app still loads. A settled start runs frames until nothing asks
    /// for a repaint, and the spinner of a running load asks every frame: a slow host's answer
    /// would land before the test sees the first frame.
    fn loading_harness(&self) -> Harness<'static, ReviewApp> {
        let paths = self.paths.clone();
        let mut harness = startup::first_frames(long_session_builder(), |creation| {
            ReviewApp::new(creation, paths, cv_providers::create_provider)
        });
        harness.state_mut().attention = Attention::without_pauses();
        harness
    }

    /// Another connection with a token to the same mock, `{connection_id}-{suffix}`: its card lists
    /// group `group-{suffix}`, with the same merge requests, below the fixture's.
    fn add_connection(&self, suffix: &str) {
        let mut store = ConnectionStore::open(&self.paths).expect("the store");
        store
            .upsert(Connection {
                name: format!("Mock GitLab {suffix}"),
                organizations: vec![format!("group-{suffix}")],
                token: Some(MOCK_TOKEN.to_owned()),
                ..samples::connection(
                    &format!("{}-{suffix}", self.connection_id),
                    ProviderKind::GitLab,
                    &self.host.uri(),
                )
            })
            .expect("store the connection");
    }

    /// The group listing reports `left` requests of [`QUOTA`] left from now on.
    fn report_quota(&self, left: u64) {
        *self.quota_left.lock().unwrap_or_else(PoisonError::into_inner) = Some(left);
    }

    /// Lets the group listing answer after `delay` of real time from now on.
    fn delay_listing(&self, delay: Duration) {
        *self.listing_delay.lock().unwrap_or_else(PoisonError::into_inner) = delay;
    }

    /// The next request to `path` gets a 429 with `Retry-After` (not counted by the recorder).
    fn limit_once(&self, path: &str, retry_after_secs: u64) {
        self.limit_once_after(path, retry_after_secs, Duration::ZERO);
    }

    /// The next GraphQL request for the list rows' checks gets a 429 with `Retry-After`.
    fn limit_row_statuses_once(&self, retry_after_secs: u64) {
        let limited = ResponseTemplate::new(429)
            .insert_header("Retry-After", retry_after_secs.to_string().as_str())
            .set_body_string("Retry later");
        let mock = wiremock::Mock::given(wiremock::matchers::path("/api/graphql"))
            .and(wiremock::matchers::body_string_contains("headPipeline"))
            .respond_with(limited)
            .up_to_n_times(1)
            .with_priority(1);
        self.host.mount(mock);
    }

    /// [`Self::limit_once`] with the 429 arriving `delay` after the request.
    fn limit_once_after(&self, path: &str, retry_after_secs: u64, delay: Duration) {
        let limited = ResponseTemplate::new(429)
            .insert_header("Retry-After", retry_after_secs.to_string().as_str())
            .insert_header("RateLimit-Remaining", "0")
            .set_body_string("Retry later")
            .set_delay(delay);
        let mock = wiremock::Mock::given(wiremock::matchers::path(path))
            .respond_with(limited)
            .up_to_n_times(1)
            .with_priority(1);
        self.host.mount(mock);
    }

    fn key(&self) -> PullRequestKey {
        PullRequestKey {
            connection_id: self.connection_id.clone(),
            repository_key: PROJECT.to_owned(),
            number: IID,
        }
    }

    /// Fetches from the remote into the partial clone: each leaves one promisor pack.
    fn git_fetches(&self) -> usize {
        self.git_fetch_objects().len()
    }

    /// The objects each fetch from the remote brought, from its pack's index (version 2: the
    /// object count is the last entry of the fan-out table after the 8-byte header).
    fn git_fetch_objects(&self) -> Vec<usize> {
        let Ok(mirrors) = std::fs::read_dir(self.paths.mirrors_dir()) else {
            return Vec::new();
        };
        mirrors
            .flatten()
            .filter_map(|mirror| std::fs::read_dir(mirror.path().join("objects").join("pack")).ok())
            .flat_map(Iterator::flatten)
            .filter(|pack| pack.path().extension().is_some_and(|extension| extension == "promisor"))
            .map(|pack| {
                let index = std::fs::read(pack.path().with_extension("idx")).expect("pack index");
                let count = index.get(1028..1032).and_then(|bytes| bytes.try_into().ok());
                u32::from_be_bytes(count.expect("a version 2 pack index")) as usize
            })
            .collect()
    }

    /// The lists' journal so far (`cv_services::lists::journal`), for a failure's message: which
    /// unit loaded when, in which class.
    fn journal(&self) -> String {
        let text = std::fs::read_to_string(self.paths.list_journal_file()).unwrap_or_default();
        format!("\n=== The lists' journal ===\n{text}")
    }

    /// The host's requests of `phase` in the order it got them (their paths), for a failure's
    /// message beside [`Self::journal`].
    fn phase_log(&self, phase: &str) -> String {
        let paths = self.recorder.details(|hit, _| hit == phase);
        format!("\n=== The host's requests in \"{phase}\" ===\n{}\n", paths.join("\n"))
    }

    fn report(&self, phases: &[(&str, f64)]) -> String {
        let mut report = format!("\n=== Request budget against {} ===\n", self.host.uri());
        for (phase, seconds) in phases {
            let count = self.recorder.count(phase);
            let per_minute = count as f64 / (seconds / 60.0);
            writeln!(report, "{phase}: {count} requests, {per_minute:.1}/min").unwrap();
            for (endpoint, hits) in self.recorder.endpoints(phase) {
                writeln!(report, "    {hits:>4}  {endpoint}").unwrap();
            }
        }
        report
    }
}

/// The app on `paths`, in a 1440 × 900 window, once its start settled.
fn harness_for(paths: AppPaths) -> Harness<'static, ReviewApp> {
    walkthrough::app_with(long_session_builder(), paths, cv_providers::create_provider)
}

const AZURE_ROWS: u64 = 40;
/// Changed files of each Azure DevOps pull request: more than are counted from git on their own.
const AZURE_FILES: usize = 25;
const AZURE_PULL_REQUESTS: &str = "/north/Web/_apis/git/repositories/site/pullrequests/";

/// An Azure DevOps connection (organization `north`) against [`MockAzure`].
struct AzureFixture {
    _host: MockHost,
    recorder: Arc<Recorder>,
    paths: AppPaths,
    connection_id: String,
    _scratch: ScratchDir,
}

impl AzureFixture {
    fn new(name: &str) -> Self {
        Self::build(name, false)
    }

    /// [`Self::new`] whose repository `north/Web/site` is served over git's smart HTTP protocol,
    /// every pull request changing [`AZURE_FILES`] files of the same two commits.
    fn with_git(name: &str) -> Self {
        Self::build(name, true)
    }

    fn build(name: &str, has_git: bool) -> Self {
        let scratch = ScratchDir::new(&format!("budget-{name}"));
        let git = has_git.then(|| {
            let project_root = scratch.path().join("git");
            let (_, base, head) =
                build_repository(&project_root.join("north/Web/_git/site"), AZURE_FILES);
            AzureGit { project_root, base, head }
        });
        let recorder = Arc::new(Recorder::default());
        let host = MockHost::start(|_| MockAzure { recorder: recorder.clone(), git });
        let connection_id = format!("budget-{name}");
        let connection = Connection {
            name: "Mock Azure DevOps".to_owned(),
            organizations: vec!["north".to_owned()],
            token: Some("ado-mock-only".to_owned()),
            ..samples::connection(&connection_id, ProviderKind::AzureDevOps, &host.uri())
        };
        let paths = saved_paths(&scratch, &[connection]);
        Self { _host: host, recorder, paths, connection_id, _scratch: scratch }
    }

    /// Stars `north/Web/site` before the app starts.
    fn star_the_repository(&self) {
        let mut settings = AppSettings::load(&self.paths.settings_file()).expect("no settings yet");
        settings.favorites.toggle(&self.connection_id, AZURE_REPOSITORY);
        settings.save(&self.paths.settings_file()).expect("save the favorite");
    }
}

const AZURE_REPOSITORY: &str = "north/Web/site";

/// The repository behind [`AzureFixture::with_git`]: `{project_root}/north/Web/_git/site`, and the
/// two commits every pull request compares.
struct AzureGit {
    project_root: PathBuf,
    base: String,
    head: String,
}

/// A scripted Azure DevOps REST API 7.1: [`AZURE_ROWS`] active pull requests of `north/Web/site`
/// (paged by `$top`/`$skip`, in the organization's listing and the repository's), each with one
/// iteration of [`AZURE_FILES`] changed files and a passed build policy, and the repository; with
/// `git`, also their details.
struct MockAzure {
    recorder: Arc<Recorder>,
    git: Option<AzureGit>,
}

impl Respond for MockAzure {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let path = request.url.path().to_owned();
        self.recorder.record(format!("{} {}", request.method, template(&path)), path.clone());
        if let Some(git) = self.git.as_ref().filter(|_| path.starts_with("/north/Web/_git/")) {
            return super::github_mock::SmartGit { project_root: git.project_root.clone() }
                .respond(request);
        }
        let param = |name: &str| {
            request
                .url
                .query_pairs()
                .find(|(key, _)| key == name)
                .and_then(|(_, value)| value.parse::<usize>().ok())
        };
        let pull_request = path
            .strip_prefix(AZURE_PULL_REQUESTS)
            .and_then(|rest| rest.split_once('/'))
            .map(|(_, rest)| rest);
        let row = |id: u64| azure_pull_request(id, self.git.as_ref());
        // A pull request's detail: what preparing its page (and counting it from git) reads first.
        if let Some(number) = path
            .strip_prefix(AZURE_PULL_REQUESTS)
            .and_then(|number| number.parse::<u64>().ok())
            .filter(|_| self.git.is_some())
        {
            return ResponseTemplate::new(200).set_body_json(row(number));
        }
        let body = match (path.as_str(), pull_request) {
            ("/north/_apis/connectionData", _) => {
                json!({ "authenticatedUser": { "id": "me-id", "providerDisplayName": "Ada" } })
            }
            (
                "/north/_apis/git/pullrequests"
                | "/north/Web/_apis/git/repositories/site/pullrequests",
                _,
            ) => {
                let (skip, top) = (param("$skip").unwrap_or(0), param("$top").unwrap_or(100));
                let rows: Vec<Value> =
                    (1..=AZURE_ROWS).rev().map(row).skip(skip).take(top).collect();
                json!({ "count": rows.len(), "value": rows })
            }
            ("/north/Web/_apis/git/repositories/site", _) => {
                json!({ "id": "site-id", "name": "site", "project": { "id": "web-id", "name": "Web" } })
            }
            // The list rows' checks: one passed build policy each.
            ("/north/Web/_apis/policy/evaluations", _) => json!({ "count": 1, "value": [{
                "status": "approved",
                "configuration": { "isBlocking": true, "isEnabled": true, "type": { "displayName": "Build" } }
            }] }),
            (_, Some("iterations")) => json!({ "count": 1, "value": [{ "id": 1 }] }),
            (_, Some("iterations/1/changes")) => {
                let entries: Vec<Value> = (1..=AZURE_FILES)
                    .map(|index| json!({ "changeTrackingId": index, "changeId": index, "item": { "path": format!("/src/f{index}.rs") }, "changeType": "edit" }))
                    .collect();
                json!({ "changeEntries": entries })
            }
            _ => {
                return ResponseTemplate::new(404).set_body_json(json!({ "message": "Not found" }));
            }
        };
        ResponseTemplate::new(200).set_body_json(body)
    }
}

/// An active pull request of `north/Web/site`; higher numbers are newer. With `git` it compares
/// that repository's two commits, else made-up ones.
fn azure_pull_request(id: u64, git: Option<&AzureGit>) -> Value {
    let (base, head) = git.map_or_else(
        || (format!("{:040x}", 1_000_000), format!("{id:040x}")),
        |git| (git.base.clone(), git.head.clone()),
    );
    json!({
        "pullRequestId": id, "status": "active", "title": format!("Change {id}"),
        "repository": { "id": "site-id", "name": "site", "project": { "id": "web-id", "name": "Web" } },
        "createdBy": { "id": "author", "displayName": "Grace" },
        "creationDate": format!("2026-10-10T{:02}:{:02}:00Z", id / 60, id % 60),
        "sourceRefName": format!("refs/heads/feature/{id}"), "targetRefName": "refs/heads/main",
        "lastMergeSourceCommit": { "commitId": head },
        "lastMergeTargetCommit": { "commitId": base },
        "reviewers": [],
    })
}

/// The merge request's pipelines as GraphQL names them: the head pipeline has a `workflow:name`.
fn pipeline_names() -> Value {
    let pipelines = json!([
        { "id": format!("gid://gitlab/Ci::Pipeline/{PIPELINE_ID}"), "name": "Budget pipeline", "mergeRequestEventType": "DETACHED" }
    ]);
    json!({ "data": { "projects": { "nodes": [{ "mergeRequest": { "pipelines": { "nodes": pipelines } } }] } } })
}

/// The list rows' checks of the merge requests a request names: a passed pipeline, but [`IID`]'s
/// running one.
fn row_statuses(request: &Request) -> Value {
    let nodes: Vec<Value> = iids(&request.body)
        .into_iter()
        .map(|iid| {
            let status = if iid == IID { "RUNNING" } else { "SUCCESS" };
            json!({ "iid": iid.to_string(), "headPipeline": { "status": status, "stages": { "nodes": [] } } })
        })
        .collect();
    json!({ "data": { "project": { "mergeRequests": { "nodes": nodes } } } })
}

/// The merge request read that the threads' and the runs' loads both send as the page opens,
/// identical, so the second joins the first in flight (`review_core::http`). wiremock answers it
/// at once, before a loaded machine may have run the second load as far as its read: then nothing
/// is in flight to join, and the read goes out twice (GitLab job "test" of pipeline 5302, 7 reads
/// against 6). A host takes far longer to answer. Once armed, the relay holds the first such read's
/// answer until both loads asked for their other half (discussions, pipelines), which each sends
/// right after its merge request read joined or went out: the join no longer rests on timing.
///
/// It also holds, on request, the answer to the next GET of a path the test names until the test
/// lets it go ([`Self::hold_next`], [`Self::let_go`]): a "Retry now" probe stays out for as long
/// as the test looks at it.
#[derive(Default)]
struct OpeningReads {
    state: Mutex<OpeningState>,
    changed: Condvar,
}

#[derive(Default)]
struct OpeningState {
    stage: OpeningStage,
    has_discussions: bool,
    has_pipelines: bool,
    /// The paths whose next GET is held, the first of them to reach the relay.
    next: Vec<String>,
    /// A GET of one of those paths is held now.
    is_holding: bool,
}

#[derive(Default, PartialEq, Eq)]
enum OpeningStage {
    /// Every read goes out at once.
    #[default]
    Unarmed,
    /// The next read of the merge request waits.
    Armed,
    /// That read is held, or was: later ones go out at once.
    Held,
}

impl OpeningReads {
    /// Holds the next read of the merge request from now on.
    fn arm(&self) {
        self.state().stage = OpeningStage::Armed;
    }

    fn state(&self) -> MutexGuard<'_, OpeningState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Holds the answer to the next GET of any of `paths` (with any query) from now on: the first
    /// that comes is held, the others go out.
    fn hold_next(&self, paths: &[&str]) {
        self.state().next = paths.iter().map(|path| (*path).to_owned()).collect();
    }

    /// Whether a GET of a named path is held now.
    fn is_holding(&self) -> bool {
        self.state().is_holding
    }

    /// Lets the held answer go out.
    fn let_go(&self) {
        self.state().is_holding = false;
        self.changed.notify_all();
    }

    /// Whether `target` (a request line's) is the next GET of a named path; it is held from now on.
    fn holds_named(state: &mut OpeningState, target: &[u8]) -> bool {
        let is_named = state.next.iter().any(|path| {
            let rest = target.strip_prefix(path.as_bytes());
            rest.is_some_and(|rest| rest.is_empty() || rest.starts_with(b"?"))
        });
        if !is_named {
            return false;
        }
        state.next.clear();
        state.is_holding = true;
        true
    }
}

impl Hold for OpeningReads {
    fn holds(&self, line: &[u8]) -> bool {
        if let Some(target) =
            line.strip_prefix(b"GET ").and_then(|rest| rest.strip_suffix(b" HTTP/1.1"))
            && Self::holds_named(&mut self.state(), target)
        {
            return true;
        }
        let merge_request =
            format!("/api/v4/projects/{}/merge_requests/{IID}", urlencoding::encode(PROJECT));
        let Some(target) =
            line.strip_prefix(b"GET ").and_then(|rest| rest.strip_suffix(b" HTTP/1.1"))
        else {
            return false;
        };
        let Some(rest) = target.strip_prefix(merge_request.as_bytes()) else {
            return false;
        };
        let mut state = self.state();
        if state.stage == OpeningStage::Unarmed {
            return false;
        }
        if rest.is_empty() && state.stage == OpeningStage::Armed {
            state.stage = OpeningStage::Held;
            return true;
        }
        state.has_discussions |= rest.starts_with(b"/discussions");
        state.has_pipelines |= rest.starts_with(b"/pipelines");
        self.changed.notify_all();
        false
    }

    /// Bounded, so an app that stopped asking for one of the halves, or a test that never lets
    /// go, fails its test (the held load times out) instead of leaving the relay's thread waiting.
    fn release(&self) {
        let state = self.state();
        let _bounded = self
            .changed
            .wait_timeout_while(state, LIMIT, |state| {
                state.is_holding
                    || (state.stage == OpeningStage::Held
                        && !(state.has_discussions && state.has_pipelines))
            })
            .unwrap_or_else(PoisonError::into_inner);
    }
}

/// The opening's merge request read waits until both loads asked for their other half, whichever
/// load sent it; without the hold its answer comes back at once, before the other load may join it.
#[test]
fn the_opening_read_waits_for_both_loads() {
    let opening = Arc::new(OpeningReads::default());
    let host = MockHost::relayed(|_: &str| ResponseTemplate::new(200), opening.clone());
    opening.arm();
    let runtime = tokio::runtime::Runtime::new().expect("a runtime");
    let client = cv_testkit::http_client();
    let merge_request = format!(
        "{}/api/v4/projects/{}/merge_requests/{IID}",
        host.uri(),
        urlencoding::encode(PROJECT)
    );
    let get = |url: String| {
        let request = client.get(url);
        runtime.spawn(async move { request.send().await })
    };
    let read = get(merge_request.clone());
    cv_testkit::poll_until("the read reaching the relay", || {
        opening.state().stage == OpeningStage::Held
    });
    let answered = |task: tokio::task::JoinHandle<reqwest::Result<reqwest::Response>>| {
        runtime.block_on(task).expect("the request ran").expect("an answer")
    };
    answered(get(format!("{merge_request}/discussions?per_page=100")));
    assert!(!read.is_finished(), "held until the pipelines are asked for too");
    answered(get(format!("{merge_request}/pipelines?per_page=50")));
    assert_eq!(answered(read).status(), 200);
}

/// A scripted GitLab REST API v4: 30 merge requests, one with a running pipeline (5 stages, 40 jobs)
/// on its head commit and `older_pipelines` finished ones of earlier commits. GraphQL answers the
/// list's line counts (`diffStatsSummary`), its rows' checks (`headPipeline`) and the pipelines'
/// names (`mergeRequestEventType`) only, anything else 404.
struct MockGitLab {
    recorder: Arc<Recorder>,
    base_url: String,
    clone_url: String,
    base: String,
    head: String,
    older_pipelines: u64,
    listing_delay: Arc<Mutex<Duration>>,
    quota_left: Arc<Mutex<Option<u64>>>,
}

/// GitLab's quota of `QUOTA` requests reported on `answer` with `left` of them left, resetting in
/// an hour of real time (`RateLimit-*`, epoch seconds (documented)).
fn with_quota(answer: ResponseTemplate, left: u64) -> ResponseTemplate {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let reset = now.map_or(0, |now| now.as_secs()) + 3_600;
    answer
        .insert_header("RateLimit-Limit", QUOTA.to_string().as_str())
        .insert_header("RateLimit-Remaining", left.to_string().as_str())
        .insert_header("RateLimit-Reset", reset.to_string().as_str())
}

/// The quota the mock reports when asked to ([`Fixture::report_quota`]).
const QUOTA: u64 = 2_000;

impl Respond for MockGitLab {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let path = request.url.path().to_owned();
        let asks_statuses = String::from_utf8_lossy(&request.body).contains("headPipeline");
        let suffix = if asks_statuses { " statuses" } else { "" };
        self.recorder
            .record(format!("{} {}{suffix}", request.method, template(&path)), path.clone());
        let project = format!("/api/v4/projects/{}", urlencoding::encode(PROJECT));
        let merge_request = format!("{project}/merge_requests/{IID}");
        let pipeline = |id: u64| format!("/api/v4/projects/{PROJECT_ID}/pipelines/{id}");
        let older = || OLDER_PIPELINE_ID..OLDER_PIPELINE_ID + self.older_pipelines;
        let body = match path.as_str() {
            "/api/v4/user" => user(1, "ada"),
            "/api/graphql"
                if String::from_utf8_lossy(&request.body).contains("diffStatsSummary") =>
            {
                diff_stats_summaries(request)
            }
            "/api/graphql" if asks_statuses => row_statuses(request),
            "/api/graphql"
                if String::from_utf8_lossy(&request.body).contains("mergeRequestEventType") =>
            {
                pipeline_names()
            }
            // The fixture's group, and those of connections added to it.
            p if p.starts_with("/api/v4/groups/") && p.ends_with("/merge_requests") => {
                let rows =
                    Value::Array((1..=30).rev().map(|iid| self.merge_request(iid)).collect());
                let delay = *self.listing_delay.lock().unwrap_or_else(PoisonError::into_inner);
                let answer = ResponseTemplate::new(200).set_body_json(rows).set_delay(delay);
                let left = *self.quota_left.lock().unwrap_or_else(PoisonError::into_inner);
                return match left {
                    Some(left) => with_quota(answer, left),
                    None => answer,
                };
            }
            // The user's own lists: Ada created none of the merge requests and reviews none.
            "/api/v4/merge_requests" => json!([]),
            p if p == project => json!({
                "id": PROJECT_ID, "name": "app", "path_with_namespace": PROJECT, "web_url": format!("{}/{PROJECT}", self.base_url),
                "default_branch": "main", "http_url_to_repo": self.clone_url,
            }),
            // The project's own list: what the repository page and the Favorites card ask.
            p if p == format!("{project}/merge_requests") => {
                Value::Array((1..=30).rev().map(|iid| self.merge_request(iid)).collect())
            }
            p if p == merge_request => self.merge_request(IID),
            p if p == format!("{merge_request}/reviewers") => json!([]),
            p if p == format!("{merge_request}/approvals") => json!({ "approved_by": [] }),
            p if p == format!("{merge_request}/discussions") => self.discussions(),
            p if p == format!("{merge_request}/pipelines") => Value::Array(
                std::iter::once(self.pipeline()).chain(older().rev().map(older_pipeline)).collect(),
            ),
            p if p.ends_with("/statuses") => json!([]),
            p if p == format!("{}/jobs", pipeline(PIPELINE_ID)) => jobs(),
            p if older().any(|id| p == format!("{}/jobs", pipeline(id))) => older_jobs(),
            p if p.ends_with("/bridges") => json!([]),
            p if p.starts_with(&format!("/api/v4/projects/{PROJECT_ID}/jobs/"))
                && p.ends_with("/trace") =>
            {
                return ResponseTemplate::new(200).set_body_string(
                    "Running with gitlab-runner\n$ cargo test\ntest result: ok\n".repeat(200),
                );
            }
            _ => {
                return ResponseTemplate::new(404)
                    .set_body_json(json!({ "message": "404 Not Found" }));
            }
        };
        ResponseTemplate::new(200).set_body_json(body)
    }
}

impl MockGitLab {
    fn merge_request(&self, iid: u64) -> Value {
        let title = if iid == IID { "Budget scenario".to_owned() } else { format!("Change {iid}") };
        json!({
            "id": 1000 + iid, "iid": iid, "project_id": PROJECT_ID, "title": title, "description": "Measures requests.",
            "state": "opened", "author": user(2, "grace"), "source_branch": format!("feature-{iid}"), "target_branch": "main",
            "created_at": format!("2026-10-{:02}T10:00:00Z", 1 + iid % 28), "updated_at": "2026-10-17T10:00:00Z",
            "web_url": format!("{}/{PROJECT}/-/merge_requests/{iid}", self.base_url),
            "references": { "full": format!("{PROJECT}!{iid}") }, "labels": [], "reviewers": [], "sha": self.head,
            "diff_refs": { "base_sha": self.base, "start_sha": self.base, "head_sha": self.head },
            "detailed_merge_status": "mergeable", "head_pipeline": self.pipeline(),
        })
    }

    fn pipeline(&self) -> Value {
        json!({
            "id": PIPELINE_ID, "project_id": PROJECT_ID, "sha": self.head, "ref": "refs/merge-requests/7/head",
            "status": "running", "source": "merge_request_event", "created_at": "2026-10-18T09:00:00Z",
            "updated_at": "2026-10-18T09:05:00Z", "started_at": "2026-10-18T09:00:10Z",
            "web_url": format!("{}/{PROJECT}/-/pipelines/{PIPELINE_ID}", self.base_url),
        })
    }

    fn discussions(&self) -> Value {
        let threads: Vec<Value> = (0..THREADS)
            .map(|index| {
                let position = (index % 2 == 0).then(|| {
                    json!({ "position_type": "text", "head_sha": self.head, "new_path": file_path(index), "old_path": file_path(index), "new_line": 5 })
                });
                json!({ "id": format!("d{index}"), "notes": [{
                    "id": index + 1, "body": format!("Comment {index}"), "author": user(3, "linus"),
                    "created_at": "2026-10-17T12:00:00Z", "system": false, "resolvable": true, "resolved": false, "position": position,
                }]})
            })
            .collect();
        Value::Array(threads)
    }
}

/// A finished pipeline of an earlier commit.
fn older_pipeline(id: u64) -> Value {
    json!({
        "id": id, "project_id": PROJECT_ID, "sha": format!("{id:040x}"), "ref": "refs/merge-requests/7/head",
        "status": "success", "source": "merge_request_event", "created_at": "2026-10-17T09:00:00Z",
        "updated_at": "2026-10-17T09:05:00Z", "started_at": "2026-10-17T09:00:10Z", "finished_at": "2026-10-17T09:05:00Z",
        "web_url": format!("https://gitlab.example/{PROJECT}/-/pipelines/{id}"),
    })
}

/// The jobs of an older pipeline: one stage, all passed.
fn older_jobs() -> Value {
    let jobs: Vec<Value> = (1..=3)
        .map(|job| {
            json!({
                "id": 4000 + job, "name": format!("old-check-{job}"), "stage": "check", "status": "success", "allow_failure": false,
                "started_at": "2026-10-17T09:00:20Z", "finished_at": "2026-10-17T09:04:00Z",
            })
        })
        .collect();
    Value::Array(jobs)
}

fn jobs() -> Value {
    let stages = ["build", "lint", "test", "package", "deploy"];
    let mut jobs = Vec::new();
    for (stage_index, stage) in stages.iter().enumerate() {
        for job in 1..=8 {
            let status = match stage_index {
                2 if job == 1 => "running",
                0..=2 => "success",
                _ => "created",
            };
            jobs.push(json!({
                "id": 5000 + stage_index * 10 + job, "name": format!("{stage}-{}-{job}", stage_index + 1), "stage": stage,
                "status": status, "allow_failure": false, "started_at": "2026-10-18T09:00:20Z",
            }));
        }
    }
    Value::Array(jobs)
}

fn file_path(index: usize) -> String {
    format!("src/m{:02}/f{index:04}.rs", index / 30)
}

/// A bare repository with `main` (base) and `refs/merge-requests/7/head` changing `file_count` files.
fn build_repository(git_dir: &Path, file_count: usize) -> (PathBuf, String, String) {
    git_in(None, &["init", "--bare", "--quiet", &git_dir.display().to_string()]);
    let mut stream = Vec::new();
    let mut commit = |reference: &str,
                      mark: u32,
                      parent: Option<u32>,
                      contents: &dyn Fn(usize) -> String| {
        write!(
            stream,
            "commit {reference}\nmark :{mark}\ncommitter Test <test@example.com> {} +0000\ndata 6\nchange\n",
            1_700_000_000 + mark
        ).unwrap();
        if let Some(parent) = parent {
            writeln!(stream, "from :{parent}").unwrap();
        }
        for index in 0..file_count {
            let content = contents(index);
            write!(
                stream,
                "M 100644 inline {}\ndata {}\n{content}\n",
                file_path(index),
                content.len()
            )
            .unwrap();
        }
    };
    commit("refs/heads/main", 1, None, &|index| body(index, false));
    commit(&format!("refs/merge-requests/{IID}/head"), 2, Some(1), &|index| body(index, true));
    fast_import(git_dir, &stream);
    cv_testkit::serve_partial_clones(git_dir);
    let base = git_in(Some(git_dir), &["rev-parse", "refs/heads/main"]);
    let head = git_in(Some(git_dir), &["rev-parse", &format!("refs/merge-requests/{IID}/head")]);
    (git_dir.to_path_buf(), base, head)
}

fn body(index: usize, is_head: bool) -> String {
    let mut lines: Vec<String> =
        (0..40).map(|line| format!("pub fn item_{index}_{line}() -> u32 {{ {line} }}")).collect();
    if is_head {
        lines[4] = format!("pub fn item_{index}_4() -> u32 {{ 400 }} // changed");
        lines[20] = format!("pub fn item_{index}_20() -> u32 {{ 2000 }} // changed");
        lines.push(format!("pub fn added_{index}() -> u32 {{ 1 }}"));
    }
    lines.join("\n")
}
