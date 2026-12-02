//! A live update reaches the lists with the time its detail was asked for: a scripted host whose
//! detail answers ten seconds after it was asked, on a manual clock.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use cv_pr_session::session::PullRequestSession;
use cv_runtime::load::Load;
use cv_runtime::route::PullRequestKey;
use cv_services::Services;
use cv_testkit::clock::ManualClock;
use cv_testkit::provider::{Script, Scripted};
use cv_testkit::{ScratchDir, poll_until, samples};
use review_core::{
    Connection, Provider, ProviderKind, PullRequestDetail, PullRequestRevision, PullRequestState,
    PullRequestSummary, WallTime,
};

use super::hold::Reach;
use super::stage::{self, Staged};
use super::summary::ChangeSummary;
use super::{LiveUpdates, Pending};

const START: WallTime = WallTime::from_unix_millis(1_700_000_000_000);
const REPOSITORY: &str = "acme/app";
const NUMBER: u64 = 7;
/// How long the host takes to answer a detail, on the manual clock.
const ANSWER_TAKES: Duration = Duration::from_secs(10);

/// An Azure DevOps-shaped pull request: open, without an update time, so the later ask wins.
struct Host {
    clock: ManualClock,
}

#[async_trait]
impl Script for Host {
    async fn pull_request(
        &self,
        _repo: &str,
        _number: u64,
    ) -> review_core::Result<PullRequestDetail> {
        self.clock.advance(ANSWER_TAKES);
        let summary =
            PullRequestSummary { updated_at: None, ..samples::summary(REPOSITORY, NUMBER) };
        Ok(PullRequestDetail { summary, ..samples::detail(REPOSITORY, NUMBER) })
    }
}

fn key() -> PullRequestKey {
    PullRequestKey {
        connection_id: "ado".into(),
        repository_key: REPOSITORY.into(),
        number: NUMBER,
    }
}

/// Regression (prl-feeds re-check, entry 3): the stage's stamp is the fix of a held update that
/// overwrote a later listing; nothing tested it. The staged detail carries the time it was asked
/// for, before the host answered, and applying it later feeds the lists with that time: a read
/// asked between the two that saw the merge stays.
#[test]
fn a_held_update_reaches_the_lists_with_the_time_its_detail_was_asked() {
    let dir = ScratchDir::new("live-stage-stamp");
    let clock = ManualClock::new(START);
    let answering = clock.clone();
    let factory = move |_: Connection, _| -> Arc<dyn Provider> {
        Arc::new(Scripted(Host { clock: answering.clone() }))
    };
    let mut services = Services::new(egui::Context::default(), dir.app_paths(), factory);
    let connection = samples::connection("ado", ProviderKind::AzureDevOps, "http://127.0.0.1:9");
    services.connections.upsert(connection).expect("the connection is stored");
    services.set_clock(Arc::new(clock.clone()));
    let mut session = PullRequestSession::open(key(), &mut services).expect("it opens");
    poll_until("the detail", || {
        session.poll(&mut services);
        !session.detail.is_loading()
    });
    let detail = session.detail.ready().expect("the detail").clone();

    let asked = services.wall_now();
    let mut staging: Load<Staged> = Load::Idle;
    stage::start(&mut staging, &session, &services, PullRequestRevision::of(&detail, &[]));
    poll_until("the staged update", || {
        staging.poll();
        !staging.is_loading()
    });
    let Load::Ready(staged) = staging else { panic!("the update was staged") };
    assert_eq!(staged.asked, asked, "stamped before the host answered");
    assert!(services.wall_now() > asked, "the host took its time");

    let merged = PullRequestSummary { state: PullRequestState::Merged, ..detail.summary };
    services.lists.learn_detail(&key(), merged, asked.plus(Duration::from_secs(5)));
    clock.advance(Duration::from_secs(120));
    let pending =
        Pending { staged, summary: ChangeSummary::default(), reach: Reach::new(None, &[], &[]) };
    let mut live = LiveUpdates { pending: Some(pending), ..LiveUpdates::default() };
    assert!(live.apply(&mut session, &mut services).is_some(), "the update went on screen");
    let state = services.lists.row(&key()).map(|row| row.state);
    assert_eq!(state, Some(PullRequestState::Merged), "the read asked later stays");
}
