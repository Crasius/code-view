//! The overview kept while a pull request shows: a write and the list answer it brings land while
//! the overview is hidden, and the app catches the overview up every frame before the title bar
//! (`App::catch_up_lists`). The title bar's search lists the host's new rows in the frame after
//! the answer landed (it reads the lists' rows), the hidden overview's cards hold them, and back on
//! the overview the host's change is marked, the own write is not.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use egui::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use review_core::listing::ListAsk;
use review_core::{PullRequestDetail, PullRequestSummary, Result};

use super::super::ReviewApp;
use super::super::walkthrough::{app_with, has, wait_until};
use super::{CONNECTION, REPOSITORY, key, scripted_services, summary};
use cv_runtime::intents::open_search;
use cv_runtime::route::Route;
use cv_services::writes::{self, Effect};
use cv_testkit::provider::{Script, Scripted};
use cv_testkit::{ScratchDir, poll_until, samples};

/// The second row's number, and its title before and after the host changed it.
const SECOND: u64 = 8;
const TITLE: &str = "Cache tokens";
const CHANGED_TITLE: &str = "Cache tokens per host";

/// Lists pull request 7 and [`SECOND`]; once `is_changed`, the second one renamed and pushed.
#[derive(Clone, Default)]
struct ChangingHost {
    is_changed: Arc<AtomicBool>,
}

#[async_trait]
impl Script for ChangingHost {
    async fn rows(&self, _ask: &ListAsk) -> Result<Vec<PullRequestSummary>> {
        let second =
            PullRequestSummary { title: TITLE.into(), ..samples::summary(REPOSITORY, SECOND) };
        let second = if self.is_changed.load(Ordering::SeqCst) {
            PullRequestSummary {
                title: CHANGED_TITLE.into(),
                head_sha: Some("pushed".into()),
                ..second
            }
        } else {
            second
        };
        Ok(vec![summary(), second])
    }

    async fn pull_request(&self, _repo: &str, _number: u64) -> Result<PullRequestDetail> {
        Ok(PullRequestDetail { summary: summary(), ..samples::detail(REPOSITORY, super::NUMBER) })
    }
}

/// A result row of the title bar's search whose name holds `title`.
fn has_search_row(harness: &Harness<'_, ReviewApp>, title: &str) -> bool {
    harness
        .query_all_by_role(Role::Button)
        .any(|node| node.accesskit_node().label().is_some_and(|label| label.contains(title)))
}

/// Regression (review of prl-switch-fix): the hidden overview's catch-up was wired in the app
/// without a test through it, and ran after the title bar, so an open search listed the old rows
/// for a frame.
#[test]
fn a_hidden_overview_catches_up_before_the_title_bar() {
    let dir = ScratchDir::new("writes-kept-overview");
    // The connection stored on the scratch folder's paths.
    drop(scripted_services(&dir, egui::Context::default()));
    let host = ChangingHost::default();
    let answering = host.clone();
    let builder = Harness::builder().with_size([1440.0, 900.0]);
    let mut harness =
        app_with(builder, dir.app_paths(), move |_, _| Arc::new(Scripted(answering.clone())));
    harness.state().services.identities.learned(CONNECTION, samples::author());
    wait_until(&mut harness, "the listed rows", |harness| {
        has(harness, "Speed up login") && has(harness, TITLE)
    });
    harness.state_mut().navigator.go(Route::PullRequest(key()));
    wait_until(&mut harness, "the pull request", |harness| {
        harness.state().route == Route::PullRequest(key())
    });
    open_search(&harness.ctx);
    harness.run_steps(3);
    assert!(has_search_row(&harness, TITLE), "the search lists the loaded rows");

    // The user's write brings the overview's warm load; the host renamed the other row meanwhile.
    host.is_changed.store(true, Ordering::SeqCst);
    assert!(writes::record(&mut harness.state_mut().services, &key(), Effect::Draft(true), None));
    poll_until("the host's answer in the lists", || {
        harness.step();
        !harness.state().services.lists.search(CHANGED_TITLE, 1).is_empty()
    });
    harness.step();
    assert!(has_search_row(&harness, CHANGED_TITLE), "the search lists the answer's rows at once");
    let rows = harness.state().my_pull_requests.rows_for_test();
    let found = rows.iter().filter(|row| row.title == CHANGED_TITLE).count();
    assert_eq!(found, 1, "the hidden overview holds the answer's rows");

    harness.key_press(egui::Key::Escape);
    harness.state_mut().navigator.go(Route::MyPullRequests);
    wait_until(&mut harness, "the overview", |harness| {
        harness.state().route == Route::MyPullRequests
    });
    let overview = &harness.state().my_pull_requests;
    assert!(overview.is_changed_for_test(CONNECTION, REPOSITORY, SECOND), "the host's change");
    assert!(!overview.is_changed_for_test(CONNECTION, REPOSITORY, super::NUMBER), "the own write");
}
