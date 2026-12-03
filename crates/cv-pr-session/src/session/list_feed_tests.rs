//! The pull request page and the lists feed each other (`list_feed.rs`): a scripted host on a
//! manual clock, through `Services` as the app builds them, with one open list leased every frame
//! as a shown page leases it.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use cv_runtime::cache::page_cache::pull_request_part;
use cv_runtime::lists::policy::SHOWN;
use cv_runtime::lists::{Apply, Lease, ListKey, Want, WrittenPart};
use cv_runtime::route::PullRequestKey;
use cv_services::Services;
use cv_testkit::clock::ManualClock;
use cv_testkit::provider::{Script, Scripted, unit};
use cv_testkit::{ScratchDir, poll_until, samples};
use review_core::listing::{Keep, Listed, UnitRequest, UnitRows};
use review_core::{
    Connection, Provider, ProviderKind, PullRequestDetail, PullRequestScope, PullRequestState,
    PullRequestSummary, ReviewVote, Reviewer, StateFilter, WallTime,
};

use super::super::PullRequestSession;

const START: WallTime = WallTime::from_unix_millis(1_700_000_000_000);
const CONNECTION: &str = "gh";
const REPOSITORY: &str = "acme/app";
const NUMBER: u64 = 7;
const UNIT: &str = "mine:open";
const HOLDER: &str = "open list";

/// An answer of the host, as `async_trait` shapes a `Script` method (this crate does not depend on
/// the macro).
type Answer<'a, T> = Pin<Box<dyn Future<Output = review_core::Result<T>> + Send + 'a>>;

/// What the host lists, what its detail says, and how often it was asked for the list.
#[derive(Default)]
struct HostState {
    listed: Vec<PullRequestSummary>,
    detail: Option<PullRequestSummary>,
    loads: usize,
}

#[derive(Clone, Default)]
struct Host {
    state: Arc<Mutex<HostState>>,
}

impl Host {
    /// Lists `listed` and answers the detail with `detail`.
    fn new(listed: PullRequestSummary, detail: PullRequestSummary) -> Self {
        let state = HostState { listed: vec![listed], detail: Some(detail), loads: 0 };
        Self { state: Arc::new(Mutex::new(state)) }
    }

    fn with<T>(&self, use_state: impl FnOnce(&mut HostState) -> T) -> T {
        use_state(&mut self.state.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn loads(&self) -> usize {
        self.with(|state| state.loads)
    }

    /// From now on the host lists `row` instead.
    fn list(&self, row: PullRequestSummary) {
        self.with(|state| state.listed = vec![row]);
    }
}

impl Script for Host {
    fn load_unit<'host, 'request, 'async_trait>(
        &'host self,
        _request: &'request UnitRequest,
    ) -> Answer<'async_trait, UnitRows>
    where
        'host: 'async_trait,
        'request: 'async_trait,
        Self: 'async_trait,
    {
        let rows = self.with(|state| {
            state.loads += 1;
            state.listed.clone()
        });
        Box::pin(async move { Ok(UnitRows::full(rows)) })
    }

    fn pull_request<'host, 'repo, 'async_trait>(
        &'host self,
        _repo: &'repo str,
        _number: u64,
    ) -> Answer<'async_trait, PullRequestDetail>
    where
        'host: 'async_trait,
        'repo: 'async_trait,
        Self: 'async_trait,
    {
        let summary = self.with(|state| state.detail.clone()).expect("a scripted detail");
        Box::pin(
            async move { Ok(PullRequestDetail { summary, ..samples::detail(REPOSITORY, NUMBER) }) },
        )
    }
}

/// The pull request as the host had it `minutes` after it was created: open, updated then.
fn row(minutes: u64) -> PullRequestSummary {
    let summary = samples::summary(REPOSITORY, NUMBER);
    let at = summary.created_at + Duration::from_secs(60 * minutes);
    PullRequestSummary { updated_at: Some(at), ..summary }
}

fn pr() -> PullRequestKey {
    PullRequestKey {
        connection_id: CONNECTION.to_owned(),
        repository_key: REPOSITORY.to_owned(),
        number: NUMBER,
    }
}

/// `Services` over the host with the connection's open list leased each frame.
struct Rig {
    services: Services,
    clock: ManualClock,
    ctx: egui::Context,
    key: ListKey,
    _dir: ScratchDir,
}

