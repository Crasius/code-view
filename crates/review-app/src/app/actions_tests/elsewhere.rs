//! A write that lands while the app shows a page of no pull request: the app records it in the
//! frame it lands (`writes::land` before every page), so the lists show it before any list page
//! is drawn again.

use std::sync::Arc;

use egui_kittest::Harness;
use review_core::PullRequestState;

use super::super::walkthrough::{app_with, has, wait_until, wait_until_unsettled};
use super::{ActionRunner, CONNECTION, LaggingHost, Refresh, key, scripted_services};
use cv_runtime::route::Route;
use cv_services::writes::Effect;
use cv_testkit::provider::Scripted;
use cv_testkit::{ScratchDir, samples};

#[test]
fn a_write_that_lands_on_another_page_is_recorded_in_its_frame() {
    let dir = ScratchDir::new("writes-elsewhere");
    // The connection stored on the scratch folder's paths, as the lagging host answers it.
    drop(scripted_services(&dir, egui::Context::default()));
    let builder = Harness::builder().with_size([1440.0, 900.0]);
    let mut harness = app_with(builder, dir.app_paths(), |_, _| Arc::new(Scripted(LaggingHost)));
    harness.state().services.identities.learned(CONNECTION, samples::author());
    wait_until(&mut harness, "the listed row", |harness| has(harness, "Speed up login"));
    harness.state_mut().navigator.go(Route::Settings);
    harness.run_steps(5);
    assert!(!has(&harness, "Speed up login"), "no list on screen");

    let before = harness.state().services.writes.last();
    let mut actions = ActionRunner::default();
    let merge = (&key(), Effect::State(PullRequestState::Merged));
    let ticket = actions.run(
        &harness.state().services,
        "Pull request merged.",
        Refresh::PullRequest,
        merge,
        async { Ok(()) },
    );
    assert!(ticket.is_some(), "the merge starts");
    wait_until_unsettled(&mut harness, "the merge to be recorded", |harness| {
        harness.state().services.writes.last() != before
    });
    let row = harness.state().services.lists.row(&key()).expect("the listed row");
    assert_eq!(row.state, PullRequestState::Merged, "the lists show the merge");
    assert!(actions.is_busy(), "nobody polled the runner: the app recorded the write");
}
