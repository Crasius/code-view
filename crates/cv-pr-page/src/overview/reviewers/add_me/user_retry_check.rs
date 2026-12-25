//! A read of the signed-in user that failed without a denial (a 503: a host out of reach) is read
//! again from a pull request page once its wait passed ([`self_review::READ_AGAIN_AFTER`]): the
//! header's vote and the Reviewers card's "Add me as reviewer" each ask in every frame of a
//! connection with a token, not only while nothing is known (review of prl-units-tidy-fix4: no
//! test held either ask). Each test keeps the other asker out: the Pipelines tab has no Reviewers
//! card, and the card's offer runs on its own, without a frame of the page.
//!
//! Offline: a scripted provider; the services run on a manual clock, which only the test moves.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use review_core::{PullRequestDetail, Result, UserIdentity, WallTime};
use review_store::PullRequestTab as Tab;

use super::offer;
use crate::page_harness::PageApp;
use cv_runtime::route::PullRequestKey;
use cv_services::self_review::{Me, READ_AGAIN_AFTER};
use cv_testkit::clock::ManualClock;
use cv_testkit::provider::{Script, Scripted};
use cv_testkit::samples;

const REPOSITORY: &str = "acme/widgets";
const NUMBER: u64 = 12;
const FRAME: f32 = 0.1;

/// The platform: its first read of the user answers 503, every later one the user.
#[derive(Clone, Default)]
struct Platform {
    reads: Arc<AtomicUsize>,
}

impl Platform {
    fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }
}

/// The signed-in user: a reviewer to be, not the sample's author.
fn bob() -> UserIdentity {
    UserIdentity {
        id: "7".to_owned(),
        display_name: "Bob Barker".to_owned(),
        login: Some("bob".to_owned()),
        avatar_url: None,
    }
}

#[async_trait]
impl Script for Platform {
    async fn current_user(&self) -> Result<UserIdentity> {
        let reads = self.reads.fetch_add(1, Ordering::SeqCst);
        cv_testkit::signal::notify();
        if reads == 0 {
            return Err(review_core::ProviderError::Status {
                status: 503,
                path: "/user".to_owned(),
                body: String::new(),
            });
        }
        Ok(bob())
    }

    async fn pull_request(&self, repo: &str, number: u64) -> Result<PullRequestDetail> {
        Ok(samples::detail(repo, number))
    }
}

/// The pull request page on a connection with a token, opened on `tab`, its services on a manual
/// clock; framed until the first read of the user failed.
fn start(id: &str, tab: Tab) -> (PageApp, Platform, ManualClock) {
    let platform = Platform::default();
    let clock = ManualClock::new(WallTime::from_unix_millis(1_700_000_000_000));
    let key = PullRequestKey {
        connection_id: id.to_owned(),
        repository_key: REPOSITORY.to_owned(),
        number: NUMBER,
    };
    let (scripted, services_clock) = (platform.clone(), clock.clone());
    let mut kit = PageApp::start(
        key,
        FRAME,
        Some("ghp_walkthrough"),
        move |services| services.set_clock(Arc::new(services_clock)),
        move |_, _| Arc::new(Scripted(scripted.clone())),
    );
    kit.page_mut().show_tab(tab);
    cv_testkit::poll_until("the first read of the user failed", || {
        let is_failed = platform.reads() == 1
            && matches!(kit.scene().services.identities.state(id), Some(Me::Failed));
        if !is_failed {
            kit.frame();
        }
        is_failed
    });
    (kit, platform, clock)
}

/// The header's vote asks in every frame: on the Pipelines tab, without the Reviewers card, the
/// failed read is read again in the first frame after the wait, and not before.
#[test]
fn the_header_reads_a_failed_user_again_after_the_wait() {
    let id = "user-retry-header";
    let (mut kit, platform, clock) = start(id, Tab::Pipelines);
    for _ in 0..3 {
        kit.frame();
    }
    assert_eq!(platform.reads(), 1, "not read again before the wait");
    clock.advance(READ_AGAIN_AFTER);
    kit.frame();
    assert_eq!(platform.reads(), 2, "the header's frame read it again after the wait");
    assert_eq!(kit.scene().services.identities.known(id), Some(bob()), "and the user is known");
}

/// The Reviewers card's offer asks in every call: run on its own after the wait, it reads the
/// failed user again.
#[test]
fn the_reviewers_card_reads_a_failed_user_again_after_the_wait() {
    let id = "user-retry-card";
    let (mut kit, platform, clock) = start(id, Tab::Overview);
    clock.advance(READ_AGAIN_AFTER);
    let scene = kit.scene_mut();
    let session = scene.page.session.as_ref().expect("the pull request opened");
    let detail = session.detail.ready().expect("the pull request answered");
    let own = egui::Context::default();
    own.run_ui(egui::RawInput::default(), |ui| {
        drop(offer(ui, session, detail, &mut scene.services, &scene.page.actions));
    })
    .drop_without_applying_deltas();
    let services = &kit.scene().services;
    cv_testkit::poll_until("the read the offer started", || services.background.running() == 0);
    assert_eq!(platform.reads(), 2, "the offer read it again after the wait");
    assert_eq!(services.identities.known(id), Some(bob()), "and the user is known");
}
