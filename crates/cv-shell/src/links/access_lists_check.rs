//! A copied link's read ([`AccessCheck`]) feeds the lists: the detail it read is the newest copy
//! of the row, and a list must not keep showing an older one. The test lives here, not with the
//! lists in `cv-services`, because `AccessCheck` belongs to this crate and `cv-services` sits below
//! it.

use std::sync::Arc;

use async_trait::async_trait;
use cv_runtime::lists::policy::SHOWN;
use cv_runtime::lists::{DetailBy, Lease, ListKey};
use cv_runtime::route::PullRequestKey;
use cv_services::Services;
use cv_testkit::provider::{Script, Scripted, unit};
use cv_testkit::{ScratchDir, poll_for, poll_until, samples};
use review_core::listing::{Keep, Listed, UnitRequest, UnitRows};
use review_core::{
    Connection, Provider, ProviderKind, PullRequestDetail, PullRequestScope, PullRequestState,
    PullRequestSummary, StateFilter,
};

use super::link_access::{AccessCheck, Verdict};

const REPOSITORY: &str = "acme/app";
const NUMBER: u64 = 7;

/// An Azure DevOps-shaped host: it lists the pull request open, and its detail, read later, says
/// it was merged since. Neither names an update time, so the copy asked later wins.
struct Host;

fn listed() -> PullRequestSummary {
    PullRequestSummary { updated_at: None, ..samples::summary(REPOSITORY, NUMBER) }
}

#[async_trait]
impl Script for Host {
    async fn load_unit(&self, _request: &UnitRequest) -> review_core::Result<UnitRows> {
        Ok(UnitRows::full(vec![listed()]))
    }

    async fn pull_request(
        &self,
        _repo: &str,
        _number: u64,
    ) -> review_core::Result<PullRequestDetail> {
        let summary = PullRequestSummary { state: PullRequestState::Merged, ..listed() };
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

/// Regression (review of prl-row-status round b, point 11): the copied-link check read a detail
/// and gave it to the page cache only, so the lists kept the older listed copy of the row until
/// the next listing, though every other reader of a detail feeds them.
#[test]
fn a_copied_links_detail_reaches_the_lists() {
    let dir = ScratchDir::new("link-access-lists");
    let factory = |_: Connection, _| -> Arc<dyn Provider> { Arc::new(Scripted(Host)) };
    let mut services = Services::new(egui::Context::default(), dir.app_paths(), factory);
    let connection = Connection {
        token: Some("mock-only".to_owned()),
        ..samples::connection("ado", ProviderKind::AzureDevOps, "http://127.0.0.1:9")
    };
    services.connections.upsert(connection).expect("the connection is stored");
    let ctx = egui::Context::default();
    poll_until("the saved lists read", || services.background.running() == 0);
    services.end_frame(&ctx);
    let list = ListKey {
        connection: services.lists.stamp("ado").expect("a stored connection"),
        scope: PullRequestScope::Visible,
        state: StateFilter::Open,
        repository: None,
    };
    services.lists.set_recipe(
        &list,
        Listed { units: vec![unit("mine:open")], keep: Keep::All, awaits: Vec::new() },
    );
    let keys = [list.clone()];
    poll_until("the open list", || {
        let lease = Lease { key: list.clone(), class: SHOWN, repositories: Vec::new() };
        services.lists.set_leases("open list", vec![lease]);
        services.end_frame(&ctx);
        services.background.running() == 0 && services.lists.is_settled(&keys)
    });
    let state = services.lists.row(&key()).map(|row| row.state);
    assert_eq!(state, Some(PullRequestState::Open), "the list holds the pull request open");

    let mut check = AccessCheck::start(&mut services, key());
    let verdict = poll_for("the access check's answer", || check.poll(&mut services));

    assert_eq!(verdict, Verdict::Open(key()));
    let state = services.lists.row(&key()).map(|row| row.state);
    assert_eq!(state, Some(PullRequestState::Merged), "the detail read later is the lists' copy");
    assert_eq!(services.lists.detail_reader(&key()), Some(DetailBy::ReadAhead), "nobody saw it");
}
