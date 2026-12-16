//! The label filter, offline: a scripted platform lists three pull requests of one repository with
//! their labels. A row's label chip filters the list by it; a second label narrows further, as
//! every label must match; the header's bar drops one label or all of them, and the filter holds on
//! the overview too. On a pull request's page a label of its Labels card opens the repository's
//! list filtered by that label.

use std::sync::Arc;

use async_trait::async_trait;
use egui_kittest::Harness;
use review_core::listing::ListAsk;
use review_core::{Connection, Label, ProviderKind, PullRequestDetail, PullRequestSummary, Result};
use review_store::AppPaths;

use super::ReviewApp;
use super::walkthrough::{app_with, press, saved_paths, saved_settings, shows, wait_until};
use cv_runtime::route::{PullRequestKey, Route};
use cv_testkit::provider::{Script, Scripted};
use cv_testkit::{ScratchDir, samples};

const CONNECTION_ID: &str = "acme";
const REPOSITORY: &str = "acme/widgets";
/// The rows' accessible names: number and title.
const STARTUP: &str = "1 Faster startup";
const DOCS: &str = "2 Docs for widgets";
const CRASH: &str = "3 Fix a crash";

#[test]
fn label_chips_filter_every_list_and_combine() {
    let scratch = ScratchDir::new("label-filter");
    let paths = saved_paths(&scratch, &[connection()]);
    let mut harness = open(&paths);
    harness.state_mut().navigator.go(repository_route());
    wait_until(&mut harness, "every row", all_shown);

    // A row's chip filters by its label; the bar's x drops it again.
    press(&mut harness, "Filter by label docs");
    wait_until(&mut harness, "only the docs row", |harness| {
        shows(harness, DOCS) && !shows(harness, STARTUP) && !shows(harness, CRASH)
    });
    assert!(shows(&harness, "Remove label filter docs"), "the bar names the label");
    press(&mut harness, "Remove label filter docs");
    wait_until(&mut harness, "every row again", all_shown);

    // A second label narrows further: a row must carry both.
    press(&mut harness, "Filter by label ui");
    wait_until(&mut harness, "only the ui row", |harness| !shows(harness, CRASH));
    press(&mut harness, "Filter by label bug");
    wait_until(&mut harness, "both labels in the bar", |harness| {
        shows(harness, "Remove label filter bug") && shows(harness, "Remove label filter ui")
    });
    assert!(shows(&harness, STARTUP) && !shows(&harness, CRASH), "bug alone is not enough");
    let saved: Vec<String> =
        saved_settings(&harness).list_filters.labels.into_iter().map(|label| label.name).collect();
    assert_eq!(saved, ["ui", "bug"]);

    // The overview holds the same filter.
    harness.state_mut().navigator.go(Route::MyPullRequests);
    wait_until(&mut harness, "the overview, filtered", |harness| {
        shows(harness, STARTUP) && shows(harness, "Remove label filter ui")
    });
    assert!(!shows(&harness, DOCS) && !shows(&harness, CRASH));
    press(&mut harness, "Clear label filter");
    wait_until(&mut harness, "every row on the overview", all_shown);
    assert_eq!(saved_settings(&harness).list_filters.labels, Vec::<Label>::new());

    // A label on a pull request's page lists the repository's pull requests with it.
    harness.state_mut().navigator.go(Route::PullRequest(PullRequestKey {
        connection_id: CONNECTION_ID.to_owned(),
        repository_key: REPOSITORY.to_owned(),
        number: 3,
    }));
    wait_until(&mut harness, "the Labels card", |harness| {
        shows(harness, "Pull requests with label bug")
    });
    press(&mut harness, "Pull requests with label bug");
    wait_until(&mut harness, "the repository's bug rows", |harness| {
        harness.state().route == repository_route()
            && shows(harness, STARTUP)
            && shows(harness, CRASH)
            && !shows(harness, DOCS)
    });
    assert!(shows(&harness, "Remove label filter bug"));
}

fn all_shown(harness: &Harness<'_, ReviewApp>) -> bool {
    shows(harness, STARTUP) && shows(harness, DOCS) && shows(harness, CRASH)
}

fn repository_route() -> Route {
    Route::RepositoryPullRequests {
        connection_id: CONNECTION_ID.to_owned(),
        repository_key: REPOSITORY.to_owned(),
    }
}

/// The app on `paths` with the scripted platform.
fn open(paths: &AppPaths) -> Harness<'static, ReviewApp> {
    let builder = Harness::builder().with_size([1440.0, 900.0]).with_step_dt(0.25);
    app_with(builder, paths.clone(), |_, _| Arc::new(Scripted(LabelScript)))
}

/// Named after its organization, so the overview lists it without a token.
fn connection() -> Connection {
    Connection {
        organizations: vec!["acme".to_owned()],
        ..samples::connection(
            CONNECTION_ID,
            ProviderKind::GitHub,
            ProviderKind::GitHub.default_base_url().expect("a cloud platform"),
        )
    }
}

fn label(name: &str) -> Label {
    Label { name: name.to_owned(), color: None, description: None }
}

fn row(number: u64) -> PullRequestSummary {
    let (title, labels) = match number {
        1 => ("Faster startup", vec![label("ui"), label("bug")]),
        2 => ("Docs for widgets", vec![label("docs")]),
        _ => ("Fix a crash", vec![label("bug")]),
    };
    PullRequestSummary { title: title.to_owned(), labels, ..samples::summary(REPOSITORY, number) }
}

/// Lists the three pull requests for every list, and each one's page.
struct LabelScript;

#[async_trait]
impl Script for LabelScript {
    async fn rows(&self, _ask: &ListAsk) -> Result<Vec<PullRequestSummary>> {
        Ok((1..=3).map(row).collect())
    }

    async fn pull_request(&self, _repo: &str, number: u64) -> Result<PullRequestDetail> {
        Ok(PullRequestDetail { summary: row(number), ..samples::detail(REPOSITORY, number) })
    }
}