impl Rig {
    /// A started app whose open list answered once.
    fn new(name: &str, host: &Host) -> Self {
        let dir = ScratchDir::new(name);
        let ctx = egui::Context::default();
        let answering = host.clone();
        let factory =
            move |_: Connection, _| -> Arc<dyn Provider> { Arc::new(Scripted(answering.clone())) };
        let mut services = Services::new(ctx.clone(), dir.app_paths(), factory);
        let connection = Connection {
            token: Some("mock-only".to_owned()),
            ..samples::connection(CONNECTION, ProviderKind::GitHub, "http://127.0.0.1:9")
        };
        services.connections.upsert(connection).expect("the test profile keeps tokens");
        let clock = ManualClock::new(START);
        services.set_clock(Arc::new(clock.clone()));
        poll_until("the saved lists read", || services.background.running() == 0);
        services.end_frame(&ctx);
        let stamp = services.lists.stamp(CONNECTION).expect("a stored connection");
        let key = ListKey {
            connection: stamp,
            scope: PullRequestScope::Visible,
            state: StateFilter::Open,
            repository: None,
        };
        let listed = Listed { units: vec![unit(UNIT)], keep: Keep::All, awaits: Vec::new() };
        services.lists.set_recipe(&key, listed);
        let mut rig = Self { services, clock, ctx, key, _dir: dir };
        rig.settle();
        rig
    }

    /// One frame: the open list renews its lease, then the frame ends.
    fn frame(&mut self) {
        let lease = Lease { key: self.key.clone(), class: SHOWN, repositories: Vec::new() };
        self.services.lists.set_leases(HOLDER, vec![lease]);
        self.services.end_frame(&self.ctx);
    }

    /// Frames until the open list has nothing left to do and nothing runs in the background.
    fn settle(&mut self) {
        poll_until("the open list to settle", || {
            self.frame();
            let keys = [self.key.clone()];
            self.services.background.running() == 0 && self.services.lists.is_settled(&keys)
        });
        self.frame();
    }

    /// The numbers of the rows the open list shows.
    fn shown(&self) -> Vec<u64> {
        let view = self.services.lists.view(&self.key).expect("the list is planned");
        view.rows.iter().map(|row| row.number).collect()
    }

    /// Opens the pull request's page and polls it until its detail answered.
    fn open_until_answered(&mut self) -> PullRequestSession {
        let mut session = PullRequestSession::open(pr(), &mut self.services).expect("it opens");
        poll_until("the detail", || {
            session.poll(&mut self.services);
            !session.detail.is_loading()
        });
        session
    }
}

/// Regression (pr-page-and-lists-disconnected): the page saw the pull request merged, and the open
/// list kept listing it until its next answer. What the page read reaches the lists.
#[test]
fn a_merge_seen_on_the_page_leaves_open_lists_without_a_request() {
    let merged = PullRequestSummary { state: PullRequestState::Merged, ..row(5) };
    let host = Host::new(row(0), merged);
    let mut rig = Rig::new("feed-merge", &host);
    assert_eq!(rig.shown(), [NUMBER]);
    let loads = host.loads();

    let session = rig.open_until_answered();
    rig.frame();
    let detail = session.detail.ready().expect("the detail");
    assert_eq!(detail.summary.state, PullRequestState::Merged);
    assert_eq!(rig.shown(), Vec::<u64>::new(), "the merge left the open list");
    assert_eq!(host.loads(), loads, "without a request");
}

/// Regression (pr-page-and-lists-disconnected): a listing that lags behind the page (the search
/// index trails) listed the merged pull request open again.
#[test]
fn a_lagging_list_answer_does_not_reopen_what_the_page_saw_merged() {
    let merged = PullRequestSummary { state: PullRequestState::Merged, ..row(5) };
    let host = Host::new(row(0), merged);
    let mut rig = Rig::new("feed-lagging-list", &host);
    let _session = rig.open_until_answered();
    rig.frame();
    assert_eq!(rig.shown(), Vec::<u64>::new());

    rig.clock.advance(Duration::from_secs(10));
    let loads = host.loads();
    let keys = [rig.key.clone()];
    rig.services.lists.refresh(&keys, Want { by_user: true, class: SHOWN });
    rig.settle();
    assert_eq!(host.loads(), loads + 1, "the list answered again, still open");
    assert_eq!(rig.shown(), Vec::<u64>::new(), "the older answer does not bring it back");
}

