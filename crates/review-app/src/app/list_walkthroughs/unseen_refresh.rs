//! Lists refresh unseen (plan D8, D10, D15, D22, D26) in the whole app on the scripted hosts: what
//! the owner did not look at is current when they look, and an idle window stays inside our
//! request ceiling. Each test asserts what the screen says (the page slot, rows, the chip) and the
//! host's ordered request log per phase. Time moves on the harness's clock (`FrameClock`) frame by
//! frame with every frame's loads landed (`walkthrough::frame_and_land`), so a time is measured
//! from the frame that sent the request in question; the request gate's pauses run on real time,
//! so a limit test waits for the gate's signal, bounded, never for a sleep.
//!
//! - [`visible`]: a visible, unfocused window refreshes at its interval; the overview kept behind a
//!   pull request page loads at its interval, and Back shows its rows and asks nothing; one held
//!   connection leaves the other refreshing.
//! - [`hidden`]: a minimized window loads slowly and, back, loads only the older list; a list our
//!   quota guard holds says "slowed" and loads once shown, without a click.
//! - [`clock`]: a wall clock that jumps ahead loads what is due, staggered.
//! - [`limits`]: a host's limit answer says "Waiting for {host}" and the list recovers at the
//!   host's time, for GitLab's `Retry-After` and GitHub's GraphQL `RATE_LIMITED` body.
//! - [`idle_hour`]: an idle hour with 80 starred repositories under 10 owners stays at or under
//!   1,000 list requests (ours).
//!
//! The host counts on the old fixture are `request_budget`'s (the minimized window's slow load and
//! its catch-up, the slowed list and its click, a start in the background).

mod clock;
mod hidden;
mod idle_hour;
mod limits;
mod visible;

use std::collections::BTreeMap;
use std::time::Instant;

use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use review_core::Connection;
use review_store::AppSettings;

use super::super::walkthrough::{frame_and_land, saved_paths};
use super::super::{ReviewApp, startup};
use super::frames::time;
use super::hosts::{GitLabListHost, World};
use cv_testkit::ScratchDir;

/// Every list request of the GitLab host: the group, project and own listings
/// (`/merge_requests`), not a merge request's detail.
const GITLAB_LISTINGS: &str = "/api/v4/*merge_requests";
/// A starred project's listing.
const PROJECT_LISTING: &str = "/api/v4/projects/*/merge_requests";

/// The units of a GitLab connection with `groups` groups and `stars` starred projects: "All" names
/// each group's unit and the two own units inside the groups (`mine:groups:created`,
/// `mine:groups:review`), and each star a project unit; each is one listing a load.
fn gitlab_units(groups: usize, stars: usize) -> usize {
    2 + groups + stars
}

/// The overview's label of row `number` of `repository`, as the world titles it.
fn label(world: &World, repository: &str, number: u64) -> String {
    let row = world
        .rows
        .iter()
        .find(|row| row.summary.repository_key == repository && row.summary.number == number);
    let row = row.expect("a row of the world");
    format!("{} {}", row.summary.number, row.summary.title)
}

/// How often each unit of the GitLab host was listed in `phase`, by its path and scope.
fn listings(host: &GitLabListHost, phase: &str) -> BTreeMap<String, usize> {
    let mut listed = BTreeMap::new();
    for entry in host.script().log().in_phase(phase) {
        if !entry.is(GITLAB_LISTINGS) {
            continue;
        }
        let scope = entry.query.split('&').find(|part| part.starts_with("scope=")).unwrap_or("");
        *listed.entry(format!("{} {scope}", entry.path)).or_insert(0) += 1;
    }
    listed
}

/// Whether each of `units` units was listed exactly once.
fn each_once(listed: &BTreeMap<String, usize>, units: usize) -> bool {
    listed.len() == units && listed.values().all(|count| *count == 1)
}

/// The page slot's text ("Pull requests: Checked just now"), empty when none shows.
fn slot(harness: &Harness<'_, ReviewApp>) -> String {
    let node = harness.query_all_by_label_contains("Pull requests: ").next();
    let node = node.map(|node| node.accesskit_node());
    node.and_then(|node| node.label().or_else(|| node.value())).unwrap_or_default()
}

/// The lists' journal in memory, one line each, for a failing assertion's message.
fn journal(harness: &Harness<'_, ReviewApp>) -> String {
    let lines: Vec<&str> = harness.state().services.lists.journal().collect();
    lines.join("\n")
}

/// Each request of a host's log dated at the frame that sent it (egui's time): a load a frame
/// starts reaches the host before the frame's loads landed ([`Dates::frame`]).
struct Dates(Vec<f64>);

impl Dates {
    /// The `requests` the log holds so far, dated now.
    fn new(harness: &Harness<'_, ReviewApp>, requests: usize) -> Self {
        Self(vec![time(harness); requests])
    }

    /// One frame ([`frame_and_land`]); the requests the log holds beyond the dated ones are the
    /// frame's.
    fn frame(&mut self, harness: &mut Harness<'_, ReviewApp>, requests: impl Fn() -> usize) {
        frame_and_land(harness);
        let now = time(harness);
        let count = requests().max(self.0.len());
        self.0.resize(count, now);
    }

    /// [`Self::frame`] until `is_done` holds; the time of the frame it held at.
    fn frames_until(
        &mut self,
        harness: &mut Harness<'_, ReviewApp>,
        requests: impl Fn() -> usize,
        what: &str,
        is_done: impl Fn(&Harness<'_, ReviewApp>) -> bool,
    ) -> f64 {
        let _step = cv_testkit::step(format!("framing until {what}"));
        let started = Instant::now();
        while !is_done(harness) {
            assert!(started.elapsed() < cv_testkit::WAIT_LIMIT, "timed out waiting for {what}");
            self.frame(harness, &requests);
        }
        time(harness)
    }

    /// The time of request `seq`.
    fn at(&self, seq: usize) -> f64 {
        self.0[seq]
    }
}

/// The whole app with `connections` saved and `stars` (connection id, repository) starred, in a
/// window of `size` at `step` seconds a frame, after its first frames only
/// (`startup::first_frames`): `prepare` gets the app and egui's context before the app's first
/// frame of its own (a hold, a clock).
fn started(
    scratch: &ScratchDir,
    connections: &[Connection],
    stars: &[(&str, &str)],
    (size, step): ([f32; 2], f32),
    prepare: impl FnOnce(&mut ReviewApp, &egui::Context) + 'static,
) -> Harness<'static, ReviewApp> {
    let paths = saved_paths(scratch, connections);
    let mut settings = AppSettings::default();
    for (id, repository) in stars {
        settings.favorites.toggle(id, repository);
    }
    settings.save(&paths.settings_file()).expect("save the stars");
    let builder = Harness::builder().with_size(size).with_step_dt(step);
    startup::first_frames(builder, move |creation| {
        let mut app = ReviewApp::new(creation, paths, cv_providers::create_provider);
        prepare(&mut app, &creation.egui_ctx);
        app
    })
}
