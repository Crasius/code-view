//! Scripted list hosts for the walkthroughs of the pull request lists: a GitHub and a GitLab host
//! on loopback that serve a generated account (owners × repositories × pull requests) and follow
//! a script a test sets: failures by path and count, each host's limit answers, delays, holds,
//! rows that change between reads, an `ETag` per page with 304. Every request lands in an
//! ordered log with phase marks.
//!
//! - [`script`]: the world, the rules and the mutations, the same for both hosts.
//! - [`log`]: the request log ("which requests, in which order, in which phase").
//! - [`github`], [`gitlab`]: one host each; each file ends with its extension section, the table
//!   of routes a later lane extends, so a host's lane touches its own file only.
//!
//! The self-tests of every feature are in `super::hosts_check`.

pub(crate) mod azure;
mod github;
mod gitlab;
mod log;
mod script;

use egui_kittest::Harness;
use review_core::Connection;

use super::super::ReviewApp;
use super::super::walkthrough::{app_with, saved_paths};
use cv_testkit::ScratchDir;

pub(crate) use azure::AzureListHost;
pub(crate) use github::GitHubListHost;
pub(crate) use gitlab::GitLabListHost;
pub(crate) use log::START;
pub(crate) use script::{LimitAnswer, World};

/// The simulated seconds a frame of [`harness`] moves egui's clock on by.
const STEP_SECONDS: f32 = 0.25;

/// The whole app on the real providers with `connections` saved, in a 1440 × 900 window, each
/// frame [`STEP_SECONDS`] on.
fn harness(scratch: &ScratchDir, connections: &[Connection]) -> Harness<'static, ReviewApp> {
    let builder = Harness::builder().with_size([1440.0, 900.0]).with_step_dt(STEP_SECONDS);
    app_with(builder, saved_paths(scratch, connections), cv_providers::create_provider)
}