/// Regression: a live update held on the page (a draft, "Later") reached the lists stamped with the
/// time it was applied. Azure DevOps rows carry no update time, so the later ask wins: a listing
/// asked after the update's read that saw the pull request merged was overwritten by the update's
/// stale open state. The update goes with the time its detail was asked for.
#[test]
fn a_held_live_update_does_not_win_over_a_listing_asked_after_its_read() {
    let unstamped = PullRequestSummary { updated_at: None, ..row(0) };
    let host = Host::new(unstamped.clone(), unstamped.clone());
    let mut rig = Rig::new("feed-held-update", &host);
    let mut session = rig.open_until_answered();
    rig.frame();
    assert_eq!(rig.shown(), [NUMBER]);

    rig.clock.advance(Duration::from_secs(1));
    let read_at = rig.services.wall_now();
    let staged =
        PullRequestDetail { summary: unstamped.clone(), ..samples::detail(REPOSITORY, NUMBER) };

    rig.clock.advance(Duration::from_secs(10));
    let merged = PullRequestSummary { state: PullRequestState::Merged, ..unstamped };
    host.list(merged);
    let keys = [rig.key.clone()];
    rig.services.lists.refresh(&keys, Want { by_user: true, class: SHOWN });
    rig.settle();
    assert_eq!(rig.shown(), Vec::<u64>::new(), "the later listing saw the merge");

    rig.clock.advance(Duration::from_secs(120));
    session.apply_update(&mut rig.services, read_at, staged, Vec::new(), None);
    rig.frame();
    assert_eq!(rig.shown(), Vec::<u64>::new(), "the older read does not list it open again");
}

/// Regression: the detail's row was built on the copy the lists show, which carries the user's
/// overlays, so an overlay's vote became the observed copy and outlived the overlay. The detail
/// goes as the host answered it.
#[test]
fn a_detail_read_does_not_keep_an_overlay_vote_after_the_overlay_ends() {
    let host = Host::new(row(0), row(0));
    let mut rig = Rig::new("feed-overlay", &host);
    let approve: Apply = Arc::new(|row: &mut PullRequestSummary| {
        let reviewer = Reviewer {
            identity: samples::author(),
            vote: ReviewVote::Approved,
            is_required: false,
            is_group: false,
        };
        row.reviewers.push(reviewer);
        true
    });
    rig.services.lists.apply_write(pr(), rig.services.wall_now(), WrittenPart::Vote, approve);
    rig.frame();
    let voted = rig.services.lists.row(&pr()).expect("the listed row");
    assert_eq!(voted.reviewers.len(), 1, "the overlay shows the vote");

    rig.clock.advance(Duration::from_secs(1));
    let _session = rig.open_until_answered();
    rig.frame();
    rig.services.lists.retire_overlays();
    rig.frame();
    let row = rig.services.lists.row(&pr()).expect("the listed row");
    assert!(row.reviewers.is_empty(), "the vote ended with its overlay: {:?}", row.reviewers);
}

/// Regression (pr-page-and-lists-disconnected): a page opened over a cached detail painted the
/// detail's old title and state although the list held a row the host updated after it. The row
/// paints the header until the detail answers, and the detail is asked again.
#[test]
fn a_newer_list_row_wins_over_an_older_cached_detail_header() {
    let renamed = PullRequestSummary { title: "Renamed on the host".to_owned(), ..row(10) };
    let host = Host::new(renamed.clone(), renamed);
    let mut rig = Rig::new("feed-newer-row", &host);
    let cached = PullRequestDetail {
        summary: PullRequestSummary { title: "Old title".to_owned(), ..row(0) },
        ..samples::detail(REPOSITORY, NUMBER)
    };
    let part = pull_request_part(&pr().storage_key(), "detail");
    let now = rig.services.now();
    rig.services.cache.put(&part, cached, now);

    let mut session = PullRequestSession::open(pr(), &mut rig.services).expect("it opens");
    let header = &session.detail.ready().expect("the cached detail").summary;
    assert_eq!(header.title, "Renamed on the host", "the newer row paints the header");
    assert_eq!(header.updated_at, row(10).updated_at);
    assert!(session.detail.is_loading(), "the detail is asked again, young as it is");
    poll_until("the detail", || {
        session.poll(&mut rig.services);
        !session.detail.is_loading()
    });
    let answered = &session.detail.ready().expect("the answer").summary;
    assert_eq!(answered.title, "Renamed on the host");
}
