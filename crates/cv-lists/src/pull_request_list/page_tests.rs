//! The page as a view of the lists service: real pages over scripted hosts on a manual clock,
//! painted by kittest frames that end as the app's do (`Services::end_frame` ticks the lists).

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use cv_runtime::lists::ListKey;
use cv_runtime::lists::policy::Schedule;
use cv_runtime::route::{Navigator, PullRequestKey};
use cv_services::Services;
use cv_services::writes::{self, Effect};
use cv_testkit::clock::ManualClock;
use cv_testkit::provider::{
    Hold, Script, Scripted, UnitAnswers, ask_unit, repository_unit as ranked_unit, unit,
};
use cv_testkit::{ScratchDir, samples};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use review_core::listing::{
    Keep, ListAsk, ListUnit, Listed, ListedStatus, Rank, UnitId, UnitRequest, UnitRows,
};
use review_core::{
    Check, CheckState, Clock, Connection, ProviderError, ProviderKind, PullRequestDetail,
    PullRequestScope, PullRequestState, PullRequestSummary, RepositoryInfo, Reviewer, RowStatus,
    StateFilter, UserIdentity, WallTime,
};
use review_store::{ListFilters, ListPerson};

use super::favorites::FavoriteQueries;
use super::list_rows::ListAction;
use super::queries::{ConnectionQueries, ConnectionResult, Moment, card_freshness};
use super::{ListSource, PullRequestListPage};

#[path = "anchor_tests.rs"]
mod anchor;

const START: WallTime = WallTime::from_unix_millis(1_700_000_000_000);

/// The statuses a scripted unit's answer brings, per row number.
type Brought = Vec<(u64, RowStatus)>;

/// A scripted unit's answer, as `async_trait` shapes `Script::load_unit` (this crate does not
/// depend on the macro).
type Answer<'a> = Pin<Box<dyn Future<Output = review_core::Result<UnitRows>> + Send + 'a>>;

/// A scripted host: answers per unit that a test may swap, every unit and every repository listing
/// it was asked noted. Its overview lists one unit per ask, or two (`mine:a`, `mine:b`) when
/// `is_split`; with `ranks_stars` a repository's unit is planned as the providers plan it
/// ([`shared_unit`]): one id per repository, role and state, ranked `Favorite` whether the ask
/// names it among the starred repositories or as the repository page's own (`Named` comes from a
/// lease alone).
#[derive(Clone, Default)]
struct Host {
    answers: Arc<Mutex<UnitAnswers>>,
    asked: Arc<Mutex<Vec<String>>>,
    is_split: bool,
    ranks_stars: bool,
    /// A host whose plan for an ask changed: from now on every ask is planned as another unit
    /// ([`replanned_unit`]) whose rows the list keeps by author, so a list planned again shows it.
    replans: Arc<Mutex<bool>>,
    /// Plans the overview's "Created by me" in state Open around the login, as GitHub does (the
    /// recipe table of `provider-github`'s `pull_requests/units.rs`): `None` not at all;
    /// `Some(false)` before the host named it, the role's own unit ([`created_unit`]) and the
    /// [`LOGIN_UNIT`], a plan that awaits the latter; `Some(true)` once it is known, the overview's
    /// unit under "All" kept by the account's rows, final. Every other list's plan is final. A
    /// scripted answer of the login unit makes it known, as GitHub's `GET /user` does.
    login: Arc<Mutex<Option<bool>>>,
    /// A scripted plan no provider makes, for a waiting list that two cards share: `None` not at
    /// all; `Some(false)` before the [`AWAITED_UNIT`] answered, a starred repository's list is
    /// planned as its own unit and the awaited one, a plan that awaits the latter; `Some(true)`
    /// once it answered, as another unit ([`final_unit`]), final.
    stars_await: Arc<Mutex<Option<bool>>>,
    /// The login of the account the token belongs to; `None` is [`LOGIN`].
    account: Arc<Mutex<Option<String>>>,
    /// How many times the host planned "Created by me" while it planned around the login.
    login_plans: Arc<Mutex<usize>>,
    /// How many times the host planned a list.
    plans: Arc<Mutex<usize>>,
    /// The checks and votes the host answers per row number.
    statuses: Arc<Mutex<Vec<(u64, RowStatus)>>>,
    /// The numbers of every row status request, in order.
    status_asks: Arc<Mutex<Vec<Vec<u64>>>>,
    /// Holds every row status answer until released.
    status_hold: Arc<Mutex<Option<Hold>>>,
    /// The repositories whose row status requests the host refuses.
    refused_statuses: Arc<Mutex<Vec<String>>>,
    /// The details the host answers; a pull request without one is refused.
    details: Arc<Mutex<Vec<PullRequestDetail>>>,
    /// The number of every detail request, in order.
    detail_asks: Arc<Mutex<Vec<u64>>>,
    /// Holds every detail answer until released.
    detail_hold: Arc<Mutex<Option<Hold>>>,
    /// The statuses a unit's answer brings with its rows, per unit id, as GitHub's full search
    /// node does.
    brings: Arc<Mutex<Vec<(String, Brought)>>>,
    /// How many times the host was asked who the signed-in user is.
    user_reads: Arc<Mutex<usize>>,
    /// Holds every answer of who the user is until released.
    user_hold: Arc<Mutex<Option<Hold>>>,
}

/// The unit a [`Host`] that `replans` gives the ask that planned `unit` before.
fn replanned_unit(unit: &str) -> String {
    format!("{unit}:replanned")
}

/// The login of the sample rows' author (`samples::author`).
const LOGIN: &str = "ada";

/// The unit a [`Host`]'s plan awaits before it knows the login, as GitHub's `login` unit.
const LOGIN_UNIT: &str = "login";

/// The unit a starred repository's plan awaits on a [`Host`] whose `stars_await`.
const AWAITED_UNIT: &str = "awaited";

/// The unit of the final plan a [`Host`] whose `stars_await` gives the ask that planned `unit`
/// before the [`AWAITED_UNIT`] answered.
fn final_unit(unit: &str) -> String {
    format!("{unit}:final")
}

/// The unit of the overview's "Created by me" in state Open: a [`Host`]'s plan before it knows the
/// login names it beside the [`LOGIN_UNIT`].
fn created_unit() -> String {
    let ask = super::queries::ask(PullRequestScope::CreatedByMe, StateFilter::Open, None);
    ask_unit(&ask).id.to_string()
}

/// What [`Host`] notes for a listing of the connection's repositories.
const REPOSITORY_LISTING: &str = "repositories";

/// The id of `repository`'s unit under `role` in `state` on a host that `ranks_stars`: the starred
/// repository's and the repository page's alike, as every provider names it.
fn shared_unit(repository: &str, role: PullRequestScope, state: StateFilter) -> String {
    format!("repo:{repository}:{}:{}", role.in_repository().name(), state.name())
}

impl Host {
    fn new(answers: UnitAnswers) -> Self {
        Self { answers: Arc::new(Mutex::new(answers)), ..Self::default() }
    }

    fn answer(&self, answers: UnitAnswers) {
        *self.answers.lock().unwrap_or_else(PoisonError::into_inner) = answers;
    }

    /// From now on the host knows the login (`is_known`) or waits for it.
    fn knows_login(&self, is_known: bool) {
        *self.login.lock().unwrap_or_else(PoisonError::into_inner) = Some(is_known);
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// From now on the token belongs to the account `login`, which the host has not named yet:
    /// another account's token saved on the connection.
    fn signs_in_as(&self, login: &str) {
        *self.account.lock().unwrap_or_else(PoisonError::into_inner) = Some(login.to_owned());
        self.knows_login(false);
    }

    /// How many times the host planned "Created by me" while it planned around the login.
    fn login_plans(&self) -> usize {
        *self.login_plans.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// How many times the host planned a list.
    fn plans(&self) -> usize {
        *self.plans.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// From now on the host answers `statuses` to a row status request.
    fn answer_statuses(&self, statuses: Vec<(u64, RowStatus)>) {
        *self.statuses.lock().unwrap_or_else(PoisonError::into_inner) = statuses;
    }

    /// From now on every row status answer waits for `hold`.
    fn hold_statuses(&self, hold: &Hold) {
        *self.status_hold.lock().unwrap_or_else(PoisonError::into_inner) = Some(hold.clone());
    }

    /// From now on the host refuses the row status requests of `repository`.
    fn refuse_statuses(&self, repository: &str) {
        self.refused_statuses
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(repository.into());
    }

    /// How many row status requests the host was sent.
    fn status_requests(&self) -> usize {
        self.status_asks.lock().unwrap_or_else(PoisonError::into_inner).len()
    }

    /// How many row status requests the host was sent that named pull request `number`.
    fn status_requests_of(&self, number: u64) -> usize {
        let asks = self.status_asks.lock().unwrap_or_else(PoisonError::into_inner);
        asks.iter().filter(|numbers| numbers.contains(&number)).count()
    }

    /// From now on the host answers `details` to a detail request.
    fn answer_details(&self, details: Vec<PullRequestDetail>) {
        *self.details.lock().unwrap_or_else(PoisonError::into_inner) = details;
    }

    /// From now on every detail answer waits for `hold`.
    fn hold_details(&self, hold: &Hold) {
        *self.detail_hold.lock().unwrap_or_else(PoisonError::into_inner) = Some(hold.clone());
    }

    /// From now on the answers of `unit` bring `statuses` with their rows.
    fn bring(&self, unit: &str, statuses: Vec<(u64, RowStatus)>) {
        let mut brings = self.brings.lock().unwrap_or_else(PoisonError::into_inner);
        brings.retain(|(id, _)| id != unit);
        brings.push((unit.to_owned(), statuses));
    }

    /// How many detail requests of pull request `number` the host was sent.
    fn detail_requests_of(&self, number: u64) -> usize {
        let asks = self.detail_asks.lock().unwrap_or_else(PoisonError::into_inner);
        asks.iter().filter(|asked| **asked == number).count()
    }
}

impl Script for Host {
    fn list_units(&self, ask: &ListAsk) -> Listed {
        *self.plans.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        let is_overview = ask.repository.is_none() && ask.repositories.is_empty();
        let shared = |repository: &str| {
            let id = shared_unit(repository, ask.scope, ask.state);
            vec![ranked_unit(&id, repository, Rank::Favorite)]
        };
        let replans = *self.replans.lock().unwrap_or_else(PoisonError::into_inner);
        if replans {
            let planned = ask_unit(ask);
            let id = replanned_unit(planned.id.as_str());
            let units = vec![ListUnit { id: UnitId::new(&id), label: id, ..planned }];
            return Listed { units, keep: Keep::AuthoredBy("me".into()), awaits: Vec::new() };
        }
        let login = *self.login.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(is_known) = login
            && is_overview
            && ask.scope == PullRequestScope::CreatedByMe
            && ask.state == StateFilter::Open
        {
            *self.login_plans.lock().unwrap_or_else(PoisonError::into_inner) += 1;
            if is_known {
                // The shared recipe: the overview's unit under "All", kept by the author.
                let all = ListAsk { scope: PullRequestScope::Visible, ..ask.clone() };
                let account = self.account.lock().unwrap_or_else(PoisonError::into_inner).clone();
                let keep = Keep::AuthoredBy(account.unwrap_or_else(|| LOGIN.into()));
                return Listed { units: vec![ask_unit(&all)], keep, awaits: Vec::new() };
            }
            let units = vec![ask_unit(ask), unit(LOGIN_UNIT)];
            return Listed { units, keep: Keep::All, awaits: vec![unit(LOGIN_UNIT).id] };
        }
        let stars_await = *self.stars_await.lock().unwrap_or_else(PoisonError::into_inner);
        if let (Some(has_answered), [_]) = (stars_await, ask.repositories.as_slice()) {
            let own = ask_unit(ask);
            if has_answered {
                let id = final_unit(own.id.as_str());
                let units = vec![ListUnit { id: UnitId::new(&id), label: id, ..own }];
                return Listed { units, keep: Keep::All, awaits: Vec::new() };
            }
            let units = vec![own, unit(AWAITED_UNIT)];
            return Listed { units, keep: Keep::All, awaits: vec![unit(AWAITED_UNIT).id] };
        }
        let units = match (ask.repositories.as_slice(), &ask.repository) {
            _ if self.is_split && is_overview => vec![unit("mine:a"), unit("mine:b")],
            ([starred], _) if self.ranks_stars => shared(starred),
            ([], Some(repository)) if self.ranks_stars => shared(repository),
            _ => vec![ask_unit(ask)],
        };
        Listed { units, keep: Keep::All, awaits: Vec::new() }
    }

    fn current_user<'host, 'async_trait>(
        &'host self,
    ) -> Pin<Box<dyn Future<Output = review_core::Result<UserIdentity>> + Send + 'async_trait>>
    where
        'host: 'async_trait,
        Self: 'async_trait,
    {
        *self.user_reads.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        let hold = self.user_hold.lock().unwrap_or_else(PoisonError::into_inner).clone();
        Box::pin(async move {
            if let Some(hold) = hold {
                hold.wait().await;
            }
            Ok(samples::author())
        })
    }

    fn list_repositories<'host, 'search, 'async_trait>(
        &'host self,
        _search: Option<&'search str>,
    ) -> Pin<Box<dyn Future<Output = review_core::Result<Vec<RepositoryInfo>>> + Send + 'async_trait>>
    where
        'host: 'async_trait,
        'search: 'async_trait,
        Self: 'async_trait,
    {
        self.asked.lock().unwrap_or_else(PoisonError::into_inner).push(REPOSITORY_LISTING.into());
        cv_testkit::signal::notify();
        Box::pin(async { Ok(Vec::new()) })
    }

    fn row_statuses<'host, 'repository, 'numbers, 'async_trait>(
        &'host self,
        repository: &'repository str,
        numbers: &'numbers [u64],
    ) -> Pin<
        Box<dyn Future<Output = review_core::Result<Vec<(u64, RowStatus)>>> + Send + 'async_trait>,
    >
    where
        'host: 'async_trait,
        'repository: 'async_trait,
        'numbers: 'async_trait,
        Self: 'async_trait,
    {
        self.status_asks.lock().unwrap_or_else(PoisonError::into_inner).push(numbers.to_vec());
        cv_testkit::signal::notify();
        let statuses = self.statuses.lock().unwrap_or_else(PoisonError::into_inner);
        let answers: Vec<(u64, RowStatus)> =
            statuses.iter().filter(|(number, _)| numbers.contains(number)).cloned().collect();
        let hold = self.status_hold.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let refused = self.refused_statuses.lock().unwrap_or_else(PoisonError::into_inner);
        let is_refused = refused.iter().any(|known| known == repository);
        Box::pin(async move {
            if let Some(hold) = hold {
                hold.wait().await;
            }
            if is_refused {
                let path = "/graphql".to_owned();
                return Err(ProviderError::Status { status: 403, path, body: String::new() });
            }
            Ok(answers)
        })
    }

    fn pull_request<'host, 'repository, 'async_trait>(
        &'host self,
        _repository: &'repository str,
        number: u64,
    ) -> Pin<Box<dyn Future<Output = review_core::Result<PullRequestDetail>> + Send + 'async_trait>>
    where
        'host: 'async_trait,
        'repository: 'async_trait,
        Self: 'async_trait,
    {
        self.detail_asks.lock().unwrap_or_else(PoisonError::into_inner).push(number);
        cv_testkit::signal::notify();
        let details = self.details.lock().unwrap_or_else(PoisonError::into_inner);
        let detail = details.iter().find(|detail| detail.summary.number == number).cloned();
        let hold = self.detail_hold.lock().unwrap_or_else(PoisonError::into_inner).clone();
        Box::pin(async move {
            if let Some(hold) = hold {
                hold.wait().await;
            }
            detail.ok_or_else(|| ProviderError::Unsupported("no detail is scripted".into()))
        })
    }

    fn load_unit<'host, 'request, 'async_trait>(
        &'host self,
        request: &'request UnitRequest,
    ) -> Answer<'async_trait>
    where
        'host: 'async_trait,
        'request: 'async_trait,
        Self: 'async_trait,
    {
        self.asked.lock().unwrap_or_else(PoisonError::into_inner).push(request.unit.id.to_string());
        cv_testkit::signal::notify();
        let answers = self.answers.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let brings = self.brings.lock().unwrap_or_else(PoisonError::into_inner);
        let id = request.unit.id.as_str();
        let brought =
            brings.iter().find(|(unit, _)| unit == id).map(|(_, brought)| brought.clone());
        let awaited = match id {
            LOGIN_UNIT => Some(self.login.clone()),
            AWAITED_UNIT => Some(self.stars_await.clone()),
            _ => None,
        };
        Box::pin(async move {
            let mut rows = answers.answer(request).await?;
            if let Some(awaited) = awaited {
                awaited.lock().unwrap_or_else(PoisonError::into_inner).replace(true);
            }
            for (number, status) in brought.unwrap_or_default() {
                let row = rows.rows.iter().find(|row| row.number == number);
                let Some(repository_key) = row.map(|row| row.repository_key.clone()) else {
                    continue;
                };
                rows.statuses.push(ListedStatus { repository_key, number, status });
            }
            Ok(rows)
        })
    }
}

/// The unit id of the overview's list in `state`.
fn overview_unit(state: StateFilter) -> String {
    let ask = super::queries::ask(PullRequestScope::Visible, state, None);
    ask_unit(&ask).id.to_string()
}

/// The unit id of the starred `repository`'s list in the overview's default filters, which is also
/// the list of the overview's repository filter on it.
fn favorite_unit(repository: &str) -> String {
    favorite_unit_of(repository, PullRequestScope::Visible, StateFilter::Open)
}

/// The unit id of the starred `repository`'s list under `role` in `state`: under every role also
/// the list of the overview's repository filter on it.
fn favorite_unit_of(repository: &str, role: PullRequestScope, state: StateFilter) -> String {
    let ask = ListAsk {
        repositories: vec![repository.to_owned()],
        ..super::queries::ask(role, state, None)
    };
    ask_unit(&ask).id.to_string()
}

fn row(repository: &str, number: u64) -> PullRequestSummary {
    samples::summary(repository, number)
}

fn network() -> ProviderError {
    ProviderError::Network("offline".into())
}

/// What a page's test sets up before its first frame.
#[derive(Clone)]
struct Setup {
    hosts: Vec<(String, Host)>,
    /// (connection id, repository) of every star.
    stars: Vec<(String, String)>,
    collapsed: Vec<String>,
    /// The overview's saved filters, as a start restores them.
    filters: ListFilters,
}

impl Setup {
    fn new(hosts: &[(&str, &Host)]) -> Self {
        let hosts = hosts.iter().map(|(id, host)| ((*id).to_owned(), (*host).clone())).collect();
        Self { hosts, stars: Vec::new(), collapsed: Vec::new(), filters: ListFilters::default() }
    }

    fn starring(mut self, connection_id: &str, repositories: &[&str]) -> Self {
        let stars = repositories.iter().map(|key| (connection_id.to_owned(), (*key).to_owned()));
        self.stars.extend(stars);
        self
    }

    /// `Services` on `dir` and `ctx`, each connection a GitLab one answered by its host, on a
    /// manual clock at [`START`].
    fn services(&self, dir: &ScratchDir, ctx: egui::Context, clock: &ManualClock) -> Services {
        let hosts = self.hosts.clone();
        let factory = move |connection: Connection, _| {
            let host = hosts.iter().find(|(id, _)| *id == connection.id).expect("a host");
            let provider: Arc<dyn review_core::Provider> = Arc::new(Scripted(host.1.clone()));
            provider
        };
        let mut services = Services::new(ctx, dir.app_paths(), factory);
        for (id, _) in &self.hosts {
            let connection = Connection {
                name: id.clone(),
                token: Some("scripted".into()),
                ..samples::connection(id, ProviderKind::GitLab, "https://gitlab.example.com")
            };
            services.connections.upsert(connection).expect("the test profile keeps tokens");
        }
        for (connection_id, repository) in &self.stars {
            services.settings.favorites.toggle(connection_id, repository);
        }
        services.settings.collapsed_connections.extend(self.collapsed.iter().cloned());
        services.settings.list_filters = self.filters.clone();
        services.set_clock(Arc::new(clock.clone()));
        services
    }
}

/// The overview page and the services it runs on, made in the first frame on the harness's
/// context.
struct Scene {
    services: Option<Services>,
    page: PullRequestListPage,
    navigator: Navigator,
    setup: Setup,
    clock: ManualClock,
    dir: Arc<ScratchDir>,
}

impl Scene {
    fn services(&mut self) -> &mut Services {
        self.services.as_mut().expect("made in the first frame")
    }

    /// The card of connection `id`.
    fn card(&self, id: &str) -> &ConnectionResult {
        let cards = self.page.queries.cards().iter();
        cards.into_iter().find(|card| card.connection_id == id).expect("a card")
    }

    /// The lane's card of `repository`.
    fn favorite(&self, repository: &str) -> &ConnectionResult {
        let cards = self.page.favorites.cards().iter();
        let label = Some(repository.to_owned());
        cards.into_iter().find(|card| card.repositories_label() == label).expect("a favorite")
    }

    fn apply(&mut self, action: ListAction) {
        let Self { services, page, .. } = self;
        super::actions::apply(page, services.as_mut().expect("made in the first frame"), action);
    }
}

fn page(name: &str, setup: Setup) -> Harness<'static, Scene> {
    page_in(Arc::new(ScratchDir::new(name)), setup, [1280.0, 900.0])
}

fn page_in(dir: Arc<ScratchDir>, setup: Setup, size: [f32; 2]) -> Harness<'static, Scene> {
    page_of(ListSource::Overview, dir, setup, size)
}

/// The page of `source`, as [`page_in`] makes the overview.
fn page_of(
    source: ListSource,
    dir: Arc<ScratchDir>,
    setup: Setup,
    size: [f32; 2],
) -> Harness<'static, Scene> {
    let state = Scene {
        services: None,
        page: PullRequestListPage::new(source),
        navigator: Navigator::default(),
        setup,
        clock: ManualClock::new(START),
        dir,
    };
    Harness::builder().with_size(size).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, state: &mut Scene| {
            let Scene { services, page, navigator, setup, clock, dir } = state;
            let services = services.get_or_insert_with(|| {
                cv_base::theme::fonts::install(ui.ctx());
                setup.services(dir, ui.ctx().clone(), clock)
            });
            page.show(ui, services, navigator);
            services.end_frame(ui.ctx());
        },
        state,
    )
}

/// Steps the page until `is_done` holds.
fn step_until(
    harness: &mut Harness<'_, Scene>,
    what: &str,
    mut is_done: impl FnMut(&Harness<'_, Scene>) -> bool,
) {
    cv_testkit::poll_until(what, || {
        harness.step();
        is_done(harness)
    });
}

/// Steps the page until no list it leases has anything left to do, then one frame more: an answer
/// lands in the frame's end, after the cards synced.
fn settle(harness: &mut Harness<'_, Scene>) {
    step_until(harness, "the lists to settle", |harness| {
        let state = harness.state();
        let Some(services) = &state.services else {
            return false;
        };
        let leased = state.page.queries.leasing().leased();
        let keys: Vec<_> = leased.chain(state.page.favorites.leasing().leased()).cloned().collect();
        !keys.is_empty() && services.lists.is_settled(&keys)
    });
    harness.step();
}

fn has(harness: &Harness<'_, Scene>, label: &str) -> bool {
    harness.query_by_label_contains(label).is_some()
}

/// How many row status requests the lists granted: counted on the UI thread in the frame that
/// grants one, so a count after a number of frames is exact. The host's count
/// ([`Host::status_requests`]) moves only once a background worker ran the request.
fn granted(harness: &Harness<'_, Scene>) -> u64 {
    let services = harness.state().services.as_ref().expect("made in the first frame");
    services.lists.status_feed().requests()
}

fn freshness(card: &ConnectionResult) -> Option<card_freshness::CardFreshness> {
    card_freshness::of(card, &Moment::at(START))
}

/// How often the host was asked for `unit`.
fn asked(host: &Host, unit: &str) -> usize {
    host.asked().iter().filter(|id| *id == unit).count()
}

#[test]
fn the_repository_picker_lists_each_repository_of_a_connection_once() {
    let rows = || vec![super::list_rows::tests::row(1)];
    // Two accounts on one platform, both named after it, list the same repository; the first
    // one's Favorites card lists it again.
    let named = |connection_id: &str| {
        let mut result =
            ConnectionResult::loaded_for_test(connection_id, ProviderKind::GitHub, rows());
        result.connection_name = "GitHub".into();
        result
    };
    let queries = ConnectionQueries::of_cards_for_test(vec![named("gh-1"), named("gh-2")]);
    let favorites = FavoriteQueries::loaded_for_test(vec![named("gh-1")]);
    let page = PullRequestListPage {
        queries,
        favorites,
        ..PullRequestListPage::new(ListSource::Overview)
    };
    let mut cache = cv_runtime::cache::page_cache::PageCache::default();
    let mut cached = super::loaded::Cached { cache: &mut cache, connections: &[] };
    let known = super::loaded::known(&page, None, &mut cached);
    let listed: Vec<(String, String, String)> = (known.repositories)();
    let ids: Vec<&str> = listed.iter().map(|(id, _, _)| id.as_str()).collect();
    assert_eq!(ids, ["gh-1", "gh-2"], "{listed:?}");
}

#[test]
fn every_list_asks_with_the_saved_filters() {
    let saved = ListFilters {
        scope: PullRequestScope::CreatedByMe,
        state: StateFilter::Merged,
        repository: None,
        repository_state: StateFilter::Closed,
        ..ListFilters::default()
    };
    // A new page (another visit, a restart) starts from what was picked last.
    assert_eq!(
        PullRequestListPage::new(ListSource::Overview).query(&saved),
        (PullRequestScope::CreatedByMe, StateFilter::Merged)
    );
    let repository =
        ListSource::Repository { connection_id: "ado".into(), repository_key: "Shop/web".into() };
    assert_eq!(
        PullRequestListPage::new(repository).query(&saved),
        (PullRequestScope::Repository, StateFilter::Closed)
    );
    // A saved role the overview does not offer falls back to everything visible.
    let odd = ListFilters { scope: PullRequestScope::Repository, ..saved };
    assert_eq!(
        PullRequestListPage::new(ListSource::Overview).query(&odd).0,
        PullRequestScope::Visible
    );
}

/// One card's Refresh takes the host's word for that card only: the user's merge on another
/// connection's row stays on that card while its host still lists the row open.
#[test]
fn a_card_refresh_keeps_the_writes_on_the_other_cards() {
    let open = overview_unit(StateFilter::Open);
    let answers = || UnitAnswers::default().rows(&open, vec![row("acme/app", 1)]);
    let (one, two) = (Host::new(answers()), Host::new(answers()));
    let mut harness =
        page("lists-card-refresh-keeps-writes", Setup::new(&[("gl-1", &one), ("gl-2", &two)]));
    settle(&mut harness);
    let merged = PullRequestKey {
        connection_id: "gl-2".into(),
        repository_key: "acme/app".into(),
        number: 1,
    };
    let effect = Effect::State(PullRequestState::Merged);
    assert!(writes::record(harness.state_mut().services(), &merged, effect, None));
    harness.state_mut().apply(ListAction::RefreshCard("gl-1".into()));
    settle(&mut harness);
    let rows = |harness: &Harness<'_, Scene>, id: &str| {
        harness.state().card(id).rows().map(<[PullRequestSummary]>::len)
    };
    assert_eq!(rows(&harness, "gl-2"), Some(0), "the merge stays on gl-2's open list");
    assert_eq!(rows(&harness, "gl-1"), Some(1));

    harness.state_mut().apply(ListAction::Retry);
    settle(&mut harness);
    assert_eq!(rows(&harness, "gl-2"), Some(1), "Refresh takes the host's word");
}

/// Two starred repositories; the second one's refresh fails. The first one's rows show, the failed
/// one keeps its rows and its age through a second failing load, and the lane says "Not updated"
/// with Retry.
#[test]
fn one_failing_favorite_fails_alone() {
    let (a, b) = (favorite_unit("acme/a"), favorite_unit("acme/b"));
    let answered = || {
        UnitAnswers::default()
            .rows(&overview_unit(StateFilter::Open), Vec::new())
            .rows(&a, vec![row("acme/a", 1)])
    };
    let host = Host::new(answered().rows(&b, vec![row("acme/b", 2)]));
    let setup = Setup::new(&[("gl", &host)]).starring("gl", &["acme/a", "acme/b"]);
    let mut harness = page("lists-one-failing-favorite", setup);
    settle(&mut harness);
    let age = harness.state().favorite("acme/b").answered_wall();
    assert!(age.is_some());

    host.answer(answered().failing(&b, network()));
    harness.state().clock.advance(Duration::from_secs(30));
    for round in ["the failed refresh", "the second failed refresh"] {
        harness.state_mut().apply(ListAction::Retry);
        settle(&mut harness);
        let failed = harness.state().favorite("acme/b");
        assert!(failed.refresh_error().is_some(), "{round}");
        assert_eq!(failed.rows().map(<[PullRequestSummary]>::len), Some(1), "{round}: rows stay");
        assert_eq!(failed.answered_wall(), age, "{round}: so does its age");
        assert_eq!(harness.state().favorite("acme/a").refresh_error(), None, "{round}");
    }
    harness.run_steps(3);
    assert!(has(&harness, "Change 1") && has(&harness, "Change 2"));
    assert!(has(&harness, "Favorites: Not updated"));
    assert!(harness.query_by_label("Retry Favorites").is_some());
}

/// Two starred repositories, the second one held: the first one's rows show while it loads.
#[test]
fn favorite_rows_show_as_each_repository_answers() {
    let (a, b) = (favorite_unit("acme/a"), favorite_unit("acme/b"));
    let hold = Hold::default();
    let answers = UnitAnswers::default()
        .rows(&overview_unit(StateFilter::Open), Vec::new())
        .rows(&a, vec![row("acme/a", 1)])
        .rows(&b, vec![row("acme/b", 2)])
        .held(&b, &hold);
    let host = Host::new(answers);
    let setup = Setup::new(&[("gl", &host)]).starring("gl", &["acme/a", "acme/b"]);
    let mut harness = page("lists-favorites-as-they-answer", setup);
    step_until(&mut harness, "the first repository's rows", |harness| has(harness, "Change 1"));
    assert!(!has(&harness, "Change 2"), "the second still loads");
    assert!(has(&harness, "Favorites: Loading"), "the lane says it loads");

    hold.release();
    step_until(&mut harness, "the second repository's rows", |harness| has(harness, "Change 2"));
    assert!(has(&harness, "Change 1"));
}

/// One starred repository loaded; a second one is starred: only its unit is asked.
#[test]
fn a_new_star_loads_one_repository() {
    let (a, b) = (favorite_unit("acme/a"), favorite_unit("acme/b"));
    let answers = UnitAnswers::default()
        .rows(&overview_unit(StateFilter::Open), Vec::new())
        .rows(&a, vec![row("acme/a", 1)])
        .rows(&b, vec![row("acme/b", 2)]);
    let host = Host::new(answers);
    let mut harness =
        page("lists-new-star", Setup::new(&[("gl", &host)]).starring("gl", &["acme/a"]));
    settle(&mut harness);
    let before = host.asked().len();

    super::toggle_favorite(harness.state_mut().services(), "gl", "acme/b");
    step_until(&mut harness, "the new star's rows", |harness| has(harness, "Change 2"));
    settle(&mut harness);
    assert_eq!(host.asked()[before..], [b], "one load of one unit");
    assert!(has(&harness, "Change 1"), "the kept card's rows stay");
}

/// The open list's load is held when the page switches to the merged filter; it lands while the
/// page shows merged. Back on open, its rows show with the answer's time, and nothing is asked
/// again.
#[test]
fn an_answer_lands_after_its_page_switched_filters() {
    let (open, merged) = (overview_unit(StateFilter::Open), overview_unit(StateFilter::Merged));
    let hold = Hold::default();
    let answers = UnitAnswers::default()
        .rows(&open, vec![row("acme/app", 1)])
        .held(&open, &hold)
        .rows(&merged, Vec::new());
    let host = Host::new(answers);
    let mut harness = page("lists-answer-after-switch", Setup::new(&[("gl", &host)]));
    step_until(&mut harness, "the open list's load", |harness| {
        harness.state().services.as_ref().is_some_and(|_| harness.state().card("gl").is_loading())
    });
    let filters = |harness: &mut Harness<'_, Scene>, state| {
        harness.state_mut().services().settings.list_filters.state = state;
    };
    filters(&mut harness, StateFilter::Merged);
    settle(&mut harness);
    hold.release();
    cv_testkit::poll_until("the open list's answer", || {
        harness.step();
        harness.state().services.as_ref().is_some_and(|services| services.lists.quiet())
    });

    filters(&mut harness, StateFilter::Open);
    step_until(&mut harness, "the open rows", |harness| has(harness, "Change 1"));
    settle(&mut harness);
    assert_eq!(harness.state().card("gl").answered_wall(), Some(START));
    let asked_open = host.asked().iter().filter(|id| **id == open).count();
    assert_eq!(asked_open, 1, "the answer that landed meanwhile is current");
}

/// The open and the merged list are loaded; the merged list's answer shows a row merged. Back on
/// the open list the row is gone without a request, and the card names the open list's own age.
#[test]
fn a_sibling_filter_shows_shared_rows_current_and_its_own_age() {
    let (open, merged) = (overview_unit(StateFilter::Open), overview_unit(StateFilter::Merged));
    let answers = |merged_rows| {
        UnitAnswers::default()
            .rows(&open, vec![row("acme/app", 1), row("acme/app", 2)])
            .rows(&merged, merged_rows)
    };
    let host = Host::new(answers(Vec::new()));
    let mut harness = page("lists-sibling-filter", Setup::new(&[("gl", &host)]));
    settle(&mut harness);

    let merged_row = PullRequestSummary { state: PullRequestState::Merged, ..row("acme/app", 1) };
    host.answer(answers(vec![merged_row]));
    harness.state().clock.advance(Duration::from_secs(10));
    let filters = |harness: &mut Harness<'_, Scene>, state| {
        harness.state_mut().services().settings.list_filters.state = state;
    };
    filters(&mut harness, StateFilter::Merged);
    settle(&mut harness);
    let asked = host.asked().len();

    filters(&mut harness, StateFilter::Open);
    step_until(&mut harness, "the open list", |harness| has(harness, "Change 2"));
    harness.run_steps(3);
    assert!(!has(&harness, "Change 1"), "the row the merged list saw merged left the open list");
    assert_eq!(host.asked().len(), asked, "without a request");
    assert_eq!(harness.state().card("gl").answered_wall(), Some(START), "the open list's own age");
}

/// The interval passes; the host renamed and updated a row. The scheduled load shows no "Checking" and no bar
/// while it runs; then the row shows its new title in its place, marked as changed.
#[test]
fn a_scheduled_refresh_shows_no_bar_and_updates_rows_in_place() {
    let open = overview_unit(StateFilter::Open);
    let rows = vec![row("acme/app", 1), row("acme/app", 2)];
    let host = Host::new(UnitAnswers::default().rows(&open, rows));
    let mut harness = page("lists-scheduled-refresh", Setup::new(&[("gl", &host)]));
    settle(&mut harness);

    let hold = Hold::default();
    let pushed = row("acme/app", 2);
    let renamed = PullRequestSummary {
        title: "Renamed".into(),
        updated_at: Some(pushed.created_at),
        ..pushed
    };
    let answers = UnitAnswers::default().rows(&open, vec![row("acme/app", 1), renamed]);
    host.answer(answers.held(&open, &hold));
    harness.state().clock.advance(longest_interval());
    step_until(&mut harness, "the scheduled load", |harness| {
        harness.state().card("gl").is_loading()
    });
    harness.run_steps(3);
    assert!(!has(&harness, "Checking"), "no Checking for a scheduled load");
    assert!(!has(&harness, "Updating the pull requests"), "no bar");

    hold.release();
    step_until(&mut harness, "the renamed row", |harness| has(harness, "Renamed"));
    let card = harness.state().card("gl");
    let numbers: Vec<u64> = card.rows().unwrap_or_default().iter().map(|row| row.number).collect();
    assert_eq!(numbers, [1, 2], "in place");
    assert!(card.changes().is_changed("acme/app", 2), "marked as changed by the host");
    assert!(!card.changes().is_changed("acme/app", 1));
}

/// A merge of the user's moves a shown row out of the open list: it leaves eased. The same merge
/// seen in the host's answer moves the row out without leaving.
#[test]
fn a_row_a_write_moved_out_leaves_eased_and_a_host_merge_does_not() {
    let open = overview_unit(StateFilter::Open);
    let rows = vec![row("acme/app", 1), row("acme/app", 2)];
    let host = Host::new(UnitAnswers::default().rows(&open, rows));
    let mut harness = page("lists-leaving-rows", Setup::new(&[("gl", &host)]));
    settle(&mut harness);

    let key =
        PullRequestKey { connection_id: "gl".into(), repository_key: "acme/app".into(), number: 1 };
    let merge = Effect::State(PullRequestState::Merged);
    assert!(writes::record(harness.state_mut().services(), &key, merge, None));
    harness.step();
    assert_eq!(harness.state().page.leaving_for_test(), 1, "the written row leaves eased");
    step_until(&mut harness, "the row to be gone", |harness| {
        harness.state().page.leaving_for_test() == 0
    });

    let merged = PullRequestSummary { state: PullRequestState::Merged, ..row("acme/app", 2) };
    host.answer(UnitAnswers::default().rows(&open, vec![merged]));
    harness.state_mut().apply(ListAction::RefreshCard("gl".into()));
    step_until(&mut harness, "the host's merge", |harness| !has(harness, "Change 2"));
    assert_eq!(harness.state().page.leaving_for_test(), 0, "a host change leaves no row behind");
}

/// A detail larger than the page cache's budget evicts every list key there; the list's rows live
/// in the lists service, so a card rebuilt after a filter switch shows them at once and asks
/// nothing.
#[test]
fn a_large_pull_request_does_not_evict_a_list() {
    let (open, merged) = (overview_unit(StateFilter::Open), overview_unit(StateFilter::Merged));
    let answers =
        UnitAnswers::default().rows(&open, vec![row("acme/app", 1)]).rows(&merged, Vec::new());
    let host = Host::new(answers);
    let mut harness = page("lists-large-detail", Setup::new(&[("gl", &host)]));
    settle(&mut harness);
    let filters = |harness: &mut Harness<'_, Scene>, state| {
        harness.state_mut().services().settings.list_filters.state = state;
    };
    filters(&mut harness, StateFilter::Merged);
    settle(&mut harness);
    let asked = host.asked().len();

    let large = PullRequestDetail {
        description: "x".repeat(5 * 1024 * 1024),
        ..samples::detail("acme/app", 9)
    };
    let services = harness.state_mut().services();
    let now = services.now();
    services.cache.put("pr|gl|acme/app|9|detail", large, now);
    filters(&mut harness, StateFilter::Open);
    harness.step();
    assert!(has(&harness, "Change 1"), "the rows show in the first frame");
    settle(&mut harness);
    assert_eq!(host.asked().len(), asked, "and nothing is asked again");
}

/// Two cards, the second below the fold once the first one's rows are in. F5 asks the first; the
/// second owes it and puts no want into the store, so no other page's list of its unit says
/// "Checking". Scrolled in, the second asks, by the user.
#[test]
fn f5_asks_a_card_off_screen_only_when_it_scrolls_in() {
    let open = overview_unit(StateFilter::Open);
    let many: Vec<PullRequestSummary> = (1..=30).map(|number| row("acme/app", number)).collect();
    let first = Host::new(UnitAnswers::default().rows(&open, many));
    let second = Host::new(UnitAnswers::default().rows(&open, vec![row("acme/app", 99)]));
    let setup = Setup::new(&[("gl-1", &first), ("gl-2", &second)]);
    let dir = Arc::new(ScratchDir::new("lists-f5-off-screen"));
    let mut harness = page_in(dir, setup, [1280.0, 700.0]);
    step_until(&mut harness, "the first card's rows", |harness| {
        harness.state().services.is_some() && harness.state().card("gl-1").rows().is_some()
    });
    settle(&mut harness);
    harness.run_steps(3);
    let key = harness.state().card("gl-2").key().cloned().expect("a key");
    let is_leased =
        |harness: &Harness<'_, Scene>| harness.state().page.queries.leasing().is_leased(&key);
    assert!(!is_leased(&harness), "the second card is below the fold");
    let asked = second.asked().len();

    harness.state().clock.advance(Duration::from_secs(5));
    harness.state_mut().apply(ListAction::Retry);
    settle(&mut harness);
    assert_eq!(first.asked().len(), 2, "F5 asks the card on screen");
    assert_eq!(second.asked().len(), asked, "and owes the one off screen");
    let view = harness.state().services.as_ref().and_then(|services| services.lists.view(&key));
    assert!(view.is_some_and(|view| view.units.iter().all(|note| !note.is_checking)), "no want");

    harness.hover_at(egui::pos2(640.0, 400.0));
    for _ in 0..12 {
        harness.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -400.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
            source: egui::MouseWheelSource::Wheel,
        });
        harness.step();
    }
    step_until(&mut harness, "the second card's load", |_| second.asked().len() > asked);
    settle(&mut harness);
    assert_eq!(second.asked().len(), asked + 1);
    let services = harness.state().services.as_ref().expect("made");
    let journal: Vec<&str> = services.lists.journal().collect();
    assert!(
        journal.iter().any(|line| line.contains("gl-2") && line.contains(" user loaded")),
        "by the user: {journal:#?}"
    );
}

/// Regression (review of prl-schedule, blocking 5: in 1 of 30 runs the scroll phase of
/// `request_budget::the_overview_asks_only_for_cards_on_screen` loaded a card twice, by the user,
/// within a second, as the lists' journal showed): the owner asked a card, its load flew, the card
/// left the lease set (a card above it grew and pushed it off screen) and came back before the
/// load landed. The lease's end took the owner's want back, so the card looked unasked and was
/// asked once more. A load that flies serves the ask when it lands.
#[test]
fn a_card_back_while_its_asked_load_flies_is_not_asked_again() {
    let open = overview_unit(StateFilter::Open);
    let answers = UnitAnswers::default().rows(&open, vec![row("acme/app", 1)]);
    let host = Host::new(answers.clone());
    let mut harness = page("lists-ask-while-flying", Setup::new(&[("gl", &host)]));
    settle(&mut harness);
    let hold = Hold::default();
    host.answer(answers.held(&open, &hold));
    harness.state().clock.advance(Duration::from_secs(5));
    harness.state_mut().apply(ListAction::Retry);
    step_until(&mut harness, "the owner's load", |harness| harness.state().card("gl").is_loading());
    // The card comes back a second after the load was sent: an ask made then is not served by it.
    harness.state().clock.advance(Duration::from_secs(1));
    let collapse = |harness: &mut Harness<'_, Scene>, is_collapsed: bool| {
        let collapsed = &mut harness.state_mut().services().settings.collapsed_connections;
        if is_collapsed {
            collapsed.insert("gl".to_owned());
        } else {
            collapsed.remove("gl");
        }
        harness.run_steps(2);
    };
    collapse(&mut harness, true);
    collapse(&mut harness, false);
    hold.release();
    settle(&mut harness);
    harness.run_steps(3);
    assert_eq!(asked(&host, &open), 2, "the first load and the owner's, once");
}

/// A card of two units, the second held: the first one's rows show and the card says "Loading",
/// not "Checked", until the second answered.
#[test]
fn a_card_of_several_units_says_loading_until_the_last_answered() {
    let hold = Hold::default();
    let answers = UnitAnswers::default()
        .rows("mine:a", vec![row("acme/a", 1)])
        .rows("mine:b", vec![row("acme/b", 2)])
        .held("mine:b", &hold);
    let host = Host { is_split: true, ..Host::new(answers) };
    let mut harness = page("lists-several-units-loading", Setup::new(&[("gl", &host)]));
    step_until(&mut harness, "the first unit's rows", |harness| has(harness, "Change 1"));
    harness.run_steps(3);
    assert!(has(&harness, "gl: Loading"), "loading until the last unit answered");
    assert!(!has(&harness, "gl: Checked"));

    hold.release();
    step_until(&mut harness, "the second unit's rows", |harness| has(harness, "Change 2"));
    harness.run_steps(3);
    assert!(has(&harness, "gl: Checked"));
}

/// Regression (seen as a flaky `rows_evicted_while_a_pull_request_was_open_come_back_unmarked`):
/// the second unit of a card answered its first load after the first one's rows showed, and its
/// rows were marked as changed. A unit's first rows are its baseline.
#[test]
fn a_units_first_rows_after_anothers_are_not_marked() {
    let hold = Hold::default();
    let answers = UnitAnswers::default()
        .rows("mine:a", vec![row("acme/a", 1)])
        .rows("mine:b", vec![row("acme/b", 2)])
        .held("mine:b", &hold);
    let host = Host { is_split: true, ..Host::new(answers) };
    let mut harness = page("lists-first-rows-unmarked", Setup::new(&[("gl", &host)]));
    step_until(&mut harness, "the first unit's rows", |harness| has(harness, "Change 1"));

    hold.release();
    step_until(&mut harness, "the second unit's rows", |harness| has(harness, "Change 2"));
    harness.run_steps(2);
    assert!(!harness.state().card("gl").changes().is_changed("acme/b", 2), "first rows");
}

/// Regression (seen as a flaky `request_budget::the_overview_asks_only_for_cards_on_screen`): a
/// card of two units whose first one answered empty drew shorter than its skeleton while the second
/// was on its way; the cards below moved up, and one that came on screen for that moment was leased
/// and loaded. The card keeps its skeleton's height until the last unit answered, then changes its
/// height once. The window is as tall as puts the third card just below the fold with every card
/// in its skeleton, and on screen once the first card's list is complete and empty.
#[test]
fn a_card_keeps_its_skeleton_height_until_every_unit_answered() {
    use super::list_rows::{EMPTY_HEIGHT, GROUP_GAP, HEADER_HEIGHT, SKELETON_HEIGHT};
    const HEIGHT: f32 = 800.0;
    let open = overview_unit(StateFilter::Open);
    let hold = Hold::default();
    let answers = UnitAnswers::default().rows("mine:a", Vec::new()).rows("mine:b", Vec::new());
    let first = Host { is_split: true, ..Host::new(answers.held("mine:b", &hold)) };
    let second = Host::new(UnitAnswers::default().rows(&open, Vec::new()).held(&open, &hold));
    let third = Host::new(UnitAnswers::default().rows(&open, vec![row("acme/app", 3)]));
    let setup = Setup::new(&[("gl-1", &first), ("gl-2", &second), ("gl-3", &third)]);
    let dir = Arc::new(ScratchDir::new("lists-skeleton-height"));
    let mut harness = page_in(dir, setup, [1280.0, HEIGHT]);
    step_until(&mut harness, "the first unit's empty answer", |harness| {
        harness.state().services.is_some() && harness.state().card("gl-1").rows().is_some()
    });
    harness.run_steps(3);
    let top = |harness: &Harness<'_, Scene>, name: &str| {
        harness.get_by_label_contains(&format!("{name}, ")).rect().top()
    };
    let (first_top, second_top) = (top(&harness, "gl-1"), top(&harness, "gl-2"));
    let skeleton_card = HEADER_HEIGHT + SKELETON_HEIGHT + GROUP_GAP;
    // Where the third card's header lies while every card above it keeps its skeleton.
    let third_top = first_top + 2.0 * skeleton_card;
    let shrunk = SKELETON_HEIGHT - EMPTY_HEIGHT;
    assert!(
        third_top > HEIGHT && third_top - shrunk < HEIGHT,
        "the third card is below the fold only while the first keeps its height: {third_top}"
    );
    assert!(
        second_top - first_top >= skeleton_card,
        "the first card is not shorter than its skeleton: {first_top} {second_top}"
    );
    let third_key = harness.state().card("gl-3").key().cloned().expect("a key");
    let is_leased =
        |harness: &Harness<'_, Scene>, key| harness.state().page.queries.leasing().is_leased(key);
    assert!(!is_leased(&harness, &third_key), "the card below the fold holds no lease");
    assert!(third.asked().is_empty(), "and loads nothing");

    hold.release();
    step_until(&mut harness, "the first card's whole list", |harness| {
        !harness.state().card("gl-1").is_unanswered()
    });
    harness.run_steps(3);
    let first_card = HEADER_HEIGHT + EMPTY_HEIGHT + GROUP_GAP;
    let moved = top(&harness, "gl-2") - top(&harness, "gl-1");
    assert!((moved - first_card).abs() < 0.5, "then it changes its height once: {moved}");
    step_until(&mut harness, "the third card on screen loads", |_| !third.asked().is_empty());
}

/// Regression (review of the fix above): a card whose first unit failed while the second was on
/// its way drew its note alone, shorter than its skeleton, and the card below the fold came on
/// screen and loaded. The note now stands above placeholder rows until the last unit answered.
#[test]
fn a_card_with_a_failed_unit_keeps_its_skeleton_height_until_every_unit_answered() {
    use super::list_rows::{GROUP_GAP, HEADER_HEIGHT, SKELETON_HEIGHT};
    const HEIGHT: f32 = 800.0;
    let open = overview_unit(StateFilter::Open);
    let hold = Hold::default();
    let server = ProviderError::Status { status: 500, path: "/list".into(), body: String::new() };
    let answers = UnitAnswers::default().failing("mine:a", server).rows("mine:b", Vec::new());
    let first = Host { is_split: true, ..Host::new(answers.held("mine:b", &hold)) };
    let second = Host::new(UnitAnswers::default().rows(&open, Vec::new()).held(&open, &hold));
    let third = Host::new(UnitAnswers::default().rows(&open, vec![row("acme/app", 3)]));
    let setup = Setup::new(&[("gl-1", &first), ("gl-2", &second), ("gl-3", &third)]);
    let dir = Arc::new(ScratchDir::new("lists-skeleton-height-failed"));
    let mut harness = page_in(dir, setup, [1280.0, HEIGHT]);
    step_until(&mut harness, "the first unit's failure", |harness| {
        harness.state().services.is_some() && harness.state().card("gl-1").error().is_some()
    });
    harness.run_steps(3);
    assert!(harness.state().card("gl-1").is_unanswered(), "the second unit is on its way");
    let top = |harness: &Harness<'_, Scene>, name: &str| {
        harness.get_by_label_contains(&format!("{name}, ")).rect().top()
    };
    let (first_top, second_top) = (top(&harness, "gl-1"), top(&harness, "gl-2"));
    let skeleton_card = HEADER_HEIGHT + SKELETON_HEIGHT + GROUP_GAP;
    assert!(
        second_top - first_top >= skeleton_card,
        "the failed card is not shorter than its skeleton: {first_top} {second_top}"
    );
    let third_key = harness.state().card("gl-3").key().cloned().expect("a key");
    let is_leased = harness.state().page.queries.leasing().is_leased(&third_key);
    assert!(!is_leased, "the card below the fold holds no lease");
    assert!(third.asked().is_empty(), "and loads nothing");

    hold.release();
    step_until(&mut harness, "the first card's whole list", |harness| {
        !harness.state().card("gl-1").is_unanswered()
    });
}

/// The Favorites lane does the same: one starred repository answered with one row, the other is
/// on its way; the lane keeps its skeleton's height, so the card below it stays where it was.
#[test]
fn the_favorites_lane_keeps_its_skeleton_height_until_every_repository_answered() {
    use super::list_rows::{GROUP_GAP, HEADER_HEIGHT, SKELETON_HEIGHT};
    let hold = Hold::default();
    let answers = UnitAnswers::default()
        .rows(&overview_unit(StateFilter::Open), vec![row("acme/app", 9)])
        .rows(&favorite_unit("acme/a"), vec![row("acme/a", 1)])
        .rows(&favorite_unit("acme/b"), vec![row("acme/b", 2)])
        .held(&favorite_unit("acme/b"), &hold);
    let host = Host::new(answers);
    let setup = Setup::new(&[("gl", &host)]).starring("gl", &["acme/a", "acme/b"]);
    let mut harness = page("lists-lane-skeleton-height", setup);
    step_until(&mut harness, "the first repository's row", |harness| has(harness, "Change 1"));
    harness.run_steps(3);
    let top = |harness: &Harness<'_, Scene>, label: &str| {
        harness.get_by_label_contains(label).rect().top()
    };
    let lane = top(&harness, "Favorites (2 repositories)");
    // The card's header, not the section header "acme/a on gl, ...".
    let below = harness
        .query_all_by_label_contains("gl, 1 pull request, expanded")
        .find(|node| node.accesskit_node().label().is_some_and(|label| label.starts_with("gl, ")))
        .expect("the connection card's header")
        .rect()
        .top();
    let skeleton_card = HEADER_HEIGHT + SKELETON_HEIGHT + GROUP_GAP;
    assert!(below - lane >= skeleton_card, "not shorter than its skeleton: {lane} {below}");

    hold.release();
    step_until(&mut harness, "the second repository's row", |harness| has(harness, "Change 2"));
}

/// A collapsed card without rows is expanded: its first load, the owner's, draws no refresh bar
/// and no waiting edge.
#[test]
fn a_first_load_by_the_user_draws_no_refresh_bar() {
    let open = overview_unit(StateFilter::Open);
    let hold = Hold::default();
    let host =
        Host::new(UnitAnswers::default().rows(&open, vec![row("acme/app", 1)]).held(&open, &hold));
    let setup = Setup { collapsed: vec!["gl".into()], ..Setup::new(&[("gl", &host)]) };
    let mut harness = page("lists-first-load-no-bar", setup);
    harness.run_steps(5);
    assert!(host.asked().is_empty(), "a collapsed card leases nothing");

    harness.state_mut().apply(ListAction::ToggleConnectionCard("gl".into()));
    step_until(&mut harness, "the first load", |harness| harness.state().card("gl").is_loading());
    harness.run_steps(3);
    assert!(!has(&harness, "Updating the pull requests"), "no bar over a first load");
    assert!(!has(&harness, "waits for the list's refresh"));
    hold.release();
    step_until(&mut harness, "the rows", |harness| has(harness, "Change 1"));
}

/// A card's first load is held: the card says "Loading" although no view version moved. After a
/// restart the saved copy says it is being checked while its load runs.
#[test]
fn a_scheduled_load_says_loading_without_a_version_change() {
    let open = overview_unit(StateFilter::Open);
    let hold = Hold::default();
    let answers = UnitAnswers::default().rows(&open, vec![row("acme/app", 1)]);
    let host = Host::new(answers.clone().held(&open, &hold));
    let dir = Arc::new(ScratchDir::new("lists-loading-without-version"));
    {
        let mut harness = page_in(dir.clone(), Setup::new(&[("gl", &host)]), [1280.0, 900.0]);
        step_until(&mut harness, "the first load", |harness| {
            harness.state().services.is_some() && harness.state().card("gl").is_loading()
        });
        harness.run_steps(3);
        assert!(has(&harness, "gl: Loading"));
        hold.release();
        step_until(&mut harness, "the rows", |harness| has(harness, "Change 1"));
        settle(&mut harness);
    }

    let restarted = Hold::default();
    host.answer(answers.held(&open, &restarted));
    let mut harness = page_in(dir, Setup::new(&[("gl", &host)]), [1280.0, 900.0]);
    step_until(&mut harness, "the saved copy loading again", |harness| {
        let state = harness.state();
        state.services.is_some() && state.card("gl").is_saved() && state.card("gl").is_loading()
    });
    let saved = freshness(harness.state().card("gl"));
    assert!(
        matches!(saved, Some(card_freshness::CardFreshness::Saved { is_checking: true, .. })),
        "{saved:?}"
    );
    restarted.release();
}

/// The user merges a row of the second connection; the first card's view does not move. Its next
/// answer, the schedule's, is the host's: the renamed row is marked as changed, and the row the host merged
/// moves out without leaving.
#[test]
fn a_write_elsewhere_leaves_the_next_host_answer_marked() {
    let open = overview_unit(StateFilter::Open);
    let rows = || vec![row("acme/app", 1), row("acme/app", 2)];
    let one = Host::new(UnitAnswers::default().rows(&open, rows()));
    let two = Host::new(UnitAnswers::default().rows(&open, rows()));
    let mut harness = page("lists-write-elsewhere", Setup::new(&[("gl-1", &one), ("gl-2", &two)]));
    settle(&mut harness);

    let key = PullRequestKey {
        connection_id: "gl-2".into(),
        repository_key: "acme/app".into(),
        number: 1,
    };
    let merge = Effect::State(PullRequestState::Merged);
    assert!(writes::record(harness.state_mut().services(), &key, merge, None));
    harness.step();

    let pushed = row("acme/app", 1);
    let renamed = PullRequestSummary {
        title: "Renamed".into(),
        updated_at: Some(pushed.created_at),
        ..pushed
    };
    let merged = PullRequestSummary { state: PullRequestState::Merged, ..row("acme/app", 2) };
    one.answer(UnitAnswers::default().rows(&open, vec![renamed, merged]));
    // The schedule's load: no want moves the card's view before the answer does.
    harness.state().clock.advance(longest_interval());
    step_until(&mut harness, "the renamed row", |harness| has(harness, "Renamed"));
    let card = harness.state().card("gl-1");
    assert!(card.changes().is_changed("acme/app", 1), "the host's change is marked");
    // The user's merge leaves eased on gl-2's card; the host's merge on gl-1's leaves nothing.
    assert!(card.leaving().is_empty(), "the host's merge leaves nothing behind");
}

/// The overview with a starred repository, then a repository page over the same services. Later,
/// with both kept, `warm` of the overview and then of the repository page leases the lane: the
/// repository page, which has no lane, does not end its lease set, so the favorite is asked ahead.
#[test]
fn a_repository_page_keeps_the_lanes_warm_lease() {
    let a = favorite_unit("acme/a");
    let answers = UnitAnswers::default()
        .rows(&overview_unit(StateFilter::Open), Vec::new())
        .rows(&a, vec![row("acme/a", 1)]);
    let host = Host::new(answers);
    let setup = Setup::new(&[("gl", &host)]).starring("gl", &["acme/a"]);
    let mut harness = page("lists-repository-keeps-lane-lease", setup);
    settle(&mut harness);
    let ctx = harness.ctx.clone();
    let Scene { services, page: overview, navigator, clock, .. } = harness.state_mut();
    let services = services.as_mut().expect("made in the first frame");
    let source =
        ListSource::Repository { connection_id: "gl".into(), repository_key: "acme/a".into() };
    let mut repository = PullRequestListPage::new(source);
    // The repository page is shown: the overview's leases end.
    let own = egui::Context::default();
    for _ in 0..3 {
        own.run_ui(egui::RawInput::default(), |ui| repository.show(ui, services, navigator))
            .drop_without_applying_deltas();
        services.end_frame(&ctx);
    }
    let before = asked(&host, &a);

    clock.advance(Schedule::unseen().on_lease + Duration::from_secs(1));
    overview.warm(services);
    repository.warm(services);
    services.end_frame(&ctx);
    cv_testkit::poll_until("the lane's warm load", || asked(&host, &a) > before);
}

/// `row` as the host shows it after a push.
fn pushed(row: PullRequestSummary) -> PullRequestSummary {
    PullRequestSummary { head_sha: Some("pushed".into()), ..row }
}

/// `row` as the host shows it after a rename.
fn renamed(row: PullRequestSummary) -> PullRequestSummary {
    PullRequestSummary { title: "Renamed".into(), ..row }
}

/// The key of pull request `number` of `acme/app` on connection `connection_id`.
fn pr(connection_id: &str, number: u64) -> PullRequestKey {
    PullRequestKey {
        connection_id: connection_id.into(),
        repository_key: "acme/app".into(),
        number,
    }
}

/// The app's frames while another page shows ([`hidden_frame`]), until no list load flies.
fn hidden_frames(scene: &mut Scene, ctx: &egui::Context) {
    let Scene { services, page, .. } = scene;
    let services = services.as_mut().expect("made in the first frame");
    hidden_frame(page, services, ctx);
    cv_testkit::poll_until("the hidden loads", || {
        hidden_frame(page, services, ctx);
        services.lists.quiet() && services.background.running() == 0
    });
    hidden_frame(page, services, ctx);
}

/// Regression (review of prl-switch, finding 3): the overview is hidden, the user writes to row 1
/// and the warm that follows loads the host's push on row 2. The page's next sync saw an own write
/// and a new answer together and took the rows as the baseline: the push was never marked. Only
/// the written row is followed now.
#[test]
fn a_write_while_hidden_keeps_the_hosts_marks() {
    let open = overview_unit(StateFilter::Open);
    let host =
        Host::new(UnitAnswers::default().rows(&open, vec![row("acme/app", 1), row("acme/app", 2)]));
    let mut harness = page("lists-write-while-hidden", Setup::new(&[("gl", &host)]));
    settle(&mut harness);
    let ctx = harness.ctx.clone();
    {
        let Scene { services, page: overview, clock, .. } = harness.state_mut();
        let services = services.as_mut().expect("made in the first frame");
        // Another page shows: the overview's leases end.
        for _ in 0..2 {
            services.end_frame(&ctx);
        }
        clock.advance(Schedule::unseen().on_lease + Duration::from_secs(1));
        let answers = vec![renamed(row("acme/app", 1)), pushed(row("acme/app", 2))];
        host.answer(UnitAnswers::default().rows(&open, answers));
        assert!(writes::record(services, &pr("gl", 1), Effect::Draft(true), None));
        overview.warm(services);
        services.end_frame(&ctx);
        cv_testkit::poll_until("the warm load", || {
            services.end_frame(&ctx);
            asked(&host, &open) == 2 && services.lists.quiet()
        });
        services.end_frame(&ctx);
    }
    harness.step();
    let card = harness.state().card("gl");
    assert!(card.changes().is_changed("acme/app", 2), "the host's push is marked");
    assert!(!card.changes().is_changed("acme/app", 1), "the own write is not");
    assert!(card.leaving().is_empty());
}

/// Regression (review of prl-switch, findings 13 and 14): a hidden page was not synced, so a write
/// and the answer that followed met in one sync on return, and the jump box read the old rows.
/// Synced each frame while hidden, the write is followed in its frame, the answer is marked in its
/// own, and the loaded rows are current.
#[test]
fn a_hidden_page_follows_its_lists_each_frame() {
    let open = overview_unit(StateFilter::Open);
    let host =
        Host::new(UnitAnswers::default().rows(&open, vec![row("acme/app", 1), row("acme/app", 2)]));
    let mut harness = page("lists-hidden-follows", Setup::new(&[("gl", &host)]));
    settle(&mut harness);
    let ctx = harness.ctx.clone();
    {
        let scene = harness.state_mut();
        scene.clock.advance(Schedule::unseen().on_lease + Duration::from_secs(1));
        host.answer(
            UnitAnswers::default()
                .rows(&open, vec![row("acme/app", 1), pushed(renamed(row("acme/app", 2)))]),
        );
        let services = scene.services();
        assert!(writes::record(services, &pr("gl", 1), Effect::Draft(true), None));
        hidden_frames(scene, &ctx);
        let Scene { services, page: overview, .. } = &mut *scene;
        overview.warm(services.as_mut().expect("made"));
        hidden_frames(scene, &ctx);
    }
    let rows = harness.state().page.rows_for_test();
    let found: Vec<&str> = rows.iter().map(|row| row.title.as_str()).collect();
    assert!(found.contains(&"Renamed"), "the hidden page's cards hold the current rows: {found:?}");
    let card = harness.state().card("gl");
    assert!(card.changes().is_changed("acme/app", 2), "the answer is marked in its frame");
    assert!(!card.changes().is_changed("acme/app", 1), "the write is followed in its own");
}

/// Review of prl-schedule (findings 11 and 20): each card read its list's units three times a frame
/// (loading, next retry, slowed). A card's frame reads them once (`Lists::activity`).
#[test]
fn a_cards_frame_reads_its_lists_units_once() {
    let open = overview_unit(StateFilter::Open);
    let (gh, gl) = (Host::new(UnitAnswers::default()), Host::new(UnitAnswers::default()));
    let mut harness = page("lists-one-read", Setup::new(&[("gh", &gh), ("gl", &gl)]));
    settle(&mut harness);
    assert_eq!(asked(&gh, &open) + asked(&gl, &open), 2);
    let cards = harness.state().page.queries.cards().len();
    assert_eq!(cards, 2);
    let reads = harness.state_mut().services().lists.units_reads();
    harness.step();
    let read = harness.state_mut().services().lists.units_reads() - reads;
    assert_eq!(read, 2, "one read per card");
}

/// D9: a card on screen loads in class `Visible`; the same card kept while another page shows
/// loads at its interval in class `Soon`, as the lists' journal writes it. Leaving asks nothing,
/// also once the answer is older than a lease that appears loads (review of prl-schedule, findings 5
/// and 8): the kept card's next load comes one interval after its last one, not before.
#[test]
fn a_kept_lease_is_soon_and_a_shown_one_visible() {
    let open = overview_unit(StateFilter::Open);
    let host = Host::new(UnitAnswers::default().rows(&open, vec![row("acme/app", 1)]));
    let mut harness = page("lists-kept-is-soon", Setup::new(&[("gl", &host)]));
    settle(&mut harness);
    let ctx = harness.ctx.clone();
    let scene = harness.state_mut();
    let left = Schedule::unseen().on_lease + Duration::from_secs(1);
    scene.clock.advance(left);
    hidden_frames(scene, &ctx);
    assert_eq!(asked(&host, &open), 1, "leaving asks nothing");
    let before = super::LIST_INTERVAL.saturating_sub(Duration::from_secs(1));
    scene.clock.advance(before.saturating_sub(left));
    hidden_frames(scene, &ctx);
    assert_eq!(asked(&host, &open), 1, "nothing before the interval");
    scene.clock.advance(longest_interval().saturating_sub(before));
    hidden_frames(scene, &ctx);
    assert_eq!(asked(&host, &open), 2, "the kept card loaded at its interval");
    let services = scene.services.as_ref().expect("made in the first frame");
    let loaded: Vec<&str> =
        services.lists.journal().filter(|line| line.contains(" loaded")).collect();
    assert_eq!(loaded.len(), 2, "{loaded:?}");
    assert!(loaded[0].contains(" visible loaded"), "shown: {loaded:?}");
    assert!(loaded[1].contains(" soon loaded"), "kept: {loaded:?}");
}

/// The unit id of `repository`'s list on its own page, in the default filter.
fn repository_unit(repository: &str) -> String {
    repository_unit_in(repository, StateFilter::Open)
}

/// The unit id of `repository`'s list on its own page in `state`.
fn repository_unit_in(repository: &str, state: StateFilter) -> String {
    let repository = Some(repository.to_owned());
    let ask = super::queries::ask(PullRequestScope::Repository, state, repository);
    ask_unit(&ask).id.to_string()
}

/// The page of `repository` of connection `gl`.
fn repository_source(repository: &str) -> ListSource {
    ListSource::Repository { connection_id: "gl".into(), repository_key: repository.into() }
}

/// Shows `page` on a context of its own, each frame ended, until `unit` was asked and no load
/// flies.
fn show_until_asked(
    page: &mut PullRequestListPage,
    services: &mut Services,
    navigator: &mut Navigator,
    ctx: &egui::Context,
    (host, unit): (&Host, &str),
) {
    let own = egui::Context::default();
    cv_testkit::poll_until("the list's load", || {
        own.run_ui(egui::RawInput::default(), |ui| page.show(ui, services, navigator))
            .drop_without_applying_deltas();
        services.end_frame(ctx);
        asked(host, unit) > 0 && services.lists.quiet()
    });
}

/// Frames while another page shows ([`hidden_frame`]): eight that move the clock on by 250 ms each
/// (past the stagger of 200 ms, ours, of up to eight loads), then frames that leave it where it is
/// until the loads they started landed, however long that takes in real time.
fn kept_frames(
    clock: &ManualClock,
    page: &mut PullRequestListPage,
    services: &mut Services,
    ctx: &egui::Context,
) {
    for _ in 0..8 {
        clock.advance(Duration::from_millis(250));
        hidden_frame(page, services, ctx);
    }
    cv_testkit::poll_until("the kept loads", || {
        hidden_frame(page, services, ctx);
        services.lists.quiet() && services.background.running() == 0
    });
    // A load can land after the last frame's catch-up and before its check: one more frame lets
    // the kept page sync what landed.
    hidden_frame(page, services, ctx);
}

/// The journal's load lines of `unit`, oldest first.
fn loads<'a>(services: &'a Services, unit: &str) -> Vec<&'a str> {
    let lines = services.lists.journal();
    lines.filter(|line| line.contains(unit) && line.contains(" loaded")).collect()
}

/// One description per unit id: a provider plans the repository page's unit as a star's,
/// `Favorite`. While the page shows, its lease names the repository and the store ranks the unit
/// `Named`; once the owner left the page, its kept lease names nothing and the unit ranks
/// `Favorite` as any other repository's (the lead's decision).
#[test]
fn a_repository_page_ranks_its_unit_named_while_it_shows() {
    let app = shared_unit("acme/app", PullRequestScope::Repository, StateFilter::Open);
    let answers = UnitAnswers::default()
        .rows(&overview_unit(StateFilter::Open), Vec::new())
        .rows(&app, vec![row("acme/app", 1)]);
    let host = Host { ranks_stars: true, ..Host::new(answers) };
    let mut harness = page("lists-page-named-while-shown", Setup::new(&[("gl", &host)]));
    settle(&mut harness);
    let ctx = harness.ctx.clone();
    let Scene { services, navigator, .. } = harness.state_mut();
    let services = services.as_mut().expect("made in the first frame");
    let mut shown = PullRequestListPage::after(repository_source("acme/app"), None);
    show_until_asked(&mut shown, services, navigator, &ctx, (&host, &app));
    let key = ListKey {
        connection: services.lists.stamp("gl").expect("a stamp"),
        scope: PullRequestScope::Repository,
        state: StateFilter::Open,
        repository: Some("acme/app".to_owned()),
    };
    let stored = services.lists.view(&key).expect("the page's list").units[0].rank;
    assert_eq!(stored, Rank::Favorite, "the provider's plan");
    assert_eq!(services.lists.ranks_for_test(&key), [Rank::Named], "while the page shows");

    hidden_frame(&mut shown, services, &ctx);
    assert_eq!(services.lists.ranks_for_test(&key), [Rank::Favorite], "the page left");
}

/// D9: the three repository lists used last stay current while another page shows; a fourth
/// one pushes out the one used longest ago, which loads no more.
#[test]
fn only_three_repository_lists_stay_kept() {
    let repositories = ["acme/a", "acme/b", "acme/c", "acme/d"];
    let overview = UnitAnswers::default().rows(&overview_unit(StateFilter::Open), Vec::new());
    let answers = repositories.iter().fold(overview, |answers, repository| {
        answers.rows(&repository_unit(repository), vec![row(repository, 1)])
    });
    let host = Host::new(answers);
    let mut harness = page("lists-three-repositories-kept", Setup::new(&[("gl", &host)]));
    settle(&mut harness);
    let ctx = harness.ctx.clone();
    let Scene { services, navigator, clock, .. } = harness.state_mut();
    let services = services.as_mut().expect("made in the first frame");
    let mut left: Option<PullRequestListPage> = None;
    for repository in repositories {
        let mut shown = PullRequestListPage::after(repository_source(repository), left.take());
        let unit = repository_unit(repository);
        show_until_asked(&mut shown, services, navigator, &ctx, (&host, &unit));
        left = Some(shown);
    }
    let mut last = left.expect("the last repository page");
    let count = |repository: &&str| asked(&host, &repository_unit(repository));
    let before: Vec<usize> = repositories.iter().map(count).collect();
    clock.advance(longest_interval());
    // Another page shows: the repository page only keeps its lists, staggered (200 ms, ours).
    let kept_loaded = || {
        let mut kept = repositories.iter().zip(&before).skip(1);
        kept.all(|(repository, before)| count(repository) > *before)
    };
    cv_testkit::poll_until("the kept lists' loads", || {
        clock.advance(Duration::from_millis(250));
        hidden_frame(&mut last, services, &ctx);
        kept_loaded() && services.lists.quiet()
    });
    assert_eq!(count(&repositories[0]), before[0], "the fourth list pushed the first out");
}

/// Regression (review of prl-schedule, blocking 3, and its deep review, finding 10): a repository
/// holds one slot of the three, whatever states it was used in. The slot follows the repository
/// state filter in force, which is one setting for every repository page: the state used last
/// before the switch froze each slot, so the lists a return to an earlier repository shows were
/// never kept, and the state left loaded in `Soon`. Now every slot keeps the state in force in
/// `Soon`, the state left by the switch is the one background slot of each, and the page that
/// replaces the last one keeps both.
#[test]
fn a_state_switch_keeps_one_slot_per_repository() {
    let repositories = ["acme/a", "acme/b", "acme/c"];
    let open: Vec<String> = repositories.iter().map(|it| repository_unit(it)).collect();
    let merged: Vec<String> =
        repositories.iter().map(|it| repository_unit_in(it, StateFilter::Merged)).collect();
    let mut answers = UnitAnswers::default().rows(&overview_unit(StateFilter::Open), Vec::new());
    for ((repository, open), merged) in repositories.iter().zip(&open).zip(&merged) {
        answers = answers.rows(open, vec![row(repository, 1)]).rows(merged, Vec::new());
    }
    let host = Host::new(answers);
    let mut harness = page("lists-state-switch-one-slot", Setup::new(&[("gl", &host)]));
    settle(&mut harness);
    let ctx = harness.ctx.clone();
    let Scene { services, navigator, clock, .. } = harness.state_mut();
    let services = services.as_mut().expect("made in the first frame");
    let mut left: Option<PullRequestListPage> = None;
    for (repository, unit) in repositories.iter().zip(&open) {
        let mut shown = PullRequestListPage::after(repository_source(repository), left.take());
        show_until_asked(&mut shown, services, navigator, &ctx, (&host, unit));
        left = Some(shown);
    }
    let mut last = left.expect("the last repository page");
    services.settings.list_filters.repository_state = StateFilter::Merged;
    show_until_asked(&mut last, services, navigator, &ctx, (&host, &merged[2]));

    clock.advance(longest_interval());
    kept_frames(clock, &mut last, services, &ctx);
    let counts = |units: &[String]| units.iter().map(|unit| asked(&host, unit)).collect::<Vec<_>>();
    // Each slot took the state in force at the switch (its first load) and loaded at its interval.
    assert_eq!(counts(&merged), [2, 2, 2], "every slot keeps the state in force");
    for unit in &merged[..2] {
        let loaded = loads(services, unit);
        assert!(loaded.iter().all(|line| line.contains(" soon loaded")), "kept: {loaded:?}");
    }
    assert_eq!(counts(&open), [2, 2, 2], "the state left stays current");
    for unit in &open {
        let loaded = loads(services, unit);
        let last_load = loaded.last().expect("loaded");
        assert!(last_load.contains(" background loaded"), "the state left: {loaded:?}");
    }

    // Another repository page replaces the last one: it keeps the slots and the state left.
    let mut next = PullRequestListPage::after(repository_source("acme/b"), Some(last));
    show_until_asked(&mut next, services, navigator, &ctx, (&host, &merged[1]));
    clock.advance(longest_interval());
    kept_frames(clock, &mut next, services, &ctx);
    assert_eq!(asked(&host, &open[2]), 3, "acme/c's state left stays current");
    let loaded = loads(services, &open[2]);
    assert!(loaded.last().expect("loaded").contains(" background loaded"), "{loaded:?}");
}

/// D28: the overview switched from the open to the merged list; while another page shows, the open
/// list stays current in the background: it loads at its interval in class `Background`, as the
/// lists' journal writes it.
#[test]
fn the_last_used_other_state_loads_in_the_background() {
    let (open, merged) = (overview_unit(StateFilter::Open), overview_unit(StateFilter::Merged));
    let answers =
        UnitAnswers::default().rows(&open, vec![row("acme/app", 1)]).rows(&merged, Vec::new());
    let host = Host::new(answers);
    let mut harness = page("lists-other-state-background", Setup::new(&[("gl", &host)]));
    settle(&mut harness);
    harness.state_mut().services().settings.list_filters.state = StateFilter::Merged;
    settle(&mut harness);
    assert_eq!((asked(&host, &open), asked(&host, &merged)), (1, 1));

    let ctx = harness.ctx.clone();
    let Scene { services, page, clock, .. } = harness.state_mut();
    let services = services.as_mut().expect("made in the first frame");
    clock.advance(longest_interval());
    kept_frames(clock, page, services, &ctx);
    assert_eq!(asked(&host, &open), 2, "the former state loaded at its interval");
    let open_loads = loads(services, &open);
    let last_load = open_loads.last().expect("the open list loaded");
    assert!(last_load.contains(" background loaded"), "{open_loads:?}");
}

/// Regression (review of prl-schedule, blocking 1): the kept lease set was collected from a hash
/// set, whose order differs from frame to frame, and the store took each new order for a changed
/// set: it moved its change count, released wants, evicted, and the lists saved again, in many
/// painted frames. The kept set keeps the order it was leased in: frames with nothing landing leave
/// the store's change count where it was.
#[test]
fn a_kept_lease_set_keeps_its_order_from_frame_to_frame() {
    let open = overview_unit(StateFilter::Open);
    let answers = || UnitAnswers::default().rows(&open, vec![row("acme/app", 1)]);
    let (one, two) = (Host::new(answers()), Host::new(answers()));
    let mut harness = page("lists-kept-order", Setup::new(&[("gl-1", &one), ("gl-2", &two)]));
    settle(&mut harness);
    assert_eq!(harness.state().page.queries.leasing().leased().count(), 2, "both cards leased");
    let changes = |harness: &Harness<'_, Scene>| {
        harness.state().services.as_ref().expect("made in the first frame").lists.changes()
    };
    let before = changes(&harness);
    harness.run_steps(20);
    assert_eq!(changes(&harness), before, "20 frames with nothing landing changed the store");
}

/// Regression (second review of the switch, entry 5, part b): a hidden page leased nothing, so its
/// units counted against the store's budget for unleased rows (2 MiB, ours) and were evicted:
/// after a pull request visit its rows vanished and came back. A living page keeps its lists
/// leased while another page shows, so its rows are there in the first frame it shows again and
/// none carries a changed edge.
#[test]
fn rows_of_a_living_page_survive_a_pull_request_visit() {
    let open = overview_unit(StateFilter::Open);
    // About 3 MiB of rows: more than the budget.
    let heavy = |number| PullRequestSummary { title: "x".repeat(1_000), ..row("acme/app", number) };
    let rows: Vec<PullRequestSummary> = (1..=3_000).map(heavy).collect();
    let host = Host::new(UnitAnswers::default().rows(&open, rows));
    let mut harness = page("lists-living-page-keeps-rows", Setup::new(&[("gl", &host)]));
    settle(&mut harness);
    let ctx = harness.ctx.clone();
    {
        let scene = harness.state_mut();
        for _ in 0..3 {
            scene.clock.advance(Duration::from_secs(5));
            hidden_frames(scene, &ctx);
        }
    }
    harness.step();
    let card = harness.state().card("gl");
    assert_eq!(card.rows().map(<[PullRequestSummary]>::len), Some(3_000), "the rows stayed");
    let changed = (1..=3_000).filter(|number| card.changes().is_changed("acme/app", *number));
    assert_eq!(changed.count(), 0, "no row carries a changed edge");
    assert_eq!(asked(&host, &open), 1, "nothing loaded again");
}

/// Regression (prl-feeds): the pull request page feeds the lists what its detail read; the push it
/// read moved the row of the pull request the user has open, and the card marked it as a change
/// of the host's. A change the page read is followed, not marked.
#[test]
fn a_detail_read_on_the_open_pull_request_marks_nothing() {
    let open = overview_unit(StateFilter::Open);
    let rows = vec![row("acme/app", 1), row("acme/app", 2)];
    let host = Host::new(UnitAnswers::default().rows(&open, rows));
    let mut harness = page("lists-detail-read-unmarked", Setup::new(&[("gl", &host)]));
    settle(&mut harness);

    harness.state().clock.advance(Duration::from_secs(5));
    {
        let services = harness.state_mut().services();
        let asked = services.wall_now();
        services.lists.learn_detail(
            &pr("gl", 1),
            pushed(row("acme/app", 1)),
            cv_runtime::lists::DetailBy::Page,
            asked,
        );
    }
    step_until(&mut harness, "the read on the card", |harness| {
        let rows = harness.state().card("gl").rows().unwrap_or_default();
        rows.iter().any(|row| row.number == 1 && row.head_sha.as_deref() == Some("pushed"))
    });
    harness.run_steps(2);
    let card = harness.state().card("gl");
    assert!(!card.changes().is_changed("acme/app", 1), "the page's own read");
    assert_eq!(asked(&host, &open), 1, "and no request");
}

/// The list's interval with its whole jitter (up to 10 %, ours): a load is due after it, whatever
/// the jitter drew.
fn longest_interval() -> Duration {
    super::LIST_INTERVAL.mul_f64(1.0 + Schedule::unseen().interval_jitter)
}

/// Frames until the overview's list was asked `count` times and settled; the clock moves on by
/// the list's longest interval first, so the next scheduled load is due.
fn next_listing(harness: &mut Harness<'_, Scene>, host: &Host, count: usize) {
    let open = overview_unit(StateFilter::Open);
    harness.state().clock.advance(longest_interval());
    step_until(harness, "the next listing", |_| asked(host, &open) >= count);
    settle(harness);
}

/// Regression (prl-feeds re-check, entry 10): a listing marked a push, the user read the pull
/// request on its page, and the detail matched the row, so the view did not move, the card's sync
/// returned before it looked at the page's reads, and the next listing took the row back: the mark
/// stayed. A mark the page read is cleared whether or not the read moved the row.
#[test]
fn a_detail_read_that_moves_nothing_clears_the_mark() {
    let open = overview_unit(StateFilter::Open);
    let host =
        Host::new(UnitAnswers::default().rows(&open, vec![row("acme/app", 1), row("acme/app", 2)]));
    let mut harness = page("lists-detail-read-clears", Setup::new(&[("gl", &host)]));
    settle(&mut harness);
    let rows = vec![pushed(row("acme/app", 1)), row("acme/app", 2)];
    host.answer(UnitAnswers::default().rows(&open, rows));
    next_listing(&mut harness, &host, 2);
    assert!(harness.state().card("gl").changes().is_changed("acme/app", 1), "the push");

    harness.state().clock.advance(Duration::from_secs(5));
    {
        let services = harness.state_mut().services();
        let before = services.lists.row(&pr("gl", 1)).expect("listed");
        let asked = services.wall_now();
        services.lists.learn_detail(
            &pr("gl", 1),
            pushed(row("acme/app", 1)),
            cv_runtime::lists::DetailBy::Page,
            asked,
        );
        let after = services.lists.row(&pr("gl", 1)).expect("listed");
        assert!(Arc::ptr_eq(&before, &after), "the read moved nothing");
    }
    harness.step();
    next_listing(&mut harness, &host, 3);
    let card = harness.state().card("gl");
    assert!(!card.changes().is_changed("acme/app", 1), "read on the page");
}

/// Regression (prl-feeds re-check, entry 6): a GitHub search row carries checks and line counts
/// but no head; the page's detail dropped them, and the next listing brought them back and marked
/// the row although nothing changed on the host.
#[test]
fn a_detail_read_leaves_no_mark_for_the_next_listing() {
    detail_read_then_listing("lists-detail-read-no-mark", Duration::ZERO);
}

/// Regression (prl-feeds fix round 2, review blocking 1): as above, but a comment moved the update
/// time one step without a commit; the detail dropped the checks and line counts over the
/// head-less search row, and the next listing, which carries the moved time, brought them back
/// and marked the row the user had just read.
#[test]
fn a_detail_read_after_a_comment_leaves_no_mark_for_the_next_listing() {
    detail_read_then_listing("lists-detail-read-comment-no-mark", Duration::from_secs(1));
}

/// A search row (checks and line counts, no head) is listed, the page reads its detail (a head,
/// no checks or line counts, the update time `moved` on), and the next listing shows the row as
/// the detail found it: the row is not marked, and it keeps its checks and the detail's head.
fn detail_read_then_listing(name: &str, moved: Duration) {
    let open = overview_unit(StateFilter::Open);
    let searched = PullRequestSummary {
        updated_at: Some(row("acme/app", 1).created_at),
        checks: Some(review_core::RunStatus::Succeeded),
        diff_stat: review_core::DiffStat::new(3, 1, 2),
        ..row("acme/app", 1)
    };
    let host = Host::new(UnitAnswers::default().rows(&open, vec![searched.clone()]));
    let mut harness = page(name, Setup::new(&[("gl", &host)]));
    settle(&mut harness);

    let commented =
        PullRequestSummary { updated_at: searched.updated_at.map(|at| at + moved), ..searched };
    host.answer(UnitAnswers::default().rows(&open, vec![commented.clone()]));
    harness.state().clock.advance(Duration::from_secs(5));
    {
        let services = harness.state_mut().services();
        let detail = PullRequestSummary {
            checks: None,
            diff_stat: review_core::DiffStat::default(),
            head_sha: Some("a".into()),
            ..commented
        };
        let asked = services.wall_now();
        services.lists.learn_detail(&pr("gl", 1), detail, cv_runtime::lists::DetailBy::Page, asked);
    }
    harness.step();
    next_listing(&mut harness, &host, 2);
    let card = harness.state().card("gl");
    assert!(!card.changes().is_changed("acme/app", 1), "nothing changed on the host");
    let row = harness.state().services.as_ref().and_then(|services| {
        services.lists.row(&pr("gl", 1)).map(|row| (row.checks, row.head_sha.clone()))
    });
    assert_eq!(row, Some((Some(review_core::RunStatus::Succeeded), Some("a".to_owned()))));
}

/// Regression (prl-feeds fix round 3, finding 1): a search row names no head, so the listing after
/// a push kept the head of the earlier page read while it took the new commit's checks and line
/// counts. The next detail read that stale head as proof of another commit and blanked them, and
/// the listing after it brought them back and marked the row the user had just read.
#[test]
fn a_detail_read_after_a_push_leaves_no_mark_for_the_next_listing() {
    let open = overview_unit(StateFilter::Open);
    let searched = PullRequestSummary {
        updated_at: Some(row("acme/app", 1).created_at),
        checks: Some(review_core::RunStatus::Succeeded),
        diff_stat: review_core::DiffStat::new(3, 1, 2),
        ..row("acme/app", 1)
    };
    let host = Host::new(UnitAnswers::default().rows(&open, vec![searched.clone()]));
    let mut harness = page("lists-detail-read-after-push", Setup::new(&[("gl", &host)]));
    settle(&mut harness);
    let read = |harness: &mut Harness<'_, Scene>, row: &PullRequestSummary, head: &str| {
        harness.state().clock.advance(Duration::from_secs(5));
        let services = harness.state_mut().services();
        let detail = PullRequestSummary {
            checks: None,
            diff_stat: review_core::DiffStat::default(),
            head_sha: Some(head.into()),
            ..row.clone()
        };
        let asked = services.wall_now();
        services.lists.learn_detail(&pr("gl", 1), detail, cv_runtime::lists::DetailBy::Page, asked);
        harness.step();
    };
    read(&mut harness, &searched, "a");

    let pushed = PullRequestSummary {
        updated_at: searched.updated_at.map(|at| at + Duration::from_secs(60)),
        checks: Some(review_core::RunStatus::Failed),
        diff_stat: review_core::DiffStat::new(9, 4, 5),
        ..searched
    };
    host.answer(UnitAnswers::default().rows(&open, vec![pushed.clone()]));
    next_listing(&mut harness, &host, 2);
    read(&mut harness, &pushed, "b");
    next_listing(&mut harness, &host, 3);
    let card = harness.state().card("gl");
    assert!(!card.changes().is_changed("acme/app", 1), "nothing changed since the page's read");
    let row = harness.state().services.as_ref().and_then(|services| {
        services.lists.row(&pr("gl", 1)).map(|row| (row.checks, row.diff_stat))
    });
    let current = (Some(review_core::RunStatus::Failed), review_core::DiffStat::new(9, 4, 5));
    assert_eq!(row, Some(current));
}

/// Regression (review of prl-switch, finding 4): a push reached the overview's card through the
/// Favorites card's answer; the overview's own answer time did not move, so it took the push as
/// its baseline and never marked it. A change no own write explains is marked on both.
#[test]
fn a_host_change_through_another_lists_answer_is_marked_on_both_cards() {
    let a = favorite_unit("acme/a");
    let rows = |row: PullRequestSummary| {
        let overview = vec![row.clone(), self::row("acme/app", 2)];
        UnitAnswers::default().rows(&overview_unit(StateFilter::Open), overview).rows(&a, vec![row])
    };
    let host = Host::new(rows(row("acme/a", 1)));
    let setup = Setup::new(&[("gl", &host)]).starring("gl", &["acme/a"]);
    let mut harness = page("lists-change-through-another-list", setup);
    settle(&mut harness);

    host.answer(rows(pushed(row("acme/a", 1))));
    harness.state().clock.advance(Duration::from_secs(5));
    harness.state_mut().apply(ListAction::RefreshCard(super::list_rows::FAVORITES_KEY.into()));
    step_until(&mut harness, "the lane's answer", |harness| {
        harness.state().favorite("acme/a").changes().is_changed("acme/a", 1)
    });
    harness.run_steps(2);
    let overview = harness.state().card("gl");
    assert!(overview.changes().is_changed("acme/a", 1), "the overview marks it too");

    // The overview's own answer brings the same push: the marks stay, the untouched row has none.
    let before = asked(&host, &overview_unit(StateFilter::Open));
    harness.state().clock.advance(Duration::from_secs(5));
    harness.state_mut().apply(ListAction::RefreshCard("gl".into()));
    step_until(&mut harness, "the overview's answer", |_| {
        asked(&host, &overview_unit(StateFilter::Open)) > before
    });
    settle(&mut harness);
    let (overview, lane) = (harness.state().card("gl"), harness.state().favorite("acme/a"));
    assert!(overview.changes().is_changed("acme/a", 1), "the mark stays on the overview");
    assert!(lane.changes().is_changed("acme/a", 1), "and on the lane");
    assert!(!overview.changes().is_changed("acme/app", 2), "an untouched row has none");
}

/// Regression (review of prl-switch, finding 5a): the rows of a unit evicted while the page was
/// hidden came back with its reload, each marked as changed although nothing changed. A unit that
/// was evicted and comes back is followed.
#[test]
fn rows_evicted_while_a_pull_request_was_open_come_back_unmarked() {
    let heavy = |repository: &str, number| PullRequestSummary {
        web_url: "x".repeat(700_000),
        ..row(repository, number)
    };
    let answers = UnitAnswers::default()
        .rows("mine:a", vec![heavy("acme/a", 1), heavy("acme/a", 2)])
        .rows("mine:b", vec![heavy("acme/b", 3), heavy("acme/b", 4)]);
    let host = Host { is_split: true, ..Host::new(answers) };
    let mut harness = page("lists-evicted-unmarked", Setup::new(&[("gl", &host)]));
    settle(&mut harness);
    let ctx = harness.ctx.clone();
    {
        let services = harness.state_mut().services();
        for _ in 0..3 {
            services.end_frame(&ctx);
        }
    }
    let evicted = |harness: &Harness<'_, Scene>| {
        let services = harness.state().services.as_ref().expect("made");
        let key = harness.state().card("gl").key().cloned().expect("a key");
        services
            .lists
            .view(&key)
            .is_some_and(|view| view.units.iter().any(|note| note.origin.is_none()))
    };
    assert!(evicted(&harness), "the hidden page's rows weigh more than the budget");

    step_until(&mut harness, "every row back", |harness| {
        harness.state().card("gl").rows().is_some_and(|rows| rows.len() == 4) && !evicted(harness)
    });
    settle(&mut harness);
    let card = harness.state().card("gl");
    for (repository, number) in [("acme/a", 1), ("acme/a", 2), ("acme/b", 3), ("acme/b", 4)] {
        assert!(!card.changes().is_changed(repository, number), "{repository} {number}");
    }
}

/// Regression (review of prl-switch, finding 2): the connection was saved twice while the page was
/// hidden, its stamp going A, B and back to A. The cards kept their keys, so no recipe was set
/// again, and the dropped lists froze: old rows, no load. The lists' count of dropped connections
/// is part of the cards' keys.
#[test]
fn a_connection_saved_twice_while_hidden_lists_again() {
    let a = favorite_unit("acme/a");
    let answers = |number| {
        UnitAnswers::default()
            .rows(&overview_unit(StateFilter::Open), vec![row("acme/app", number)])
            .rows(&a, vec![row("acme/a", number + 10)])
    };
    let host = Host::new(answers(1));
    let setup = Setup::new(&[("gl", &host)]).starring("gl", &["acme/a"]);
    let mut harness = page("lists-saved-twice", setup);
    settle(&mut harness);
    let ctx = harness.ctx.clone();
    {
        let services = harness.state_mut().services();
        let saved = services.connection("gl").cloned().expect("a connection");
        let edited = Connection { organizations: vec!["group".into()], ..saved.clone() };
        services.connections.upsert(edited).expect("the test profile keeps tokens");
        services.end_frame(&ctx);
        services.connections.upsert(saved).expect("the test profile keeps tokens");
        services.end_frame(&ctx);
    }
    host.answer(answers(2));
    step_until(&mut harness, "the new rows", |harness| {
        has(harness, "Change 2") && has(harness, "Change 12")
    });
    let numbers = |card: &ConnectionResult| -> Vec<u64> {
        card.rows().unwrap_or_default().iter().map(|row| row.number).collect()
    };
    assert_eq!(numbers(harness.state().card("gl")), [2], "the overview's card lists again");
    assert_eq!(numbers(harness.state().favorite("acme/a")), [12], "and so does the lane's");

    // The page's Retry reaches the list again.
    settle(&mut harness);
    let before = asked(&host, &overview_unit(StateFilter::Open));
    harness.state().clock.advance(Duration::from_secs(5));
    harness.state_mut().apply(ListAction::Retry);
    step_until(&mut harness, "the owner's reload", |_| {
        asked(&host, &overview_unit(StateFilter::Open)) > before
    });
    settle(&mut harness);
    let services = harness.state().services.as_ref().expect("made");
    let journal: Vec<&str> = services.lists.journal().collect();
    assert!(journal.iter().any(|line| line.contains(" user loaded")), "by the user: {journal:#?}");
}

/// Regression (review of prl-switch, finding 6): the header's Retry spoke of a failed card off
/// screen but only owed it a load. It reaches the failed cards: leased until their load landed,
/// asked by the user.
#[test]
fn the_headers_retry_reaches_a_failed_card_off_screen() {
    let open = overview_unit(StateFilter::Open);
    let many: Vec<PullRequestSummary> = (1..=30).map(|number| row("acme/app", number)).collect();
    let first = Host::new(UnitAnswers::default().rows(&open, many));
    let second = Host::new(UnitAnswers::default().failing(&open, network()));
    let setup = Setup {
        collapsed: vec!["gl-1".into()],
        ..Setup::new(&[("gl-1", &first), ("gl-2", &second)])
    };
    let dir = Arc::new(ScratchDir::new("lists-retry-off-screen"));
    let mut harness = page_in(dir, setup, [1280.0, 700.0]);
    settle(&mut harness);
    assert!(harness.state().card("gl-2").error().is_some(), "the second card failed");

    harness.state_mut().apply(ListAction::ToggleConnectionCard("gl-1".into()));
    step_until(&mut harness, "the first card's rows", |harness| {
        harness.state().card("gl-1").rows().is_some()
    });
    settle(&mut harness);
    harness.run_steps(3);
    let key = harness.state().card("gl-2").key().cloned().expect("a key");
    assert!(!harness.state().page.queries.leasing().is_leased(&key), "below the fold");
    assert!(has(&harness, "Pull requests: Not loaded"));
    let asked = second.asked().len();

    second.answer(UnitAnswers::default().rows(&open, vec![row("acme/app", 99)]));
    harness.state().clock.advance(Duration::from_secs(5));
    harness.state_mut().apply(ListAction::Retry);
    step_until(&mut harness, "the failed card's retry", |_| second.asked().len() > asked);
    settle(&mut harness);
    harness.run_steps(3);
    assert_eq!(second.asked().len(), asked + 1);
    assert!(!has(&harness, "Pull requests: Not loaded"));
    let services = harness.state().services.as_ref().expect("made");
    let journal: Vec<&str> = services.lists.journal().collect();
    assert!(
        journal.iter().any(|line| line.contains("gl-2") && line.contains(" user loaded")),
        "by the user: {journal:#?}"
    );
}

/// Regression (review of prl-switch, finding 6, the collapsed case): the header's Retry reaches a
/// failed card the user collapsed after it failed, as it reaches one below the fold.
#[test]
fn the_headers_retry_reaches_a_collapsed_failed_card() {
    let open = overview_unit(StateFilter::Open);
    let first = Host::new(UnitAnswers::default().rows(&open, vec![row("acme/app", 1)]));
    let second = Host::new(UnitAnswers::default().failing(&open, network()));
    let setup = Setup::new(&[("gl-1", &first), ("gl-2", &second)]);
    let mut harness = page("lists-retry-collapsed", setup);
    settle(&mut harness);
    assert!(harness.state().card("gl-2").error().is_some(), "the second card failed");

    harness.state_mut().apply(ListAction::ToggleConnectionCard("gl-2".into()));
    harness.run_steps(3);
    let key = harness.state().card("gl-2").key().cloned().expect("a key");
    assert!(!harness.state().page.queries.leasing().is_leased(&key), "collapsed");
    assert!(has(&harness, "Pull requests: Not loaded"));
    let asked = second.asked().len();

    second.answer(UnitAnswers::default().rows(&open, vec![row("acme/app", 99)]));
    harness.state().clock.advance(Duration::from_secs(5));
    harness.state_mut().apply(ListAction::Retry);
    step_until(&mut harness, "the failed card's retry", |_| second.asked().len() > asked);
    settle(&mut harness);
    harness.run_steps(3);
    assert_eq!(second.asked().len(), asked + 1);
    assert!(!has(&harness, "Pull requests: Not loaded"));
    let services = harness.state().services.as_ref().expect("made");
    let journal: Vec<&str> = services.lists.journal().collect();
    assert!(
        journal.iter().any(|line| line.contains("gl-2") && line.contains(" user loaded")),
        "by the user: {journal:#?}"
    );
}

/// Regression (review of prl-switch-fix): the owner's Refresh was in flight when the card was
/// collapsed; the page owed it again at once and asked a second time when the card was expanded.
/// The load that was in flight serves the ask.
#[test]
fn a_refresh_in_flight_serves_a_card_that_comes_back() {
    let open = overview_unit(StateFilter::Open);
    let answers = UnitAnswers::default().rows(&open, vec![row("acme/app", 1)]);
    let host = Host::new(answers.clone());
    let mut harness = page("lists-refresh-in-flight-back", Setup::new(&[("gl", &host)]));
    settle(&mut harness);
    let hold = Hold::default();
    host.answer(answers.held(&open, &hold));
    harness.state().clock.advance(Duration::from_secs(10));
    harness.state_mut().apply(ListAction::Retry);
    step_until(&mut harness, "the refresh", |_| asked(&host, &open) == 2);

    harness.state_mut().apply(ListAction::ToggleConnectionCard("gl".into()));
    harness.run_steps(3);
    hold.release();
    step_until(&mut harness, "the held answer", |harness| {
        let services = harness.state().services.as_ref().expect("made");
        services.lists.quiet() && services.background.running() == 0
    });
    harness.run_steps(2);
    harness.state_mut().apply(ListAction::ToggleConnectionCard("gl".into()));
    harness.run_steps(3);
    settle(&mut harness);
    assert_eq!(asked(&host, &open), 2, "the refresh that landed served the card");
}

/// Regression (review of prl-switch, finding 1, the owner's complaint): a collapsed card nobody
/// refreshes kept its old age in the page header while the card on screen was current. The slot
/// takes "Checked" and its age from the cards the page keeps current.
#[test]
fn the_page_slot_names_the_age_of_the_leased_cards() {
    let open = overview_unit(StateFilter::Open);
    let answers = || UnitAnswers::default().rows(&open, vec![row("acme/app", 1)]);
    let (gl, gh) = (Host::new(answers()), Host::new(answers()));
    let mut harness = page("lists-slot-leased-age", Setup::new(&[("gl", &gl), ("gh", &gh)]));
    settle(&mut harness);
    harness.state_mut().apply(ListAction::ToggleConnectionCard("gh".into()));
    harness.run_steps(2);

    harness.state().clock.advance(Duration::from_hours(3));
    step_until(&mut harness, "the open card's scheduled load", |_| asked(&gl, &open) == 2);
    settle(&mut harness);
    harness.run_steps(2);
    assert_eq!(asked(&gh, &open), 1, "the collapsed card is not refreshed");
    assert!(has(&harness, "Pull requests: Checked"), "the slot names the open card");
    assert!(!has(&harness, "Pull requests: Checked 3 h ago"), "not the collapsed one's age");
}

/// Regression (review of prl-switch, finding 7, the page's half): the owner's Refresh could not
/// start (the connection was held) and the page was left; the store took back the owner's want.
/// Back on the page, the card is asked by the owner again.
#[test]
fn an_owners_refresh_that_could_not_start_is_owed_again() {
    let open = overview_unit(StateFilter::Open);
    let host = Host::new(UnitAnswers::default().rows(&open, vec![row("acme/app", 1)]));
    let mut harness = page("lists-refresh-owed-again", Setup::new(&[("gl", &host)]));
    settle(&mut harness);
    let ctx = harness.ctx.clone();
    harness.state_mut().services().lists.hold("gl");
    harness.state().clock.advance(Duration::from_secs(10));
    harness.state_mut().apply(ListAction::Retry);
    harness.run_steps(2);
    assert_eq!(asked(&host, &open), 1, "held");
    {
        let services = harness.state_mut().services();
        for _ in 0..2 {
            services.end_frame(&ctx);
        }
        services.lists.release("gl");
    }
    step_until(&mut harness, "the owed refresh", |_| asked(&host, &open) == 2);
    settle(&mut harness);
    let services = harness.state().services.as_ref().expect("made");
    let journal: Vec<&str> = services.lists.journal().collect();
    assert!(journal.iter().any(|line| line.contains(" user loaded")), "by the user: {journal:#?}");
}

/// The app's frame while another page shows, as `App::catch_up_lists` and `list_pages::end_frame`
/// run it: the writes land, the page catches up with its views and keeps its lists, the frame ends.
fn hidden_frame(page: &mut PullRequestListPage, services: &mut Services, ctx: &egui::Context) {
    writes::land(services);
    page.catch_up(services);
    page.keep(services);
    services.end_frame(ctx);
}

/// Regression (review of prl-schedule, finding 12, part a): the overview behind another page kept
/// its Favorites lane's lists current after the lane was switched off in Settings, at every
/// interval, and its rows stayed in the title bar's search. A hidden lane keeps nothing.
#[test]
fn a_lane_switched_off_while_the_overview_is_hidden_keeps_no_list() {
    let a = favorite_unit("acme/a");
    let answers = UnitAnswers::default()
        .rows(&overview_unit(StateFilter::Open), Vec::new())
        .rows(&a, vec![row("acme/a", 1)]);
    let host = Host::new(answers);
    let setup = Setup::new(&[("gl", &host)]).starring("gl", &["acme/a"]);
    let mut harness = page("lists-lane-off-while-hidden", setup);
    settle(&mut harness);
    assert_eq!(asked(&host, &a), 1);
    let ctx = harness.ctx.clone();
    let Scene { services, page, clock, .. } = harness.state_mut();
    let services = services.as_mut().expect("made in the first frame");
    hidden_frame(page, services, &ctx);
    services.settings.favorites.is_lane_shown = false;
    clock.advance(longest_interval());
    kept_frames(clock, page, services, &ctx);
    assert_eq!(asked(&host, &a), 1, "the lane switched off keeps nothing");
    assert!(page.favorites.cards().is_empty(), "no lane row for the search");
}

/// Regression (review of prl-schedule, finding 12, part b): a repository unstarred while the
/// overview was hidden stayed in the lane's kept set until the overview showed again.
#[test]
fn a_repository_unstarred_while_the_overview_is_hidden_is_kept_no_more() {
    let (a, b) = (favorite_unit("acme/a"), favorite_unit("acme/b"));
    let answers = UnitAnswers::default()
        .rows(&overview_unit(StateFilter::Open), Vec::new())
        .rows(&a, vec![row("acme/a", 1)])
        .rows(&b, vec![row("acme/b", 2)]);
    let host = Host::new(answers);
    let setup = Setup::new(&[("gl", &host)]).starring("gl", &["acme/a", "acme/b"]);
    let mut harness = page("lists-unstar-while-hidden", setup);
    settle(&mut harness);
    assert_eq!((asked(&host, &a), asked(&host, &b)), (1, 1));
    let ctx = harness.ctx.clone();
    let Scene { services, page, clock, .. } = harness.state_mut();
    let services = services.as_mut().expect("made in the first frame");
    hidden_frame(page, services, &ctx);
    super::toggle_favorite(services, "gl", "acme/a");
    clock.advance(longest_interval());
    kept_frames(clock, page, services, &ctx);
    assert_eq!(asked(&host, &a), 1, "the unstarred repository is kept no more");
    assert_eq!(asked(&host, &b), 2, "the other star stays current");
}

/// Regression (review of prl-schedule, finding 21): with every card collapsed no card is leased,
/// nothing loads, and the page's slot named the oldest card's age with a Refresh that asked
/// nothing. An age from a card nobody leases never reaches the page's slot.
#[test]
fn a_page_with_no_card_leased_names_no_age() {
    let open = overview_unit(StateFilter::Open);
    let host = Host::new(UnitAnswers::default().rows(&open, vec![row("acme/app", 1)]));
    let mut harness = page("lists-no-card-leased", Setup::new(&[("gl", &host)]));
    settle(&mut harness);
    assert!(has(&harness, "Pull requests: Checked"), "the open card's age");
    harness.state_mut().apply(ListAction::ToggleConnectionCard("gl".into()));
    harness.run_steps(3);
    harness.state().clock.advance(Duration::from_hours(48));
    harness.run_steps(3);
    assert!(!has(&harness, "Pull requests: Checked"), "no age of a card nobody leases");

    harness.key_press(egui::Key::F5);
    harness.run_steps(3);
    assert_eq!(asked(&host, &open), 1, "F5 asks nothing of a collapsed card");
    assert!(!has(&harness, "Pull requests: Checked"));
}

/// Regression (review of prl-schedule, finding 29): `kept_frames` moved the clock on in every frame
/// that waited for a landing, so a landing that took long in real time (a loaded machine) let the
/// kept lists come due once more and the exact counts failed. The frames that wait leave the clock
/// alone: with the open list's answer held until its second ask, the clock moves exactly the eight
/// fixed frames' 2 s, however many frames wait for the landing.
#[test]
fn kept_frames_do_not_move_the_clock_while_a_load_flies() {
    let (open, merged) = (overview_unit(StateFilter::Open), overview_unit(StateFilter::Merged));
    let answers =
        UnitAnswers::default().rows(&open, vec![row("acme/app", 1)]).rows(&merged, Vec::new());
    let host = Host::new(answers.clone());
    let mut harness = page("lists-kept-frames-clock", Setup::new(&[("gl", &host)]));
    settle(&mut harness);
    harness.state_mut().services().settings.list_filters.state = StateFilter::Merged;
    settle(&mut harness);
    let hold = Hold::default();
    host.answer(answers.held(&open, &hold));

    let ctx = harness.ctx.clone();
    let Scene { services, page, clock, .. } = harness.state_mut();
    let services = services.as_mut().expect("made in the first frame");
    clock.advance(longest_interval());
    let release = {
        let (host, open) = (host.clone(), open.clone());
        std::thread::spawn(move || {
            cv_testkit::poll_until("the open list's second ask", || asked(&host, &open) == 2);
            hold.release();
        })
    };
    let before = clock.wall();
    kept_frames(clock, page, services, &ctx);
    release.join().expect("the release thread");
    assert_eq!(clock.wall().since(before), Duration::from_secs(2), "only the fixed frames move it");
    assert_eq!((asked(&host, &open), asked(&host, &merged)), (2, 2), "one load each");
}

/// Sets the overview's repository filter to `repository` of connection `gl`, or clears it, as the
/// picker does between two frames.
fn filter(harness: &mut Harness<'_, Scene>, repository: Option<&str>) {
    let filters = &mut harness.state_mut().services().settings.list_filters;
    filters.repository = repository.map(|key| ("gl".to_owned(), key.to_owned()));
}

/// The numbers of the rows the card of `gl` shows.
fn numbers(harness: &Harness<'_, Scene>) -> Option<Vec<u64>> {
    let rows = harness.state().card("gl").rows()?;
    Some(rows.iter().map(|row| row.number).collect())
}

/// A repository no row of the overview names is filtered on: its own list is asked at once, by
/// the user, and its rows show in the connection's card.
#[test]
fn a_repository_filter_lists_a_repository_outside_the_loaded_rows() {
    let web = favorite_unit("acme/web");
    let answers = UnitAnswers::default()
        .rows(&overview_unit(StateFilter::Open), vec![row("acme/app", 1)])
        .rows(&web, vec![row("acme/web", 7)]);
    let host = Host::new(answers);
    let mut harness = page("lists-filter-outside-rows", Setup::new(&[("gl", &host)]));
    settle(&mut harness);
    assert_eq!(asked(&host, &web), 0, "no list names the repository yet");

    harness.state().clock.advance(Duration::from_secs(5));
    filter(&mut harness, Some("acme/web"));
    step_until(&mut harness, "the repository's rows", |harness| has(harness, "Change 7"));
    settle(&mut harness);
    assert_eq!(asked(&host, &web), 1);
    assert_eq!(numbers(&harness), Some(vec![7]));
    let services = harness.state().services.as_ref().expect("made");
    let lines = loads(services, &web);
    assert!(lines.len() == 1 && lines[0].contains(" user loaded"), "by the user: {lines:?}");
}

/// The overview's two units come due by age: the first one's load is held, the second waits for
/// the stagger on the stopped clock. The filter set then loads its repository at once, by the
/// user, before the due unit starts and while the other load still flies.
#[test]
fn a_filter_set_during_a_load_loads_that_repository_next() {
    let web = favorite_unit("acme/web");
    let answers = UnitAnswers::default()
        .rows("mine:a", vec![row("acme/a", 1)])
        .rows("mine:b", vec![row("acme/b", 2)])
        .rows(&web, vec![row("acme/web", 7)]);
    let host = Host { is_split: true, ..Host::new(answers.clone()) };
    let mut harness = page("lists-filter-during-load", Setup::new(&[("gl", &host)]));
    settle(&mut harness);
    let hold = Hold::default();
    host.answer(answers.held("mine:a", &hold).held("mine:b", &hold));
    let overview = |host: &Host| asked(host, "mine:a") + asked(host, "mine:b");
    harness.state().clock.advance(longest_interval());
    step_until(&mut harness, "the first due load", |_| overview(&host) == 3);
    harness.run_steps(3);
    assert_eq!(overview(&host), 3, "the second due unit waits for the stagger");

    filter(&mut harness, Some("acme/web"));
    step_until(&mut harness, "the repository's rows", |harness| has(harness, "Change 7"));
    // The stopped clock holds the due unit; the journal says the filter's list was the user's.
    assert_eq!(overview(&host), 3, "the due unit still waits for the stagger");
    let services = harness.state().services.as_ref().expect("made");
    let lines = loads(services, &web);
    assert!(lines.len() == 1 && lines[0].contains(" user loaded"), "by the user: {lines:?}");

    hold.release();
    harness.state().clock.advance(Duration::from_secs(1));
    step_until(&mut harness, "the due unit's load", |_| overview(&host) == 4);
    settle(&mut harness);
    assert_eq!(asked(&host, &web), 1);
}

/// Regression (review of prl-interest-a): the filter's list answers no rows. The card says so and
/// offers to clear the filters, which brings the overview's rows back.
#[test]
fn an_empty_filter_list_offers_to_clear_the_filters() {
    use cv_testkit::Clicks;
    use egui::accesskit::Role;

    let web = favorite_unit("acme/web");
    let answers = UnitAnswers::default()
        .rows(&overview_unit(StateFilter::Open), vec![row("acme/app", 1)])
        .rows(&web, Vec::new());
    let host = Host::new(answers);
    let mut harness = page("lists-filter-empty", Setup::new(&[("gl", &host)]));
    settle(&mut harness);
    filter(&mut harness, Some("acme/web"));
    step_until(&mut harness, "the empty note", |harness| {
        has(harness, "No pull requests in acme/web in this view.")
    });
    assert!(!has(&harness, "Change 1"), "the filter's card, not the overview's");

    harness.click_at(harness.get_by_role_and_label(Role::Button, "Clear filters").rect());
    step_until(&mut harness, "the overview's rows", |harness| has(harness, "Change 1"));
    let filters = &harness.state().services.as_ref().expect("made").settings.list_filters;
    assert_eq!(filters.repository, None);
    assert_eq!(numbers(&harness), Some(vec![1]));
}

/// Regression (review of prl-interest-a): while the filter showed, the picker offered only the
/// filtered repository, the connection's loaded rows being on its own card aside. They stay offered.
#[test]
fn the_picker_keeps_the_loaded_repositories_while_a_filter_is_set() {
    use cv_testkit::Clicks;

    let web = favorite_unit("acme/web");
    let answers = UnitAnswers::default()
        .rows(&overview_unit(StateFilter::Open), vec![row("acme/app", 1), row("acme/other", 2)])
        .rows(&web, vec![row("acme/web", 7)]);
    let host = Host::new(answers);
    let mut harness = page("lists-filter-picker-rows", Setup::new(&[("gl", &host)]));
    settle(&mut harness);
    filter(&mut harness, Some("acme/web"));
    step_until(&mut harness, "the repository's rows", |harness| has(harness, "Change 7"));
    settle(&mut harness);

    harness.click_at(harness.get_by_label("Repository: acme/web").rect());
    harness.run_steps(2);
    let count = |label: &str| harness.query_all_by_label(label).count();
    assert_eq!((count("acme/app  ·  gl"), count("acme/other  ·  gl")), (1, 1));
}

/// Regression (review of prl-interest-a): a state switch moved the filter's list into the other
/// state's background set, and clearing the filter left it there: it was kept current until the
/// next switch. A filter that goes leaves no list kept in any state.
#[test]
fn a_filter_cleared_after_a_state_switch_keeps_no_list() {
    let (web_open, web_merged) = (
        favorite_unit("acme/web"),
        favorite_unit_of("acme/web", PullRequestScope::Visible, StateFilter::Merged),
    );
    let open = overview_unit(StateFilter::Open);
    let answers = UnitAnswers::default()
        .rows(&open, vec![row("acme/app", 1)])
        .rows(&overview_unit(StateFilter::Merged), Vec::new())
        .rows(&web_open, vec![row("acme/web", 7)])
        .rows(&web_merged, Vec::new());
    let host = Host::new(answers);
    let mut harness = page("lists-filter-cleared-after-switch", Setup::new(&[("gl", &host)]));
    settle(&mut harness);
    filter(&mut harness, Some("acme/web"));
    step_until(&mut harness, "the repository's rows", |harness| has(harness, "Change 7"));
    settle(&mut harness);
    harness.state_mut().services().settings.list_filters.state = StateFilter::Merged;
    settle(&mut harness);
    filter(&mut harness, None);
    settle(&mut harness);
    let other = harness.state().page.queries.leasing().other();
    assert!(other.iter().all(|key| key.repository.is_none()), "no filter's list in the background");

    let ctx = harness.ctx.clone();
    let Scene { services, page, clock, .. } = harness.state_mut();
    let services = services.as_mut().expect("made in the first frame");
    hidden_frame(page, services, &ctx);
    clock.advance(longest_interval());
    kept_frames(clock, page, services, &ctx);
    assert_eq!(asked(&host, &open), 2, "the other state's card stays current");
    assert_eq!((asked(&host, &web_open), asked(&host, &web_merged)), (1, 1), "the filter's do not");
}

/// Regression (review of prl-interest-a): a row the user saw in the filter's card stayed marked
/// on the connection's own card, which syncs aside, and showed marked once the filter went.
#[test]
fn a_row_seen_under_the_filter_is_not_marked_once_it_is_cleared() {
    let (open, web) = (overview_unit(StateFilter::Open), favorite_unit("acme/web"));
    let rows = |listed: PullRequestSummary| {
        let overview = vec![listed.clone(), row("acme/app", 1)];
        UnitAnswers::default().rows(&open, overview).rows(&web, vec![listed])
    };
    let host = Host::new(rows(row("acme/web", 7)));
    let mut harness = page("lists-filter-seen", Setup::new(&[("gl", &host)]));
    settle(&mut harness);
    filter(&mut harness, Some("acme/web"));
    step_until(&mut harness, "the repository's rows", |harness| has(harness, "Change 7"));
    settle(&mut harness);

    host.answer(rows(pushed(row("acme/web", 7))));
    harness.state().clock.advance(Duration::from_secs(5));
    harness.state_mut().apply(ListAction::RefreshCard("gl".into()));
    step_until(&mut harness, "the push", |harness| {
        harness.state().card("gl").changes().is_changed("acme/web", 7)
    });
    harness.run_steps(2);
    let own = |harness: &Harness<'_, Scene>| {
        let mut cards = harness.state().page.queries.cards_and_own();
        let own = cards.find(|card| card.key().is_some_and(|key| key.repository.is_none()));
        own.expect("the connection's own card").changes().is_changed("acme/web", 7)
    };
    assert!(own(&harness), "the own card marks the push too");

    let at = harness.query_all_by_label_contains("Change 7").next().expect("the row").rect();
    harness.hover_at(at.center());
    step_until(&mut harness, "the row seen", |harness| {
        !harness.state().card("gl").changes().is_changed("acme/web", 7)
    });
    assert!(!own(&harness), "seen on the own card too");
    filter(&mut harness, None);
    step_until(&mut harness, "the overview's rows", |harness| has(harness, "Change 1"));
    assert!(!harness.state().card("gl").changes().is_changed("acme/web", 7));
}

/// Removing the filter drops its list's lease and shows the connection's own list again; the
/// rows the filter's list brought stay in the lists' table.
#[test]
fn removing_the_filter_drops_its_list_and_keeps_the_rows() {
    let web = favorite_unit("acme/web");
    let answers = UnitAnswers::default()
        .rows(&overview_unit(StateFilter::Open), vec![row("acme/app", 1)])
        .rows(&web, vec![row("acme/web", 7)]);
    let host = Host::new(answers);
    let mut harness = page("lists-filter-removed", Setup::new(&[("gl", &host)]));
    settle(&mut harness);
    filter(&mut harness, Some("acme/web"));
    step_until(&mut harness, "the repository's rows", |harness| has(harness, "Change 7"));
    settle(&mut harness);
    let filtered = harness.state().card("gl").key().cloned().expect("the filter's list");
    assert_eq!(filtered.repository.as_deref(), Some("acme/web"));

    filter(&mut harness, None);
    step_until(&mut harness, "the overview's rows", |harness| has(harness, "Change 1"));
    settle(&mut harness);
    assert_eq!(numbers(&harness), Some(vec![1]));
    let leasing = harness.state().page.queries.leasing();
    assert!(!leasing.is_leased(&filtered), "the filter's list lost its lease");
    let services = harness.state().services.as_ref().expect("made");
    let web_row =
        PullRequestKey { connection_id: "gl".into(), repository_key: "acme/web".into(), number: 7 };
    assert!(services.lists.row(&web_row).is_some(), "its rows stay in the table");
    assert_eq!(asked(&host, &web), 1);
}

/// Under a role, the filter on a starred repository names the Favorites lane's list of it: one
/// key, one recipe. The store's content does not move when the overview's card joins the lane: the
/// list keeps its one unit and its rows, and only that unit is asked again, by the user.
#[test]
fn a_starred_repository_under_a_role_filter_keeps_one_recipe() {
    let role = PullRequestScope::CreatedByMe;
    let lane = shared_unit("acme/app", role, StateFilter::Open);
    let mine = ask_unit(&super::queries::ask(role, StateFilter::Open, None)).id.to_string();
    let answers =
        || UnitAnswers::default().rows(&mine, Vec::new()).rows(&lane, vec![row("acme/app", 3)]);
    let host = Host { ranks_stars: true, ..Host::new(answers()) };
    let setup = Setup::new(&[("gl", &host)]).starring("gl", &["acme/app"]);
    let mut harness = page("lists-filter-starred-role", setup);
    harness.step();
    harness.state_mut().services().settings.list_filters.scope = role;
    settle(&mut harness);
    let lane_key = harness.state().favorite("acme/app").key().cloned().expect("the lane's list");
    let content = |harness: &Harness<'_, Scene>| {
        let services = harness.state().services.as_ref().expect("made");
        let view = services.lists.view(&lane_key).expect("the lane's list");
        let units: Vec<String> = view.units.iter().map(|note| note.id.to_string()).collect();
        let rows: Vec<u64> = view.rows.iter().map(|row| row.number).collect();
        (units, rows)
    };
    assert_eq!(content(&harness), (vec![lane.clone()], vec![3]));
    let asked_before = host.asked().len();

    let hold = Hold::default();
    host.answer(answers().held(&lane, &hold));
    filter(&mut harness, Some("acme/app"));
    step_until(&mut harness, "the user's load of the shared list", |_| asked(&host, &lane) == 2);
    assert_eq!(harness.state().card("gl").key(), Some(&lane_key), "the lane's list");
    assert_eq!(content(&harness), (vec![lane.clone()], vec![3]), "one recipe, the same rows");
    hold.release();
    settle(&mut harness);
    // Read once every leased list settled: an ask of another unit started by the same frames is
    // on record by then.
    assert_eq!(host.asked()[asked_before..], *std::slice::from_ref(&lane), "only the shared unit");
    assert_eq!(numbers(&harness), Some(vec![3]));
}

/// The Repositories page's cached list feeds the picker: each repository once, beside those of
/// the loaded rows, and its last entry opens the Repositories page. Opening it sends nothing; a
/// repository no row names can be picked and loads.
#[test]
fn a_repository_without_loaded_rows_can_be_picked() {
    use cv_testkit::Clicks;
    use egui::accesskit::Role;

    use super::filters::BROWSE_REPOSITORIES;

    let web = favorite_unit("acme/web");
    let answers = UnitAnswers::default()
        .rows(&overview_unit(StateFilter::Open), vec![row("acme/app", 1)])
        .rows(&web, vec![row("acme/web", 7)]);
    let host = Host::new(answers);
    let mut harness = page("lists-filter-picked", Setup::new(&[("gl", &host)]));
    settle(&mut harness);
    let before = host.asked().len();
    // Opened on an empty cache it lists the loaded rows' repositories and asks for no more.
    harness.click_at(harness.get_by_label("Repository: All repositories").rect());
    harness.run_steps(2);
    assert!(has(&harness, "acme/app  ·  gl"));
    wait_for_background(&mut harness);
    assert_eq!(host.asked().len(), before, "an empty cache sends no request, a listing neither");
    // The open picker reads the cache each frame.
    cache_repositories(&mut harness, &["acme/web", "acme/app"]);
    harness.run_steps(2);
    let count = |label: &str| harness.query_all_by_label(label).count();
    assert_eq!((count("acme/app  ·  gl"), count("acme/web  ·  gl")), (1, 1));
    let browse = harness.get_by_role_and_label(Role::MenuItem, BROWSE_REPOSITORIES).rect();
    assert!(browse.top() >= harness.get_by_label("acme/web  ·  gl").rect().bottom());
    assert!(browse.top() >= harness.get_by_label("acme/app  ·  gl").rect().bottom());
    wait_for_background(&mut harness);
    assert_eq!(host.asked().len(), before, "the picker sends no request, a listing neither");

    harness.click_at(harness.get_by_label("acme/web  ·  gl").rect());
    step_until(&mut harness, "the picked repository's rows", |harness| has(harness, "Change 7"));
    settle(&mut harness);
    assert_eq!(asked(&host, &web), 1);

    harness.click_at(harness.get_by_label("Repository: acme/web").rect());
    harness.run_steps(2);
    harness.click_at(harness.get_by_role_and_label(Role::MenuItem, BROWSE_REPOSITORIES).rect());
    harness.run_steps(2);
    let route = harness.state_mut().navigator.take().0.map(|request| request.route);
    assert_eq!(route, Some(cv_runtime::route::Route::Repositories));
}

/// Steps the page until no background work runs: an ask a frame started is on record then.
fn wait_for_background(harness: &mut Harness<'_, Scene>) {
    step_until(harness, "no background work", |harness| {
        harness.state().services.as_ref().is_some_and(|it| it.background.running() == 0)
    });
}

/// Puts `repositories` into the Repositories page's cached answer for connection `gl`, which the
/// repository picker offers, each with its web address on the host.
fn cache_repositories(harness: &mut Harness<'_, Scene>, repositories: &[&str]) {
    let repository = |key: &str| RepositoryInfo {
        key: key.to_owned(),
        name: key.rsplit('/').next().unwrap_or(key).to_owned(),
        description: None,
        web_url: format!("https://gitlab.example.com/{key}"),
        default_branch: None,
    };
    let services = harness.state_mut().services();
    let connection = services.connection("gl").expect("a connection").clone();
    let cached: Vec<RepositoryInfo> = repositories.iter().map(|key| repository(key)).collect();
    let now = services.now();
    services.cache.put(&crate::repositories::unsearched_key(&connection), cached, now);
}

/// Opens the repository picker and picks `repository` of connection `gl`, frame by frame until
/// the frame the pick took effect in.
fn pick(harness: &mut Harness<'_, Scene>, repository: &str) {
    use cv_testkit::Clicks;

    harness.click_at(harness.get_by_label_contains("Repository: ").rect());
    harness.run_steps(2);
    harness.click_at(harness.get_by_label(&format!("{repository}  ·  gl")).rect());
    step_until(harness, "the pick", |harness| {
        let services = harness.state().services.as_ref().expect("made");
        services.settings.list_filters.repository.as_ref().is_some_and(|(_, key)| key == repository)
    });
}

/// The ranks the store's facts give the units of the list of `key`.
fn ranks(harness: &Harness<'_, Scene>, key: &ListKey) -> Vec<Rank> {
    harness.state().services.as_ref().expect("made").lists.ranks_for_test(key)
}

fn not_found() -> ProviderError {
    ProviderError::Status { status: 404, path: "/list".into(), body: String::new() }
}

/// Regression (second review of prl-interest-a, entries 1, 5 and 13): under a role the filter's
/// card on a repository the host answers 404 for said a failed load with "Retry" and "Check
/// connection", neither of which can help. It says "Repository not found" with "Open
/// repositories" under every role ("All" among them), and offers no star to remove.
#[test]
fn a_gone_repository_under_a_role_filter_says_so() {
    let roles = [
        PullRequestScope::Visible,
        PullRequestScope::CreatedByMe,
        PullRequestScope::ReviewRequested,
    ];
    for role in roles {
        let gone = favorite_unit_of("acme/gone", role, StateFilter::Open);
        let mine = ask_unit(&super::queries::ask(role, StateFilter::Open, None)).id.to_string();
        let answers = UnitAnswers::default()
            .rows(&mine, vec![row("acme/app", 1)])
            .failing(&gone, not_found());
        let host = Host::new(answers);
        let repository = Some(("gl".to_owned(), "acme/gone".to_owned()));
        let filters = ListFilters { scope: role, repository, ..ListFilters::default() };
        let setup = Setup { filters, ..Setup::new(&[("gl", &host)]) };
        let mut harness = page(&format!("lists-filter-gone-{}", role.name()), setup);
        settle(&mut harness);
        let state = freshness(harness.state().card("gl"));
        assert!(
            matches!(state, Some(card_freshness::CardFreshness::NotFound { star: None, .. })),
            "{role:?}: {state:?}"
        );
        // The card's chip and its note say it alike.
        let any = |label: &str| harness.query_all_by_label_contains(label).next().is_some();
        assert!(any("Repository not found"), "{role:?}");
        assert!(any("Open repositories"), "{role:?}");
        for offer in ["Retry", "Check connection", "Remove star"] {
            assert!(!any(offer), "{role:?} offers {offer}");
        }
    }
}

/// Regression (review of prl-interest-a-fix2): beside another connection's 5xx the header said
/// "Partly failed", and the gone filtered repository's line behind "Show" offered "Retry", which
/// cannot bring it back. Its line offers no Retry; its button "Open repositories" leads to the
/// repositories; "Retry all" leaves it out and still retries the other connection.
#[test]
fn a_gone_filtered_repository_beside_another_failure_offers_no_retry() {
    use cv_testkit::Clicks;
    use cv_widgets::freshness::{ChipAction, SourceAction};
    use egui::accesskit::Role;

    use super::queries::sources::WayOut;

    let open = overview_unit(StateFilter::Open);
    let gone = favorite_unit("acme/gone");
    let gl = Host::new(
        UnitAnswers::default().rows(&open, vec![row("acme/app", 1)]).failing(&gone, not_found()),
    );
    let unavailable =
        ProviderError::Status { status: 503, path: "/list".into(), body: String::new() };
    let gh = Host::new(UnitAnswers::default().failing(&open, unavailable));
    let repository = Some(("gl".to_owned(), "acme/gone".to_owned()));
    let filters = ListFilters { repository, ..ListFilters::default() };
    let setup = Setup { filters, ..Setup::new(&[("gl", &gl), ("gh", &gh)]) };
    let mut harness = page("lists-filter-gone-beside-failure", setup);
    settle(&mut harness);

    let cards = harness.state().page.queries.cards();
    let state = card_freshness::page_slot(cards.iter(), &Moment::at(START));
    let Some(card_freshness::CardFreshness::PartlyFailed { lines, .. }) = &state else {
        panic!("partly failed: {state:?}");
    };
    let line = |name: &str| lines.iter().find(|line| line.name == name).expect("a line");
    let gone_line = line(&gone);
    let way = SourceAction::OpenRepositories;
    assert_eq!(gone_line.action, way, "no Retry for a gone repository");
    assert_eq!(gone_line.way, Some(WayOut::OpenRepositories(Some("gl".into()))), "its connection");
    let opens = format!("Open repositories {}", gone_line.name);
    assert_eq!(line(&open).action, SourceAction::Retry, "the other connection's");
    let state = state.as_ref().expect("a state");
    let Some(WayOut::Retry(units)) = state.way_out(ChipAction::RetryAll) else {
        panic!("Retry all retries");
    };
    let retried: Vec<&str> = units.iter().map(|unit| unit.connection.id.as_str()).collect();
    assert_eq!(retried, ["gh"], "only the other connection's unit");

    harness.click_at(harness.get_by_role_and_label(Role::Button, "Show Pull requests").rect());
    harness.run_steps(2);
    harness.click_at(harness.get_by_role_and_label(Role::Button, &opens).rect());
    harness.run_steps(2);
    let route = harness.state_mut().navigator.take().0.map(|request| request.route);
    let connection = cv_runtime::route::Route::Connection { connection_id: "gl".into() };
    assert_eq!(route, Some(connection), "the line's button opens its connection's repositories");
}

/// Regression (second review of round a's fix, entries 1 and 5): with the lane shown and the filter
/// on a starred repository, the filter's card and the lane's card hold one list, and the header
/// counted and named its one unit twice: "3 of 3 not updated" where two sources failed. It counts
/// the unit once, and the gone repository's line keeps the lane's "Remove star". Read from what
/// the page drew (review of round b's last round, entry 12): a copy of the page's line proved
/// nothing about the page.
#[test]
fn a_filter_on_a_starred_repository_counts_its_unit_once_in_the_header() {
    use cv_testkit::Clicks;
    use egui::accesskit::Role;

    let open = overview_unit(StateFilter::Open);
    let app = favorite_unit("acme/app");
    let gl = Host::new(
        UnitAnswers::default().rows(&open, vec![row("acme/lib", 1)]).failing(&app, not_found()),
    );
    let refused = ProviderError::Status { status: 401, path: "/list".into(), body: String::new() };
    let gh = Host::new(UnitAnswers::default().failing(&open, refused));
    let repository = Some(("gl".to_owned(), "acme/app".to_owned()));
    let filters = ListFilters { repository, ..ListFilters::default() };
    let setup =
        Setup { filters, ..Setup::new(&[("gl", &gl), ("gh", &gh)]) }.starring("gl", &["acme/app"]);
    let mut harness = page("lists-filter-starred-once", setup);
    settle(&mut harness);
    assert_eq!(harness.state().card("gl").key(), harness.state().favorite("acme/app").key());

    assert!(has(&harness, "Pull requests: 2 of 2 not updated"), "one unit each");
    harness.click_at(harness.get_by_role_and_label(Role::Button, "Show Pull requests").rect());
    harness.run_steps(2);
    let lines = |label: &str| harness.query_all_by_role_and_label(Role::Button, label).count();
    assert_eq!(lines(&format!("Remove star {app}")), 1, "the lane's way out, once");
    assert_eq!(lines(&format!("Retry {app}")), 0, "no retry of a gone repository");
}

/// The loading half of entries 1 and 5: while the starred repository under the filter loads its
/// first answer, the header says "Loading 1 of 2" and names it once.
#[test]
fn a_filter_on_a_loading_starred_repository_names_it_once() {
    let open = overview_unit(StateFilter::Open);
    let app = favorite_unit("acme/app");
    let hold = Hold::default();
    let gl =
        Host::new(UnitAnswers::default().rows(&open, vec![row("acme/lib", 1)]).held(&app, &hold));
    let gh = Host::new(UnitAnswers::default().rows(&open, vec![row("other/repo", 9)]));
    let repository = Some(("gl".to_owned(), "acme/app".to_owned()));
    let filters = ListFilters { repository, ..ListFilters::default() };
    let setup =
        Setup { filters, ..Setup::new(&[("gl", &gl), ("gh", &gh)]) }.starring("gl", &["acme/app"]);
    // Tall enough for every card on screen beside the two skeletons.
    let dir = Arc::new(ScratchDir::new("lists-filter-starred-loading"));
    let mut harness = page_in(dir, setup, [1280.0, 1600.0]);
    step_until(&mut harness, "the other connection's rows", |harness| {
        harness.state().card("gh").rows().is_some() && asked(&gl, &app) == 1
    });
    harness.step();

    assert!(has(&harness, "Pull requests: Loading 1 of 2"), "the header names it once");
    hold.release();
}

/// Regression (second review of round a's fix, entry 2): every card built for a list set its
/// recipe, so the filter's card on a starred repository planned the lane's list again; a provider
/// whose plan for that ask changed meanwhile rewrote the shared entry, and the lane's unit left
/// with its rows. A card plans only a list without a final recipe: one key, one final plan, and
/// the second card's provider call (for its units' APIs) leaves the entry's saved form as it was.
#[test]
fn a_pick_keeps_the_recipe_another_card_planned() {
    let app = favorite_unit_of("acme/app", PullRequestScope::CreatedByMe, StateFilter::Open);
    let mine =
        ask_unit(&super::queries::ask(PullRequestScope::CreatedByMe, StateFilter::Open, None));
    let answers = UnitAnswers::default()
        .rows(mine.id.as_str(), vec![row("acme/lib", 1)])
        .rows(&app, vec![row("acme/app", 3)]);
    let host = Host::new(answers);
    let filters = ListFilters { scope: PullRequestScope::CreatedByMe, ..ListFilters::default() };
    let setup = Setup { filters, ..Setup::new(&[("gl", &host)]) }.starring("gl", &["acme/app"]);
    let mut harness = page("lists-filter-keeps-recipe", setup);
    settle(&mut harness);
    let lane_key = harness.state().favorite("acme/app").key().cloned().expect("the lane's list");
    let moved = |harness: &Harness<'_, Scene>| {
        let services = harness.state().services.as_ref().expect("made in the first frame");
        (host.plans(), services.lists.entry_content(&lane_key))
    };
    let (plans, content) = moved(&harness);

    *host.replans.lock().unwrap_or_else(PoisonError::into_inner) = true;
    pick(&mut harness, "acme/app");
    settle(&mut harness);
    assert_eq!(harness.state().card("gl").key(), Some(&lane_key), "the second card");
    assert_eq!(
        moved(&harness),
        (plans + 1, content),
        "the provider is asked once (the second card's units' APIs) and the entry's saved form \
         does not move"
    );
    let services = harness.state().services.as_ref().expect("made");
    let view = services.lists.view(&lane_key).expect("the lane's list");
    let units: Vec<String> = view.units.iter().map(|note| note.id.to_string()).collect();
    assert_eq!(units, [app], "the lane's recipe stays");
    let rows = |card: &ConnectionResult| card.rows().map(<[PullRequestSummary]>::len);
    assert_eq!(rows(harness.state().favorite("acme/app")), Some(1), "the lane keeps its rows");
    assert_eq!(rows(harness.state().card("gl")), Some(1), "the filter's card shows them");
}

/// The unit ids of the recipe the lists hold for `key`.
fn recipe(harness: &Harness<'_, Scene>, key: &ListKey) -> Vec<String> {
    let services = harness.state().services.as_ref().expect("made");
    let view = services.lists.view(key).expect("planned");
    view.units.iter().map(|note| note.id.to_string()).collect()
}

/// The answers of the overview in "Created by me": its units before and after the login
/// ([`created_unit`], the unit under "All") answer row 1 of `acme/app`, whose author is the
/// [`LOGIN`].
fn created_by_me_answers() -> UnitAnswers {
    UnitAnswers::default()
        .rows(&created_unit(), vec![row("acme/app", 1)])
        .rows(&overview_unit(StateFilter::Open), vec![row("acme/app", 1)])
}

/// The setup of the overview in "Created by me" on `host`, which answers
/// [`created_by_me_answers`] and the login unit.
fn created_by_me(host: &Host) -> Setup {
    host.answer(created_by_me_answers().rows(LOGIN_UNIT, Vec::new()));
    let filters = ListFilters { scope: PullRequestScope::CreatedByMe, ..ListFilters::default() };
    Setup { filters, ..Setup::new(&[("gl", host)]) }
}

/// The key of the list the overview's card of `gl` shows.
fn card_key(harness: &Harness<'_, Scene>) -> ListKey {
    harness.state().card("gl").key().cloned().expect("the card's list")
}

/// The list of `key` has a final recipe of this run.
fn is_final(harness: &Harness<'_, Scene>, key: &ListKey) -> bool {
    let services = harness.state().services.as_ref().expect("made in the first frame");
    services.lists.has_final_recipe(key)
}

/// Steps the page until it shows row 1 of `acme/app`.
fn until_the_row_shows(harness: &mut Harness<'_, Scene>) {
    step_until(harness, "the row", |harness| {
        harness.state().services.is_some() && has(harness, "Change 1")
    });
}

/// A rebuilt card keeps its list's recipe while the provider's plan is not final (GitHub before
/// it knows the login), takes the final plan once the login answered, and keeps that one: a later
/// plan of the same ask (`replans`) rewrites nothing. Before round c a card planned only a list
/// without a recipe, so the list kept its first plan for the life of its entry.
#[test]
fn a_rebuilt_card_keeps_the_recipe_until_the_plan_is_final() {
    let host = Host::default();
    host.knows_login(false);
    let setup = created_by_me(&host);
    let hold = Hold::default();
    host.answer(created_by_me_answers().rows(LOGIN_UNIT, Vec::new()).held(LOGIN_UNIT, &hold));
    let mut harness = page("lists-rebuilt-final-plan", setup);
    until_the_row_shows(&mut harness);
    let key = card_key(&harness);
    let rebuild = |harness: &mut Harness<'_, Scene>| {
        for state in [StateFilter::Merged, StateFilter::Open] {
            harness.state_mut().services().settings.list_filters.state = state;
            step_until(harness, "the card rebuilt", |harness| {
                harness.state().card("gl").key().is_some_and(|key| key.state == state)
            });
        }
    };
    rebuild(&mut harness);
    assert_eq!(recipe(&harness, &key), [created_unit().as_str(), LOGIN_UNIT], "not final yet");

    hold.release();
    settle(&mut harness);
    let shared = overview_unit(StateFilter::Open);
    assert_eq!(recipe(&harness, &key), std::slice::from_ref(&shared), "the final plan");

    *host.replans.lock().unwrap_or_else(PoisonError::into_inner) = true;
    rebuild(&mut harness);
    settle(&mut harness);
    assert_eq!(recipe(&harness, &key), [shared], "planned once");
    assert!(has(&harness, "Change 1"), "the card's rows stay");
}

/// A list planned before the login keeps no search of its own once the login is known: its card
/// stays, the page plans the list again in the frame after the login answered, and the next loads
/// ask the shared recipe's unit. Here the login answers while the early search still runs, as on
/// GitHub at a start without a saved recipe: the final plan lands during the first load, the
/// early search's answer is dropped, and the shared unit loads once. A refresh asks it once more.
#[test]
fn a_list_planned_before_the_login_takes_the_shared_recipe_once_it_is_known() {
    let host = Host::default();
    host.knows_login(false);
    let setup = created_by_me(&host);
    let (waiting, shared) = (created_unit(), overview_unit(StateFilter::Open));
    let hold = Hold::default();
    host.answer(created_by_me_answers().rows(LOGIN_UNIT, Vec::new()).held(&waiting, &hold));
    let mut harness = page("lists-login-shared-recipe", setup);
    step_until(&mut harness, "the final plan during the first load", |harness| {
        harness.state().services.is_some() && is_final(harness, &card_key(harness))
    });
    settle(&mut harness);
    assert_eq!((asked(&host, &waiting), asked(&host, &shared)), (1, 1), "{:?}", host.asked());
    assert!(has(&harness, "Change 1"), "the shared unit's row");

    hold.release();
    step_until(&mut harness, "the early search's answer", |harness| {
        harness.state().services.as_ref().is_some_and(|services| services.background.running() == 0)
    });
    harness.state_mut().apply(ListAction::RefreshCard("gl".into()));
    settle(&mut harness);
    assert_eq!(
        (asked(&host, &waiting), asked(&host, &shared)),
        (1, 2),
        "the shared unit's two loads: {:?}",
        host.asked()
    );
    assert_eq!(recipe(&harness, &card_key(&harness)), [shared]);
    assert!(has(&harness, "Change 1"), "the author's row");
}

/// A start before the login is known shows the recipe the last run saved on its first frames and
/// keeps it: the plan that waits for the login sets nothing over a recipe but the unit it awaits,
/// so the saved rows stay and the role's own unit is never asked.
#[test]
fn a_restart_before_the_login_keeps_the_restored_recipe() {
    let host = Host::default();
    host.knows_login(true);
    let dir = Arc::new(ScratchDir::new("lists-restart-before-login"));
    let size = [1280.0, 900.0];
    let setup = created_by_me(&host);
    {
        let mut harness = page_in(dir.clone(), setup.clone(), size);
        settle(&mut harness);
        assert!(has(&harness, "Change 1"), "the first run's rows");
        unit_files(&harness);
    }

    host.knows_login(false);
    let hold = Hold::default();
    let shared = overview_unit(StateFilter::Open);
    host.answer(
        UnitAnswers::default().rows(&shared, vec![row("acme/app", 1)]).held(&shared, &hold),
    );
    let mut harness = page_in(dir, setup, size);
    step_until(&mut harness, "the saved rows", |harness| {
        harness.state().services.is_some() && has(harness, "Change 1")
    });
    assert!(harness.state().card("gl").is_saved(), "the saved copy");
    harness.run_steps(5);
    let key = card_key(&harness);
    assert_eq!(recipe(&harness, &key), [shared.as_str(), LOGIN_UNIT], "the restored recipe stays");
    assert_eq!(asked(&host, &created_unit()), 0, "{:?}", host.asked());
    hold.release();
}

/// Regression (review of prl-units-tidy): a start in "Created by me" before the login is known
/// restored the shared recipe, which names no login unit, and the plan that waits for the login
/// set nothing over it. So nothing asked the login, the list never had a final plan, and every
/// frame planned it again for the whole run. The awaited login unit joins the restored recipe, its
/// answer makes the plan final, the list takes it once, and no frame after plans it again.
#[test]
fn a_restart_before_the_login_learns_it_beside_the_restored_recipe() {
    let host = Host::default();
    host.knows_login(true);
    let dir = Arc::new(ScratchDir::new("lists-restart-learns-login"));
    let size = [1280.0, 900.0];
    let setup = created_by_me(&host);
    {
        let mut harness = page_in(dir.clone(), setup.clone(), size);
        settle(&mut harness);
        assert!(has(&harness, "Change 1"), "the first run's rows");
        unit_files(&harness);
    }

    host.knows_login(false);
    let shared = overview_unit(StateFilter::Open);
    host.answer(
        UnitAnswers::default().rows(&shared, vec![row("acme/app", 1)]).rows(LOGIN_UNIT, Vec::new()),
    );
    let mut harness = page_in(dir, setup, size);
    step_until(&mut harness, "the final plan", |harness| {
        let state = harness.state();
        let key = state.card("gl").key();
        state
            .services
            .as_ref()
            .zip(key)
            .is_some_and(|(services, key)| services.lists.has_final_recipe(key))
    });
    let key = card_key(&harness);
    assert_eq!(recipe(&harness, &key), [shared.as_str()], "the final plan");
    assert_eq!(asked(&host, LOGIN_UNIT), 1, "the login, once: {:?}", host.asked());
    let plans = host.login_plans();
    harness.run_steps(10);
    assert_eq!(host.login_plans(), plans, "no plan after the final one");
    assert_eq!(asked(&host, &created_unit()), 0, "{:?}", host.asked());
    assert!(has(&harness, "Change 1"), "the author's row");
}

/// Two cards on one list whose plan awaits a unit, the lane's and the filter's on the starred
/// repository, both built before that unit answered: once it answers the one list takes the final
/// plan, both cards show its rows, and no frame after plans it again. No provider plans a list two
/// cards share this way today; the host scripts it (`stars_await`) so the store's mechanic keeps
/// its test.
#[test]
fn two_cards_on_one_waiting_list_take_its_final_plan_once() {
    let own = favorite_unit("acme/app");
    let hold = Hold::default();
    let answers = UnitAnswers::default()
        .rows(&overview_unit(StateFilter::Open), Vec::new())
        .rows(&own, vec![row("acme/app", 1)])
        .rows(&final_unit(&own), vec![row("acme/app", 1)])
        .rows(AWAITED_UNIT, Vec::new())
        .held(AWAITED_UNIT, &hold);
    let host = Host::new(answers);
    *host.stars_await.lock().unwrap_or_else(PoisonError::into_inner) = Some(false);
    let setup = Setup::new(&[("gl", &host)]).starring("gl", &["acme/app"]);
    let mut harness = page("lists-two-cards-final-plan", setup);
    until_the_row_shows(&mut harness);
    filter(&mut harness, Some("acme/app"));
    let key = harness.state().favorite("acme/app").key().cloned().expect("the lane's list");
    step_until(&mut harness, "the filter's card", |harness| {
        harness.state().card("gl").key() == Some(&key)
    });
    // The held awaited unit flies: the lists do not settle before its release.
    harness.run_steps(5);
    assert_eq!(recipe(&harness, &key), [own.as_str(), AWAITED_UNIT], "not final yet");
    let plans = host.plans();

    hold.release();
    step_until(&mut harness, "the final plan", |harness| is_final(harness, &key));
    settle(&mut harness);
    assert_eq!(recipe(&harness, &key), [final_unit(&own)], "the final plan");
    assert_eq!(host.plans(), plans + 1, "one list, one plan, though two cards hold it");
    let rows = |card: &ConnectionResult| card.rows().map(<[PullRequestSummary]>::len);
    assert_eq!(rows(harness.state().favorite("acme/app")), Some(1), "the lane's rows");
    assert_eq!(rows(harness.state().card("gl")), Some(1), "the filter's rows");
    let held = |harness: &Harness<'_, Scene>| {
        let services = harness.state().services.as_ref().expect("made in the first frame");
        (host.plans(), services.lists.entry_content(&key))
    };
    let before = held(&harness);
    harness.run_steps(10);
    assert_eq!(held(&harness), before, "no plan after the final one, and the entry stays");
    assert_eq!(recipe(&harness, &key), [final_unit(&own)], "the final plan stays");
}

/// Regression (review of prl-units-tidy, entry 7): while the login unit could not answer (offline,
/// a refused token, a paused API) every list waiting for it was planned again in every frame, for
/// the whole run. A waiting list is planned again only once what it awaits answered or failed:
/// once after the failure, then not while nothing lands, and once more when the login answers,
/// which makes the plan final.
#[test]
fn a_login_that_cannot_answer_plans_the_waiting_list_once() {
    let host = Host::default();
    host.knows_login(false);
    let setup = created_by_me(&host);
    host.answer(created_by_me_answers().failing(LOGIN_UNIT, network()));
    let mut harness = page("lists-login-cannot-answer", setup);
    settle(&mut harness);
    let key = card_key(&harness);
    assert_eq!(recipe(&harness, &key), [created_unit().as_str(), LOGIN_UNIT]);
    let plans = host.login_plans();
    harness.run_steps(10);
    assert_eq!(host.login_plans(), plans, "nothing it awaits landed: no plan");

    host.answer(created_by_me_answers().rows(LOGIN_UNIT, Vec::new()));
    harness.state().clock.advance(Duration::from_secs(6));
    step_until(&mut harness, "the final plan", |harness| is_final(harness, &key));
    settle(&mut harness);
    assert_eq!(host.login_plans(), plans + 1, "the list, once, after the login answered");
    assert_eq!(asked(&host, LOGIN_UNIT), 2, "the failed read and its retry: {:?}", host.asked());
    assert_eq!(recipe(&harness, &key), [overview_unit(StateFilter::Open)]);
}

/// Regression (review of prl-units-tidy, entry 2, case 3): a page kept hidden while its connection
/// changed (a new stamp) planned every list it still held under the old stamp in every frame, and
/// the store dropped each plan. The store names no key of a stamp it no longer holds.
#[test]
fn a_hidden_page_plans_no_list_of_a_replaced_stamp() {
    let a = favorite_unit("acme/a");
    let answers = UnitAnswers::default()
        .rows(&overview_unit(StateFilter::Open), Vec::new())
        .rows(&a, vec![row("acme/a", 1)]);
    let host = Host::new(answers);
    let setup = Setup::new(&[("gl", &host)]).starring("gl", &["acme/a"]);
    let mut harness = page("lists-hidden-replaced-stamp", setup);
    settle(&mut harness);
    let ctx = harness.ctx.clone();
    let Scene { services, page, .. } = harness.state_mut();
    let services = services.as_mut().expect("made in the first frame");
    hidden_frame(page, services, &ctx);
    let old = services.lists.stamp("gl");
    let mut connection = services.connection("gl").cloned().expect("stored");
    connection.organizations = vec!["acme".into()];
    services.connections.upsert(connection).expect("the test profile keeps tokens");
    cv_testkit::poll_until("the new stamp", || {
        hidden_frame(page, services, &ctx);
        services.lists.stamp("gl") != old
    });
    hidden_frame(page, services, &ctx);

    let plans = host.plans();
    for _ in 0..10 {
        hidden_frame(page, services, &ctx);
    }
    assert_eq!(host.plans(), plans, "no list of the old stamp is planned");
}

/// Regression (review of prl-units-tidy, entry 1, and its closing review, entry 1): a token of
/// another account saved on the same connection keeps its stamp, and a list planned finally was
/// never planned again, so "Created by me" kept the old account's rows until the next start; once
/// it was planned again, its shared unit kept the old account's answer (here a search of the
/// account's own pull requests) until the unit's interval. The owner's save plans the lists once
/// more and loads every unit of the connection once: the rows are the new account's without a
/// restart, at the cost of one more read of the user and of each unit.
#[test]
fn a_token_of_another_account_replans_created_by_me() {
    let host = Host::default();
    host.knows_login(false);
    let setup = created_by_me(&host);
    let by = |login: &str, number| PullRequestSummary {
        author: UserIdentity { login: Some(login.into()), ..UserIdentity::default() },
        ..row("acme/app", number)
    };
    let all = overview_unit(StateFilter::Open);
    // The shared unit answers what the signed-in account takes part in.
    let answers = |rows| {
        UnitAnswers::default()
            .rows(&created_unit(), Vec::new())
            .rows(&all, rows)
            .rows(LOGIN_UNIT, Vec::new())
    };
    host.answer(answers(vec![row("acme/app", 1), by("bob", 2)]));
    let mut harness = page("lists-another-account", setup);
    step_until(&mut harness, "the first account's rows", |harness| {
        harness.state().services.is_some() && numbers(harness) == Some(vec![1])
    });
    settle(&mut harness);
    assert_eq!(asked(&host, LOGIN_UNIT), 1);
    let shared = asked(&host, &all);

    host.signs_in_as("bob");
    host.answer(answers(vec![by("bob", 3)]));
    let saved = cv_services::SavedBy::Owner;
    harness.state_mut().services().connection_saved("gl", saved);
    step_until(&mut harness, "the new account's rows", |harness| numbers(harness) == Some(vec![3]));
    settle(&mut harness);
    assert_eq!(numbers(&harness), Some(vec![3]), "the rows follow the new account");
    assert_eq!(asked(&host, &all), shared + 1, "the shared unit once more: {:?}", host.asked());
    assert_eq!(asked(&host, LOGIN_UNIT), 2, "one more read of the user: {:?}", host.asked());
}

/// Regression (closing review of prl-units-tidy, entry 3): a saved connection forgot its user
/// before the new client's read answered, so at every renewal of an Azure CLI sign-in a repository
/// page filtered by "Me" went empty with "Not known yet who you are on this connection." until the
/// read landed. The user known before answers meanwhile: across a save of the same account the
/// page shows the same rows in every frame.
#[test]
fn a_renewal_keeps_the_rows_of_me_in_every_frame() {
    let theirs = PullRequestSummary {
        author: UserIdentity { login: Some("bob".into()), ..UserIdentity::default() },
        ..row("acme/app", 2)
    };
    let answers = UnitAnswers::default()
        .rows(&overview_unit(StateFilter::Open), Vec::new())
        .rows(&repository_unit_in("acme/app", StateFilter::Open), vec![row("acme/app", 1), theirs]);
    let host = Host::new(answers);
    let filters = ListFilters { repository_person: Some(ListPerson::Me), ..ListFilters::default() };
    let setup = Setup { filters, ..Setup::new(&[("gl", &host)]) };
    let mut harness = page("lists-me-across-a-renewal", setup);
    harness.state_mut().page = PullRequestListPage::after(repository_source("acme/app"), None);
    step_until(&mut harness, "my row", |harness| {
        harness.state().services.is_some() && has(harness, "Change 1")
    });
    settle(&mut harness);
    let shown = |harness: &Harness<'_, Scene>| {
        let note = has(harness, "Not known yet");
        (has(harness, "Change 1"), has(harness, "Change 2"), note)
    };
    assert_eq!(shown(&harness), (true, false, false), "my row alone");
    let reads = *host.user_reads.lock().unwrap_or_else(PoisonError::into_inner);

    let hold = Hold::default();
    *host.user_hold.lock().unwrap_or_else(PoisonError::into_inner) = Some(hold.clone());
    harness.state_mut().services().connection_saved("gl", cv_services::SavedBy::Renewal);
    step_until(&mut harness, "the new client's read", |harness| {
        assert_eq!(shown(harness), (true, false, false), "a frame while the read runs");
        *host.user_reads.lock().unwrap_or_else(PoisonError::into_inner) == reads + 1
    });
    hold.release();
    step_until(&mut harness, "the new client's answer", |harness| {
        assert_eq!(shown(harness), (true, false, false), "a frame while the answer lands");
        let services = harness.state().services.as_ref().expect("made in the first frame");
        matches!(services.identities.state("gl"), Some(cv_services::self_review::Me::Known(_)))
    });
    harness.step();
    assert_eq!(shown(&harness), (true, false, false), "the same rows after it");
}

/// The overview in "Created by me" planned before the login, as GitHub plans it (review of
/// prl-units-tidy, entry 8): once the login answered its list is the shared unit of "All" kept by
/// the login, so a switch to "All" reads the rows that unit holds without a request, and the way
/// back plans nothing and asks nothing.
#[test]
fn a_role_switch_after_the_login_keeps_the_overviews_final_plan() {
    let host = Host::default();
    host.knows_login(false);
    let mut harness = page("lists-role-switch-final-plan", created_by_me(&host));
    // Waits for the final plan first: a login that lands after the last settled check would
    // leave the final plan's first load to the frame after the settle.
    step_until(&mut harness, "the final plan", |harness| {
        harness.state().services.is_some()
            && harness.state().card("gl").key().is_some_and(|key| is_final(harness, key))
    });
    settle(&mut harness);
    let all = overview_unit(StateFilter::Open);
    let mine = harness.state().card("gl").key().cloned().expect("the card's list");
    assert_eq!(recipe(&harness, &mine), [all.as_str()], "the final plan");
    assert_eq!(asked(&host, &all), 1, "{:?}", host.asked());

    let switch = |harness: &mut Harness<'_, Scene>, scope: PullRequestScope| {
        harness.state_mut().services().settings.list_filters.scope = scope;
        step_until(harness, "the card of the role", |harness| {
            harness.state().card("gl").key().is_some_and(|key| key.scope == scope)
        });
        settle(harness);
    };
    switch(&mut harness, PullRequestScope::Visible);
    switch(&mut harness, PullRequestScope::CreatedByMe);
    assert_eq!(asked(&host, &all), 1, "the way back asks nothing: {:?}", host.asked());
    assert_eq!(asked(&host, LOGIN_UNIT), 1, "nor the login");
    assert_eq!(recipe(&harness, &mine), [all.as_str()], "the final plan stays");
}

/// Regression (second review of prl-interest-a, entry 14): under "All" the filter on a starred
/// repository showed the repository page's list, whose recipe plans the lane's unit as `Named`: a
/// second entry for one repository's rows, the unit rewritten by each such pick, and a starred
/// repository still `Named` once the filter went. Under every role the filter shows the lane's
/// list: one key, one recipe, the unit ranked as its recipe ranks it once the filter is gone.
#[test]
fn a_filter_on_a_starred_repository_shares_the_lanes_list_under_all() {
    let app = shared_unit("acme/app", PullRequestScope::Visible, StateFilter::Open);
    let answers = UnitAnswers::default()
        .rows(&overview_unit(StateFilter::Open), Vec::new())
        .rows(&app, vec![row("acme/app", 3)]);
    let host = Host { ranks_stars: true, ..Host::new(answers) };
    let setup = Setup::new(&[("gl", &host)]).starring("gl", &["acme/app"]);
    let mut harness = page("lists-filter-starred-all", setup);
    settle(&mut harness);
    let lane_key = harness.state().favorite("acme/app").key().cloned().expect("the lane's list");

    filter(&mut harness, Some("acme/app"));
    settle(&mut harness);
    assert_eq!(harness.state().card("gl").key(), Some(&lane_key), "the lane's list");
    let services = harness.state().services.as_ref().expect("made");
    let page_key = ListKey { scope: PullRequestScope::Repository, ..lane_key.clone() };
    assert!(services.lists.view(&page_key).is_none(), "no second recipe");
    let view = services.lists.view(&lane_key).expect("the lane's list");
    let stored: Vec<Rank> = view.units.iter().map(|note| note.rank).collect();
    assert_eq!(stored, [Rank::Favorite], "no unit rewritten");
    assert_eq!(asked(&host, &app), 2, "the lane's load and the user's");

    filter(&mut harness, None);
    settle(&mut harness);
    assert_eq!(ranks(&harness, &lane_key), [Rank::Favorite], "the rank of the recipe");
}

/// Regression (second review of prl-interest-a, entries 2 and 8): no test pinned that the
/// overview's lease names the filtered repository and that the Favorites lane's names none. Two
/// starred repositories on screen: with the lane alone both units are `Favorite`; while the
/// filter holds one of them, that one is `Named` and the other stays `Favorite`; the filter gone,
/// both are `Favorite` again.
#[test]
fn only_the_filters_lease_names_its_repository() {
    let unit = |repository| shared_unit(repository, PullRequestScope::Visible, StateFilter::Open);
    let answers = UnitAnswers::default()
        .rows(&overview_unit(StateFilter::Open), Vec::new())
        .rows(&unit("acme/app"), vec![row("acme/app", 3)])
        .rows(&unit("acme/lib"), vec![row("acme/lib", 4)]);
    let host = Host { ranks_stars: true, ..Host::new(answers) };
    let setup = Setup::new(&[("gl", &host)]).starring("gl", &["acme/app", "acme/lib"]);
    let mut harness = page("lists-filter-names", setup);
    settle(&mut harness);
    let key = |harness: &Harness<'_, Scene>, repository| {
        harness.state().favorite(repository).key().cloned().expect("a lane's list")
    };
    let (app, lib) = (key(&harness, "acme/app"), key(&harness, "acme/lib"));
    let both = |harness: &Harness<'_, Scene>| (ranks(harness, &app), ranks(harness, &lib));
    assert_eq!(both(&harness), (vec![Rank::Favorite], vec![Rank::Favorite]), "the lane names none");

    filter(&mut harness, Some("acme/app"));
    settle(&mut harness);
    assert_eq!(both(&harness), (vec![Rank::Named], vec![Rank::Favorite]), "the filter names one");

    filter(&mut harness, None);
    settle(&mut harness);
    assert_eq!(both(&harness), (vec![Rank::Favorite], vec![Rank::Favorite]), "with the filter");
}

/// Regression (second review of prl-interest-a, entry 4): in the frame of a pick the cards still
/// showed the connection's own list, drawn through the new filter: "No pull requests in the
/// chosen repository." over rows of the old card. The cards follow the pick before the list is
/// drawn: that frame shows the filter's card, leased, loading.
#[test]
fn the_frame_of_a_pick_shows_the_picked_repositorys_card() {
    let web = favorite_unit("acme/web");
    let answers = UnitAnswers::default()
        .rows(&overview_unit(StateFilter::Open), vec![row("acme/app", 1)])
        .rows(&web, vec![row("acme/web", 7)]);
    let host = Host::new(answers);
    let mut harness = page("lists-filter-pick-frame", Setup::new(&[("gl", &host)]));
    settle(&mut harness);
    cache_repositories(&mut harness, &["acme/web"]);

    pick(&mut harness, "acme/web");
    assert!(!has(&harness, "No pull requests in the chosen repository."));
    assert!(!has(&harness, "Change 1"), "no row of the old card");
    let card = harness.state().card("gl");
    let key = card.key().cloned().expect("the filter's list");
    assert_eq!(key.repository.as_deref(), Some("acme/web"));
    // Neither rows nor a failure: the card draws its skeleton.
    assert_eq!((card.rows(), card.error()), (None, None), "the filter's card loads");
    assert!(harness.state().page.queries.leasing().is_leased(&key), "leased in the pick's frame");
    step_until(&mut harness, "the picked repository's rows", |harness| has(harness, "Change 7"));
}

/// The other half of entry 4: where the store already holds the picked repository's rows (the
/// Favorites lane loaded them), the pick's own frame shows them on the connection's card.
#[test]
fn the_frame_of_a_pick_shows_the_rows_the_store_holds() {
    let web = favorite_unit("acme/web");
    let answers = UnitAnswers::default()
        .rows(&overview_unit(StateFilter::Open), vec![row("acme/app", 1)])
        .rows(&web, vec![row("acme/web", 7)]);
    let host = Host::new(answers);
    let setup = Setup::new(&[("gl", &host)]).starring("gl", &["acme/web"]);
    let mut harness = page("lists-filter-pick-frame-loaded", setup);
    settle(&mut harness);
    assert_eq!(asked(&host, &web), 1, "the lane loaded the repository");
    cache_repositories(&mut harness, &["acme/web"]);

    pick(&mut harness, "acme/web");
    assert!(!has(&harness, "No pull requests in the chosen repository."));
    assert_eq!(numbers(&harness), Some(vec![7]), "the stored rows in the pick's frame");
}

/// Regression (second review of prl-interest-a, entry 6): a repository picked on a collapsed
/// connection was never leased, so nothing loaded and the pick seemed to do nothing. The pick
/// opens the connection's card as the owner's toggle does, and its list loads. Another collapsed
/// connection (second review of round a's fix, entry 7) stays collapsed and is asked nothing.
#[test]
fn picking_a_repository_of_a_collapsed_connection_opens_its_card() {
    let web = favorite_unit("acme/web");
    let answers = UnitAnswers::default()
        .rows(&overview_unit(StateFilter::Open), vec![row("acme/app", 1)])
        .rows(&web, vec![row("acme/web", 7)]);
    let host = Host::new(answers);
    let other =
        Host::new(UnitAnswers::default().rows(&overview_unit(StateFilter::Open), Vec::new()));
    let setup = Setup {
        collapsed: vec!["gl".into(), "gh".into()],
        ..Setup::new(&[("gl", &host), ("gh", &other)])
    };
    let mut harness = page("lists-filter-pick-collapsed", setup);
    harness.run_steps(3);
    cache_repositories(&mut harness, &["acme/web"]);

    pick(&mut harness, "acme/web");
    let collapsed = |harness: &Harness<'_, Scene>, id: &str| {
        let services = harness.state().services.as_ref().expect("made");
        services.settings.collapsed_connections.contains(id)
    };
    assert!(!collapsed(&harness, "gl"), "the pick opens the card");
    step_until(&mut harness, "the picked repository's rows", |harness| has(harness, "Change 7"));
    settle(&mut harness);
    assert_eq!(asked(&host, &web), 1);
    assert!(collapsed(&harness, "gh"), "the other connection stays collapsed");
    wait_for_background(&mut harness);
    assert_eq!(other.asked(), Vec::<String>::new(), "the other connection is asked nothing");
}

/// Regression (second review of round a's fix, entries 3 and 4): a repository picked whose
/// section the owner had closed in its connection's card showed that section's header alone, no
/// row. The pick opens the section as the owner's toggle does.
#[test]
fn picking_a_repository_opens_its_closed_section() {
    let web = favorite_unit("acme/web");
    let answers = UnitAnswers::default()
        .rows(&overview_unit(StateFilter::Open), vec![row("acme/app", 1), row("acme/web", 2)])
        .rows(&web, vec![row("acme/web", 7)]);
    let host = Host::new(answers);
    let mut harness = page("lists-filter-pick-section", Setup::new(&[("gl", &host)]));
    close_section(&mut harness, "acme/web");
    settle(&mut harness);

    pick(&mut harness, "acme/web");
    settle(&mut harness);
    assert!(!is_section_closed(&harness, "acme/web"), "the pick opens the section");
    assert!(has(&harness, "Change 7"), "the picked repository's rows show");
}

/// The other half of entries 3 and 4: a filter the page starts with leaves a section the owner
/// closed closed.
#[test]
fn a_restored_filter_leaves_a_closed_section_closed() {
    let web = favorite_unit("acme/web");
    let host = Host::new(UnitAnswers::default().rows(&web, vec![row("acme/web", 7)]));
    let repository = Some(("gl".to_owned(), "acme/web".to_owned()));
    let filters = ListFilters { repository, ..ListFilters::default() };
    let mut harness =
        page("lists-filter-restored-section", Setup { filters, ..Setup::new(&[("gl", &host)]) });
    close_section(&mut harness, "acme/web");
    settle(&mut harness);
    assert!(is_section_closed(&harness, "acme/web"), "a restored filter");
    assert!(!has(&harness, "Change 7"), "the closed section hides its rows");
}

/// Closes the section of `repository` in connection `gl`'s card, as the owner's toggle does,
/// after the first frame made the services.
fn close_section(harness: &mut Harness<'_, Scene>, repository: &str) {
    harness.step();
    let key = review_store::SectionKey {
        card: review_store::SectionCard::Connection,
        connection_id: "gl".into(),
        repository_key: repository.into(),
    };
    harness.state_mut().services().settings.repository_sections.toggle(key);
}

fn is_section_closed(harness: &Harness<'_, Scene>, repository: &str) -> bool {
    let services = harness.state().services.as_ref().expect("made");
    let sections = &services.settings.repository_sections;
    sections.is_collapsed(review_store::SectionCard::Connection, "gl", repository)
}

/// The other half of entry 6: a filter the page starts with, and one a state switch carries over,
/// leave the owner's collapse alone and load nothing.
#[test]
fn a_restored_filter_leaves_a_collapsed_card_collapsed() {
    use cv_testkit::Clicks;

    let host = Host::new(UnitAnswers::default());
    let repository = Some(("gl".to_owned(), "acme/web".to_owned()));
    let filters = ListFilters { repository, ..ListFilters::default() };
    let setup = Setup { collapsed: vec!["gl".into()], filters, ..Setup::new(&[("gl", &host)]) };
    let mut harness = page("lists-filter-restored-collapsed", setup);
    harness.run_steps(3);
    let collapsed = |harness: &Harness<'_, Scene>| {
        let services = harness.state().services.as_ref().expect("made");
        services.settings.collapsed_connections.contains("gl")
    };
    assert!(collapsed(&harness), "a restored filter");

    harness.click_at(harness.get_by_role_and_label(egui::accesskit::Role::Tab, "Merged").rect());
    step_until(&mut harness, "the state switch", |harness| {
        let services = harness.state().services.as_ref().expect("made");
        services.settings.list_filters.state == StateFilter::Merged
    });
    harness.run_steps(3);
    assert!(collapsed(&harness), "a filter the switch carried over");
    // The lease decides deterministically; the asks are on record once no background work runs.
    let page = &harness.state().page;
    let leased = page.queries.leasing().leased().any(|key| key.repository.is_some());
    assert!(!leased, "the collapsed filter's list is not leased");
    wait_for_background(&mut harness);
    assert_eq!(host.asked(), Vec::<String>::new(), "nothing loads");
}

/// Regression (second review of prl-interest-a, entry 9): the note the other connections' cards
/// show under a repository filter lost its only test. With the filter on one connection the
/// other's card says "No pull requests in the chosen repository." instead of its rows; its "Clear
/// filters" brings every card's rows back.
#[test]
fn a_repository_filter_empties_the_other_cards_with_the_way_back() {
    use cv_testkit::Clicks;
    use egui::accesskit::Role;

    let open = overview_unit(StateFilter::Open);
    let gl = Host::new(
        UnitAnswers::default()
            .rows(&open, vec![row("acme/app", 1)])
            .rows(&favorite_unit("acme/web"), vec![row("acme/web", 7)]),
    );
    let gh = Host::new(UnitAnswers::default().rows(&open, vec![row("other/repo", 9)]));
    let mut harness = page("lists-filter-other-cards", Setup::new(&[("gl", &gl), ("gh", &gh)]));
    settle(&mut harness);
    filter(&mut harness, Some("acme/web"));
    step_until(&mut harness, "the repository's rows", |harness| has(harness, "Change 7"));
    assert!(has(&harness, "No pull requests in the chosen repository."));
    assert!(!has(&harness, "Change 9"), "the other card's rows are hidden");

    harness.click_at(harness.get_by_role_and_label(Role::Button, "Clear filters").rect());
    step_until(&mut harness, "every card's rows", |harness| {
        has(harness, "Change 1") && has(harness, "Change 9")
    });
    let filters = &harness.state().services.as_ref().expect("made").settings.list_filters;
    assert_eq!(filters.repository, None);
}

// Row statuses as one state for every list (`statuses.rs`, `cv_runtime::lists::columns`).

/// What a row's checks indicator says of a status that passed its one check.
const PASSED: &str = "1 of 1 passed";

/// A status that passed its one check, with `reviewers` where it names them.
fn passed(reviewers: Option<Vec<Reviewer>>) -> RowStatus {
    let checks = vec![Check::new("build", CheckState::Passed)];
    RowStatus { checks, reviewers, ..RowStatus::default() }
}

/// The overview over a host that lists pull request 1 of `acme/app` on the overview and on the
/// repository's page, whose own listing waits for `hold`, and answers its status `status`; settled
/// with the row's checks on screen.
fn overview_with_status(
    name: &str,
    status: RowStatus,
    hold: &Hold,
) -> (Harness<'static, Scene>, Host) {
    let rows = || vec![row("acme/app", 1)];
    let repository = repository_unit("acme/app");
    let answers = UnitAnswers::default()
        .rows(&overview_unit(StateFilter::Open), rows())
        .rows(&repository, rows())
        .held(&repository, hold);
    let host = Host::new(answers);
    host.answer_statuses(vec![(1, status)]);
    let mut harness = page(name, Setup::new(&[("gl", &host)]));
    settle(&mut harness);
    step_until(&mut harness, "the row's checks", |harness| has(harness, PASSED));
    assert_eq!(host.status_requests(), 1, "the overview asked once");
    (harness, host)
}

/// The repository page of `acme/app` shows in place of the page the harness showed.
fn show_repository_page(harness: &mut Harness<'_, Scene>) {
    harness.state_mut().page = PullRequestListPage::new(repository_source("acme/app"));
    harness.step();
}

/// Regression (prl-row-status): each page kept its own answers, so a repository page opened from
/// the overview asked again and painted empty columns until its own answer landed. The lists hold
/// one status per pull request: the second page shows the columns on its first frame and asks
/// nothing until its own listing lands after the status, which renews the status once.
#[test]
fn two_lists_show_the_same_checks_for_one_pull_request() {
    let hold = Hold::default();
    let (mut harness, host) = overview_with_status("lists-status-two-lists", passed(None), &hold);
    show_repository_page(&mut harness);
    assert!(has(&harness, PASSED), "its first frame shows the overview's answer");
    harness.run_steps(5);
    assert_eq!(granted(&harness), 1, "no request of its own");
    assert_eq!(host.status_requests(), 1, "no request of its own");
    harness.state().clock.advance(Duration::from_secs(5));
    hold.release();
    step_until(&mut harness, "the page's own listing", |_| {
        asked(&host, &repository_unit("acme/app")) == 1
    });
    step_until(&mut harness, "the renewal", |_| host.status_requests() == 2);
    harness.run_steps(5);
    assert!(has(&harness, PASSED));
    let once = "the page's own later listing renews the status once";
    assert_eq!(granted(&harness), 2, "{once}");
    assert_eq!(host.status_requests(), 2, "{once}");
}

/// The user's write shows on the reviewers a status brought, on every list that shows the row: the
/// overview's card and the Favorites lane.
#[test]
fn a_write_shows_on_every_list() {
    let lane = favorite_unit("acme/app");
    let answers = UnitAnswers::default()
        .rows(&overview_unit(StateFilter::Open), vec![row("acme/app", 1)])
        .rows(&lane, vec![row("acme/app", 1)]);
    let host = Host::new(answers);
    host.answer_statuses(vec![(1, passed(Some(Vec::new())))]);
    let setup = Setup::new(&[("gl", &host)]).starring("gl", &["acme/app"]);
    let mut harness = page("lists-status-write-everywhere", setup);
    settle(&mut harness);
    let passed_count =
        |harness: &Harness<'_, Scene>| harness.query_all_by_label_contains(PASSED).count();
    step_until(&mut harness, "the checks on both cards", |harness| passed_count(harness) == 2);
    let zoe = UserIdentity {
        id: "77".into(),
        display_name: "Zoe Reviewer".into(),
        login: Some("zoe".into()),
        avatar_url: None,
    };
    {
        let services = harness.state_mut().services();
        let added = Effect::ReviewerAdded(writes::Added::Me);
        assert!(writes::record(services, &pr("gl", 1), added, Some(zoe)));
    }
    harness.run_steps(2);
    let shown = harness.query_all_by_label_contains("Zoe Reviewer").count();
    assert_eq!(shown, 2, "on the overview's card and on the lane's");
}

/// Back from a pull request: the overview's listing lands again, and its rows renew their status
/// once; a second list then shows that answer without a request of its own.
#[test]
fn back_from_a_pull_request_asks_the_rows_status_once() {
    let hold = Hold::default();
    let (mut harness, host) = overview_with_status("lists-status-back", passed(None), &hold);
    let ctx = harness.ctx.clone();
    let open = overview_unit(StateFilter::Open);
    {
        // The pull request page shows meanwhile, longer than the list's interval: the overview's
        // kept list loads behind it.
        let Scene { services, page, clock, .. } = harness.state_mut();
        let services = services.as_mut().expect("made in the first frame");
        clock.advance(longest_interval());
        kept_frames(clock, page, services, &ctx);
    }
    assert_eq!(asked(&host, &open), 2, "the kept list loaded");
    assert_eq!(host.status_requests(), 1, "a hidden list asks nothing");
    step_until(&mut harness, "the renewal on return", |_| host.status_requests() == 2);
    harness.run_steps(5);
    assert_eq!(granted(&harness), 2, "once");
    assert_eq!(host.status_requests(), 2, "once");

    show_repository_page(&mut harness);
    harness.run_steps(5);
    assert!(has(&harness, PASSED));
    assert_eq!(granted(&harness), 2, "the second list asks nothing");
    assert_eq!(host.status_requests(), 2, "the second list asks nothing");
}

/// A kept page whose list loaded behind another page drops its rows' statuses with the keys, which
/// place them, and reads them again at its next shown sync (`queries/view.rs`, module doc).
#[test]
fn a_kept_sync_over_a_moved_view_drops_statuses_and_the_next_shown_sync_reads_them() {
    let hold = Hold::default();
    let (mut harness, host) = overview_with_status("lists-status-kept-sync", passed(None), &hold);
    let ctx = harness.ctx.clone();
    let key = "gl|acme/app|1";
    assert!(harness.state().card("gl").holds_status_for_test(key), "read by the shown sync");
    {
        let Scene { services, page, clock, .. } = harness.state_mut();
        let services = services.as_mut().expect("made in the first frame");
        clock.advance(longest_interval());
        kept_frames(clock, page, services, &ctx);
    }
    assert_eq!(asked(&host, &overview_unit(StateFilter::Open)), 2, "the kept list loaded");
    assert!(!harness.state().card("gl").holds_status_for_test(key), "dropped with the keys");
    harness.step();
    assert!(harness.state().card("gl").holds_status_for_test(key), "read at the shown sync");
}

/// The pull request page read a new head: the status the lists held was asked under the old one,
/// so it goes and the row asks at once, before the next listing.
#[test]
fn a_new_head_read_on_the_page_asks_the_rows_status_at_once() {
    let headed = PullRequestSummary { head_sha: Some("a".into()), ..row("acme/app", 1) };
    let open = overview_unit(StateFilter::Open);
    let host = Host::new(UnitAnswers::default().rows(&open, vec![headed.clone()]));
    host.answer_statuses(vec![(1, passed(None))]);
    let mut harness = page("lists-status-new-head", Setup::new(&[("gl", &host)]));
    settle(&mut harness);
    step_until(&mut harness, "the row's checks", |harness| has(harness, PASSED));
    assert_eq!(host.status_requests(), 1);

    harness.state().clock.advance(Duration::from_secs(5));
    {
        let services = harness.state_mut().services();
        let asked = services.wall_now();
        services.lists.learn_detail(
            &pr("gl", 1),
            pushed(headed.clone()),
            cv_runtime::lists::DetailBy::Page,
            asked,
        );
    }
    step_until(&mut harness, "the new head's status", |_| host.status_requests() == 2);
    harness.run_steps(5);
    assert_eq!(granted(&harness), 2, "one request, before the next listing");
    assert_eq!(host.status_requests(), 2, "one request, before the next listing");
    assert_eq!(asked(&host, &open), 1);

    // The host lists the push too; its next listing renews the status once, as every listing does.
    host.answer(UnitAnswers::default().rows(&open, vec![pushed(headed)]));
    next_listing(&mut harness, &host, 2);
    step_until(&mut harness, "the listing's renewal", |_| host.status_requests() == 3);
    harness.run_steps(5);
    assert_eq!(granted(&harness), 3, "one request at the next listing");
    assert_eq!(host.status_requests(), 3, "one request at the next listing");
}

/// The page that asked is gone before the answer lands: the request's own task writes it, and the
/// page shown now waits for that request instead of sending its own, then shows the answer.
#[test]
fn an_answer_after_its_page_left_reaches_the_lists() {
    let open = overview_unit(StateFilter::Open);
    let host = Host::new(UnitAnswers::default().rows(&open, vec![row("acme/app", 1)]));
    host.answer_statuses(vec![(1, passed(None))]);
    let hold = Hold::default();
    host.hold_statuses(&hold);
    let mut harness = page("lists-status-page-left", Setup::new(&[("gl", &host)]));
    settle(&mut harness);
    step_until(&mut harness, "the status request", |_| host.status_requests() == 1);

    harness.state_mut().page = PullRequestListPage::new(ListSource::Overview);
    let waiting = "Updating the checks and approvals of";
    step_until(&mut harness, "the row waits for the request", |harness| has(harness, waiting));
    harness.run_steps(5);
    assert!(has(&harness, waiting), "the new page shows the request under way");
    assert!(!has(&harness, PASSED));
    assert_eq!(granted(&harness), 1, "no request granted while it waits");
    assert_eq!(host.status_requests(), 1, "the new page waits for the request under way");
    hold.release();
    step_until(&mut harness, "the answer", |harness| has(harness, PASSED));
    harness.run_steps(5);
    assert_eq!(granted(&harness), 1);
    assert_eq!(host.status_requests(), 1);
}

/// Regression (review of prl-row-status, entry 1): while a repository filter was set, the page's
/// listed check left out the connection's own card it set aside, so an own request that ended
/// dropped the failures of that card's other rows, and clearing the filter asked for them again
/// at once. The failure stays with the set-aside card's row and waits for its next listing.
#[test]
fn a_failure_of_the_filtered_connections_own_card_survives_the_filter() {
    let open = overview_unit(StateFilter::Open);
    let answers = UnitAnswers::default()
        .rows(&open, vec![row("acme/app", 1), row("acme/web", 2)])
        .rows(&favorite_unit("acme/app"), vec![row("acme/app", 1)]);
    let host = Host::new(answers);
    host.answer_statuses(vec![(1, passed(None))]);
    host.refuse_statuses("acme/web");
    let mut harness = page("lists-status-filtered-failure", Setup::new(&[("gl", &host)]));
    settle(&mut harness);
    let failed = "Checks of !2: unknown";
    step_until(&mut harness, "the checks and the failure", |harness| {
        has(harness, PASSED) && has(harness, failed)
    });
    assert_eq!(host.status_requests_of(2), 1);

    // The filter's own listing answers after the status of pull request 1, which asks again: an
    // own request ends while the connection's card is set aside.
    harness.state().clock.advance(Duration::from_secs(5));
    filter(&mut harness, Some("acme/app"));
    step_until(&mut harness, "the filter's renewal", |_| host.status_requests_of(1) == 2);
    settle(&mut harness);
    // The renewal ended; one frame polls it while the connection's card is still set aside.
    wait_for_background(&mut harness);
    harness.step();
    let asked_before = granted(&harness);

    filter(&mut harness, None);
    step_until(&mut harness, "the connection's rows", |harness| has(harness, "Change 2"));
    harness.run_steps(5);
    assert!(has(&harness, failed), "the failure still shows");
    assert_eq!(granted(&harness), asked_before, "no request before the next listing");
    assert_eq!(host.status_requests_of(2), 1);
}

/// The cards read their rows' statuses when the lists' marks moved, never each frame, and a status
/// answer rebuilds no view.
#[test]
fn a_frame_without_a_change_reads_no_status() {
    let hold = Hold::default();
    let (mut harness, _host) = overview_with_status("lists-status-reads", passed(None), &hold);
    harness.run_steps(2);
    let reads = |harness: &Harness<'_, Scene>| {
        harness.state().services.as_ref().map(|services| services.lists.status_reads())
    };
    let before = reads(&harness);
    harness.run_steps(10);
    assert_eq!(reads(&harness), before, "ten frames without a change");

    let key = harness.state().card("gl").key().cloned().expect("a listed card");
    let version = harness
        .state()
        .services
        .as_ref()
        .and_then(|services| services.lists.view(&key))
        .map(|view| view.version);
    harness.state().clock.advance(Duration::from_secs(5));
    {
        let services = harness.state_mut().services();
        let asked = services.wall_now();
        let via = cv_runtime::lists::Via::Request { mark: 0, listed_at: None };
        let under = cv_runtime::lists::Under { head: None, rollup: None, via };
        let failed = RowStatus {
            checks: vec![Check::new("build", CheckState::Failed)],
            ..RowStatus::default()
        };
        let part = cv_runtime::lists::StatusPart { status: Some(failed), asked, under };
        services.lists.status_feed().learn(vec![(pr("gl", 1), part)]);
    }
    harness.run_steps(3);
    assert!(!has(&harness, PASSED), "the newer status shows");
    assert_eq!(
        reads(&harness).zip(before).map(|(after, before)| after - before),
        Some(1),
        "one read for the one card"
    );
    let after = harness
        .state()
        .services
        .as_ref()
        .and_then(|services| services.lists.view(&key))
        .map(|view| view.version);
    assert_eq!(after, version, "no view rebuilt");
}

/// Someone other than the signed-in user ([`samples::author`]): a draft of theirs is read ahead to
/// its detail only, and one ready for review beside the pointer too, so no git work starts.
fn someone_else() -> UserIdentity {
    UserIdentity {
        id: "2".into(),
        display_name: "Grace Hopper".into(),
        login: Some("grace".into()),
        avatar_url: None,
    }
}

/// Row `number` as the read-ahead tests list it: by [`someone_else`], with the head and target
/// [`detail_of`] names, a draft when `is_draft`.
fn ahead_row(number: u64, is_draft: bool) -> PullRequestSummary {
    PullRequestSummary {
        author: someone_else(),
        is_draft,
        head_sha: Some("a".repeat(40)),
        target_sha: Some("b".repeat(40)),
        ..row("acme/app", number)
    }
}

/// `row` with the update time `seconds` after its creation and no head, as a search lists it.
fn searched_at(row: PullRequestSummary, seconds: u64) -> PullRequestSummary {
    let updated_at = Some(row.created_at + Duration::from_secs(seconds));
    PullRequestSummary { updated_at, head_sha: None, ..row }
}

/// The detail the host answers for `summary`: its head, else "a" x 40, and target "b" x 40.
fn detail_of(summary: PullRequestSummary) -> PullRequestDetail {
    let head_sha = summary.head_sha.clone().unwrap_or_else(|| "a".repeat(40));
    PullRequestDetail { head_sha, summary, ..samples::detail("acme/app", 0) }
}

/// The page over host `gl`, whose open list lists `rows` and whose details are `details`,
/// settled.
fn ahead_page(
    name: &str,
    rows: Vec<PullRequestSummary>,
    details: Vec<PullRequestDetail>,
) -> (Harness<'static, Scene>, Host) {
    let host = Host::new(UnitAnswers::default().rows(&overview_unit(StateFilter::Open), rows));
    host.answer_details(details);
    let mut harness = page(name, Setup::new(&[("gl", &host)]));
    settle(&mut harness);
    (harness, host)
}

/// Where row `number` is painted.
fn row_rect(harness: &Harness<'_, Scene>, number: u64) -> egui::Rect {
    let label = format!("{number} Change {number}");
    harness.query_all_by_label_contains(&label).next().expect("the row").rect()
}

/// Moves the pointer onto row `number`; it rests there once the frames that follow pass the dwell.
fn rest_on(harness: &mut Harness<'_, Scene>, number: u64) {
    harness.hover_at(row_rect(harness, number).center());
}

/// Frames until the read-ahead put row `number`'s detail into the page cache, and two more.
fn until_read_ahead(harness: &mut Harness<'_, Scene>, number: u64) {
    let part = format!("pr|gl|acme/app|{number}|detail");
    cv_testkit::poll_until("the read-ahead's detail", || {
        harness.step();
        harness.state_mut().services().cache.get::<PullRequestDetail>(&part).is_some()
    });
    harness.run_steps(2);
}

/// A merge the read-ahead read reaches the lists: the row leaves the open list without a list
/// request.
#[test]
fn a_read_ahead_detail_reaches_the_list() {
    let merged = PullRequestSummary { state: PullRequestState::Merged, ..ahead_row(1, true) };
    let rows = vec![ahead_row(1, true), ahead_row(2, true)];
    let (mut harness, host) = ahead_page("lists-read-ahead-reaches", rows, vec![detail_of(merged)]);
    rest_on(&mut harness, 1);
    until_read_ahead(&mut harness, 1);
    assert_eq!(numbers(&harness), Some(vec![2]), "the merged row left the open list");
    // A list load the landing asked for would keep the lists unsettled until the host counted it.
    settle(&mut harness);
    assert_eq!(asked(&host, &overview_unit(StateFilter::Open)), 1, "without a list request");
}

/// The read-ahead reads the rested row and its neighbours, each now at another head. Nobody saw
/// the neighbours' change, so both are marked; the rested row is followed, never painted marked.
#[test]
fn a_read_ahead_detail_marks_the_changed_row() {
    let rows: Vec<PullRequestSummary> = (1..=3).map(|number| ahead_row(number, true)).collect();
    let pushed = |row: &PullRequestSummary| {
        detail_of(PullRequestSummary { head_sha: Some("c".repeat(40)), ..row.clone() })
    };
    let details = rows.iter().map(pushed).collect();
    let (mut harness, _host) = ahead_page("lists-read-ahead-marks", rows, details);
    // Top to bottom, as painted.
    let mut painted: Vec<u64> = vec![1, 2, 3];
    painted.sort_by(|a, b| row_rect(&harness, *a).top().total_cmp(&row_rect(&harness, *b).top()));
    let [above, rested, below] = [painted[0], painted[1], painted[2]];
    rest_on(&mut harness, rested);
    let rested_mark = format!("!{rested} changed since you last looked");
    let rested_part = format!("pr|gl|acme/app|{rested}|detail");
    let mut was_painted_marked = false;
    // The rested row's detail lands with the frame that feeds it to the lists: the frame the
    // rule is about has passed once it is in the page cache.
    cv_testkit::poll_until("the three reads landed, both neighbours marked", || {
        harness.step();
        was_painted_marked |= has(&harness, &rested_mark);
        let card = harness.state().card("gl");
        let is_marked = card.changes().is_changed("acme/app", above)
            && card.changes().is_changed("acme/app", below);
        let cache = &mut harness.state_mut().services().cache;
        is_marked && cache.get::<PullRequestDetail>(&rested_part).is_some()
    });
    for _ in 0..3 {
        harness.step();
        was_painted_marked |= has(&harness, &rested_mark);
    }
    assert!(!was_painted_marked, "the rested row is never painted marked");
    assert!(!harness.state().card("gl").changes().is_changed("acme/app", rested));
}

/// The user marks a ready pull request as a draft; the host's detail, read ahead beside the
/// pointer, does not show it yet. The lists learn the host's word, not the write: once the
/// overlay is gone, the row is not a draft.
#[test]
fn a_read_ahead_detail_does_not_turn_a_write_into_an_observation() {
    let rows = vec![ahead_row(1, true), ahead_row(2, false)];
    let details = rows.iter().cloned().map(detail_of).collect();
    let (mut harness, _host) = ahead_page("lists-read-ahead-write", rows, details);
    let services = harness.state_mut().services();
    assert!(writes::record(services, &pr("gl", 2), Effect::Draft(true), None));
    rest_on(&mut harness, 1);
    until_read_ahead(&mut harness, 2);
    let services = harness.state_mut().services();
    let reader = services.lists.detail_reader(&pr("gl", 2));
    assert_eq!(reader, Some(cv_runtime::lists::DetailBy::ReadAhead), "the detail landed");
    assert!(services.lists.row(&pr("gl", 2)).is_some_and(|row| row.is_draft), "the write shows");
    services.lists.retire_overlays();
    let row = services.lists.row(&pr("gl", 2)).expect("listed");
    assert!(!row.is_draft, "the host's word");
}

/// The files of the list units saved in `harness`'s folder: each path with a hash of its bytes.
fn unit_files(harness: &Harness<'_, Scene>) -> Vec<(std::path::PathBuf, u64)> {
    use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
    let services = harness.state().services.as_ref().expect("made in the first frame");
    assert!(services.cold.flush_within(Duration::from_secs(10)), "the writes finished");
    let dir = harness.state().dir.app_paths().cold_cache_dir().join("list-unit");
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .expect("the saved units")
        .map(|entry| {
            let path = entry.expect("a file").path();
            let bytes = std::fs::read(&path).expect("readable");
            (path, BuildHasherDefault::<DefaultHasher>::default().hash_one(bytes))
        })
        .collect();
    files.sort();
    files
}

/// Two details read ahead: the rested row's shows nothing new, the neighbour's only another head.
/// The lists' change count moves once, for the head the neighbour's row now shows, and no unit
/// is saved again: a head is no part of a unit's file.
#[test]
fn a_read_ahead_detail_counts_one_change_and_writes_no_file() {
    let rows = vec![ahead_row(1, true), ahead_row(2, true)];
    let pushed = PullRequestSummary { head_sha: Some("c".repeat(40)), ..ahead_row(2, true) };
    let details = vec![detail_of(ahead_row(1, true)), detail_of(pushed)];
    let (mut harness, _host) = ahead_page("lists-read-ahead-counts", rows, details);
    harness.run_steps(3);
    let files = unit_files(&harness);
    assert!(!files.is_empty(), "the listing was saved");
    let changes = |harness: &mut Harness<'_, Scene>| harness.state_mut().services().lists.changes();
    let before = changes(&mut harness);
    rest_on(&mut harness, 1);
    until_read_ahead(&mut harness, 1);
    until_read_ahead(&mut harness, 2);
    assert_eq!(changes(&mut harness) - before, 1, "one change: the neighbour's head");
    let services = harness.state().services.as_ref().expect("made in the first frame");
    let head = services.lists.row(&pr("gl", 2)).and_then(|row| row.head_sha.clone());
    assert_eq!(head, Some("c".repeat(40)));
    assert_eq!(unit_files(&harness), files, "no unit saved again");
}

/// A search row (an update time, no head) read ahead is read again once a listing moves its update
/// time, although the head its detail planted stays.
#[test]
fn a_row_read_ahead_is_read_again_once_its_update_time_moved() {
    let listed = searched_at(ahead_row(1, true), 0);
    let details = vec![detail_of(listed.clone())];
    let (mut harness, host) = ahead_page("lists-read-ahead-again", vec![listed], details);
    rest_on(&mut harness, 1);
    until_read_ahead(&mut harness, 1);
    // A second read the rest started is in flight until the host counted it.
    wait_for_background(&mut harness);
    assert_eq!(host.detail_requests_of(1), 1, "read once for its update time");

    // Regression (review of prl-row-status round b, entry 1): the listing lands while the first
    // detail is still fresh in the page cache, which counted as a read of the new update time.
    let commented = searched_at(ahead_row(1, true), 60);
    let open = overview_unit(StateFilter::Open);
    host.answer(UnitAnswers::default().rows(&open, vec![commented.clone()]));
    host.answer_details(vec![detail_of(commented)]);
    next_listing(&mut harness, &host, 2);
    step_until(&mut harness, "the read of the new update time", |_| {
        host.detail_requests_of(1) == 2
    });
}

/// Regression (review of prl-row-status round b, entry 1): the rested row is read to its git
/// part. A push the listing brings while the first detail is fresh in the page cache is read
/// again, so the page and the git part get the new head's detail, not the old one. Asserted: the
/// second request and the new head's detail in the page cache; the git part itself is not (its
/// start and its end can fall into one frame, and no git remote answers here).
#[test]
fn a_rested_row_pushed_while_its_detail_is_fresh_is_read_again_to_its_git_part() {
    let listed = searched_at(ahead_row(1, false), 0);
    let details = vec![detail_of(listed.clone())];
    let (mut harness, host) = ahead_page("lists-read-ahead-pushed", vec![listed], details);
    rest_on(&mut harness, 1);
    until_read_ahead(&mut harness, 1);
    wait_for_background(&mut harness);
    assert_eq!(host.detail_requests_of(1), 1, "read once for its update time");

    let new_head = "c".repeat(40);
    let pushed = PullRequestSummary {
        head_sha: Some(new_head.clone()),
        ..searched_at(ahead_row(1, false), 60)
    };
    let open = overview_unit(StateFilter::Open);
    host.answer(UnitAnswers::default().rows(&open, vec![pushed.clone()]));
    host.answer_details(vec![detail_of(pushed)]);
    next_listing(&mut harness, &host, 2);
    step_until(&mut harness, "the read of the pushed head", |_| host.detail_requests_of(1) == 2);
    cv_testkit::poll_until("the pushed head's detail in the page cache", || {
        harness.step();
        let cache = &mut harness.state_mut().services().cache;
        let detail = cache.get::<PullRequestDetail>("pr|gl|acme/app|1|detail");
        detail.is_some_and(|detail| detail.head_sha == new_head)
    });
}

/// Regression (review of prl-row-status round b fix round): a neighbour read ahead to its detail
/// only is rested on while that detail is fresh in the page cache and names its listed state. The
/// deeper read takes the cached detail: no second detail request, the git part starts under the
/// head the lists took from it, and the row counts as read that deep.
#[test]
fn a_neighbour_rested_on_while_its_detail_is_fresh_is_read_to_its_git_part_from_the_cache() {
    let rows = vec![searched_at(ahead_row(1, false), 0), searched_at(ahead_row(2, false), 0)];
    let details = vec![detail_of(rows[0].clone()), detail_of(searched_at(ahead_row(2, false), 30))];
    let (mut harness, host) = ahead_page("lists-read-ahead-cached-full", rows, details);
    rest_on(&mut harness, 1);
    step_until(&mut harness, "the neighbour's detail, taken by the lists", |harness| {
        harness.state().card("gl").changes().is_changed("acme/app", 2)
    });
    wait_for_background(&mut harness);
    assert_eq!(host.detail_requests_of(2), 1, "read once beside the pointer");
    let key = pr("gl", 2).storage_key();
    let depth = harness.state().page.warming.read_depth_for_test(&key);
    assert_eq!(depth, Some(super::interest::Depth::Meta), "the detail only");

    rest_on(&mut harness, 2);
    // The git part starts in the frame of the rest and is polled first in the next one.
    step_until(&mut harness, "the git part from the cached detail", |harness| {
        harness.state().page.warming.git_row_for_test(&key).is_some()
    });
    let row = harness.state().page.warming.git_row_for_test(&key);
    let revision = row.and_then(|row| row.revision.clone());
    assert_eq!(revision, Some("a".repeat(40)), "under the head the lists took");
    step_until(&mut harness, "the read at full depth", |harness| {
        let depth = harness.state().page.warming.read_depth_for_test(&key);
        depth == Some(super::interest::Depth::Full)
    });
    // A detail request the rest sent is on record once the background ran dry.
    wait_for_background(&mut harness);
    assert_eq!(host.detail_requests_of(2), 1, "no second detail request");
}

/// Regression (closing review of prl-row-status round b, entry 5): a row that waited for a free
/// place since an earlier rest keeps the copy that rest captured. A detail fed meanwhile planted
/// its head in the lists and put it fresh into the page cache; the read then starts the git part
/// from the cache, under the head the card's row carries now, not under the captured revision.
#[test]
fn a_row_that_waited_while_a_feeder_planted_its_head_is_counted_under_that_head() {
    use cv_runtime::lists::{DetailBy, detail_row};

    let rows: Vec<_> = (1..=5).map(|number| searched_at(ahead_row(number, false), 0)).collect();
    let details = rows.iter().cloned().map(detail_of).collect();
    let (mut harness, host) = ahead_page("lists-read-ahead-waited", rows, details);
    let hold = Hold::default();
    host.hold_details(&hold);
    rest_on(&mut harness, 2);
    step_until(&mut harness, "three reads in flight", |_| {
        (1..=3).all(|number| host.detail_requests_of(number) == 1)
    });
    let key = pr("gl", 4).storage_key();
    rest_on(&mut harness, 4);
    step_until(&mut harness, "the fourth row waiting", |harness| {
        harness.state().page.warming.is_waiting_for_test(&key)
    });
    let away = row_rect(&harness, 5).center() + egui::vec2(0.0, 400.0);
    harness.hover_at(away);
    harness.step();
    assert!(harness.state().page.warming.is_waiting_for_test(&key), "still waiting");

    // A feeder (a copied link's check, the pull request page) reads the detail at a new head.
    let new_head = "c".repeat(40);
    let fed = PullRequestSummary {
        head_sha: Some(new_head.clone()),
        ..searched_at(ahead_row(4, false), 0)
    };
    harness.state().clock.advance(Duration::from_secs(5));
    let services = harness.state_mut().services();
    let asked = services.wall_now();
    let detail = detail_of(fed);
    services.lists.learn_detail(&pr("gl", 4), detail_row(&detail), DetailBy::ReadAhead, asked);
    let now = services.now();
    services.cache.put("pr|gl|acme/app|4|detail", detail, now);
    hold.release();
    step_until(&mut harness, "the git part from the cached detail", |harness| {
        harness.state().page.warming.git_row_for_test(&key).is_some()
    });
    let row = harness.state().page.warming.git_row_for_test(&key);
    let revision = row.and_then(|row| row.revision.clone());
    assert_eq!(revision, Some(new_head), "under the head the lists took");
    wait_for_background(&mut harness);
    assert_eq!(host.detail_requests_of(4), 0, "read from the page cache");
}

/// The detail read ahead names a later update time than the listing did; the lists take it, and
/// the row, now listed at the detail's time, is not read again, also once the page cache let the
/// detail go stale.
#[test]
fn a_row_read_ahead_is_not_read_again_for_the_time_its_detail_named() {
    let listed = searched_at(ahead_row(1, true), 0);
    let details = vec![detail_of(searched_at(ahead_row(1, true), 30))];
    let (mut harness, host) = ahead_page("lists-read-ahead-named", vec![listed], details);
    let hold = Hold::default();
    host.hold_details(&hold);
    rest_on(&mut harness, 1);
    step_until(&mut harness, "the read-ahead's request", |_| host.detail_requests_of(1) == 1);
    // The detail lands while the pointer is off the list: no rest plans the row in that frame.
    let away = row_rect(&harness, 1).center() + egui::vec2(0.0, 400.0);
    harness.hover_at(away);
    harness.step();
    hold.release();
    until_read_ahead(&mut harness, 1);
    let services = harness.state().services.as_ref().expect("made in the first frame");
    let updated = services.lists.row(&pr("gl", 1)).and_then(|row| row.updated_at);
    let named = row("acme/app", 1).created_at + Duration::from_secs(30);
    assert_eq!(updated, Some(named), "the lists took the detail's time");
    assert!(harness.state().card("gl").changes().is_changed("acme/app", 1), "nobody saw it");

    // A later rest, the detail no longer fresh in the page cache. The rest is seen in its frame
    // (the mark goes), and the reads it plans start in that frame too.
    harness.state_mut().services().cache.mark_outdated("pr|gl|acme/app|1|");
    rest_on(&mut harness, 1);
    step_until(&mut harness, "the rest", |harness| {
        !harness.state().card("gl").changes().is_changed("acme/app", 1)
    });
    // A read the rest started is in flight until the host counted it.
    wait_for_background(&mut harness);
    assert_eq!(host.detail_requests_of(1), 1, "read for the time its detail named");
}

/// A merge read ahead beside the pointer moves a shown row out of the open list: it leaves eased,
/// as after the user's own merge.
#[test]
fn a_row_a_detail_moved_out_of_the_filter_leaves_eased() {
    let merged = PullRequestSummary { state: PullRequestState::Merged, ..ahead_row(2, false) };
    let rows = vec![ahead_row(1, true), ahead_row(2, false)];
    let (mut harness, _host) = ahead_page("lists-read-ahead-leaves", rows, vec![detail_of(merged)]);
    rest_on(&mut harness, 1);
    step_until(&mut harness, "the merged row leaving", |harness| {
        harness.state().page.leaving_for_test() > 0
    });
    assert_eq!(numbers(&harness), Some(vec![1]));
}

/// Regression (review of prl-row-status round b, entry 3): an idle window draws no frame until
/// the read-ahead's answer wakes it, so the card's last sync lay longer before the landing than a
/// row takes to leave, and the merged row vanished at once. A card synced in the frame before
/// lets it leave eased, however long ago that frame was.
#[test]
fn a_row_a_detail_moved_out_leaves_eased_after_an_idle_gap() {
    let merged = PullRequestSummary { state: PullRequestState::Merged, ..ahead_row(2, false) };
    let rows = vec![ahead_row(1, true), ahead_row(2, false)];
    let (mut harness, host) =
        ahead_page("lists-read-ahead-leaves-idle", rows, vec![detail_of(merged)]);
    let hold = Hold::default();
    host.hold_details(&hold);
    rest_on(&mut harness, 1);
    step_until(&mut harness, "the neighbour's read", |_| host.detail_requests_of(2) == 1);
    hold.release();
    cv_testkit::poll_until("the reads' answers, without a frame", || {
        harness.state().services.as_ref().is_some_and(|it| it.background.running() == 0)
    });
    // The frame the answers wake comes longer after the last one than a row takes to leave.
    let time = harness.ctx.input(|input| input.time);
    let gap = 2.0 * f64::from(super::queries::LEAVE_SECONDS);
    harness.input_mut().time = Some(time + gap);
    harness.step();
    assert!(harness.state().page.leaving_for_test() > 0, "the merged row leaves eased");
}

/// Regression (review of prl-row-status round b, entry 7): a landed detail the lists refused was
/// counted under its own head, which the row does not carry, so its count was asked once more.
/// The git part is counted under the detail's head only when the lists took that head.
#[test]
fn a_read_ahead_detail_is_counted_under_its_head_only_once_the_lists_took_it() {
    use cv_runtime::lists::{DetailBy, detail_row};
    use cv_services::diff_stats::StatRow;

    let listed = searched_at(ahead_row(1, false), 0);
    let rows = vec![listed.clone()];
    let (mut harness, _host) = ahead_page("lists-read-ahead-counted-as", rows, Vec::new());
    let services = harness.state_mut().services();
    let key = pr("gl", 1);
    let row = StatRow::new("gl", ProviderKind::GitLab, true, false, key.storage_key(), &listed);
    let head = |sha: &str| {
        detail_of(PullRequestSummary { head_sha: Some(sha.repeat(40)), ..listed.clone() })
    };
    let (taken, refused) = (head("a"), head("c"));
    let counted = super::warm::counted_as(services, &key, row.clone(), &refused);
    assert_eq!(counted, row, "the lists hold no head: counted as listed");

    // Asked after the listing, so the lists take it.
    harness.state().clock.advance(Duration::from_secs(5));
    let services = harness.state_mut().services();
    let asked = services.wall_now();
    services.lists.learn_detail(&key, detail_row(&taken), DetailBy::ReadAhead, asked);
    let counted = super::warm::counted_as(services, &key, row.clone(), &taken);
    assert_eq!(counted.revision, Some("a".repeat(40)), "the head the lists took");
    assert_eq!(counted.target_sha, Some("b".repeat(40)));
    let counted = super::warm::counted_as(services, &key, row.clone(), &refused);
    assert_eq!(counted, row, "the lists hold another head: counted as listed");
}

/// A card of two units that both list row 1. A vote moved its update time; the first unit answers
/// the new time without votes, checks or head, the second, held until the user saw the mark, at
/// the same time with all of them. One change of the host: marked once.
#[test]
fn one_host_change_two_units_answer_in_turn_is_marked_once() {
    let at = |seconds| searched_at(row("acme/app", 1), seconds);
    let answers = |first: PullRequestSummary, second: PullRequestSummary| {
        UnitAnswers::default().rows("mine:a", vec![first]).rows("mine:b", vec![second])
    };
    let host = Host { is_split: true, ..Host::new(answers(at(0), at(0))) };
    let mut harness = page("lists-one-change-two-units", Setup::new(&[("gl", &host)]));
    settle(&mut harness);

    let hold = Hold::default();
    let full = PullRequestSummary {
        reviewers: vec![Reviewer {
            identity: someone_else(),
            vote: review_core::ReviewVote::Approved,
            is_required: false,
            is_group: false,
        }],
        checks: Some(review_core::RunStatus::Succeeded),
        head_sha: Some("a".repeat(40)),
        ..at(60)
    };
    host.answer(answers(at(60), full).held("mine:b", &hold));
    harness.state().clock.advance(Duration::from_secs(5));
    harness.state_mut().apply(ListAction::RefreshCard("gl".into()));
    step_until(&mut harness, "the first unit's answer", |harness| {
        harness.state().card("gl").changes().is_changed("acme/app", 1)
    });
    harness.state_mut().page.queries.seen(&pr("gl", 1));
    // The sync after the look takes no new copy: the next one is not the looked-at row's.
    harness.run_steps(2);
    assert!(!harness.state().card("gl").changes().is_changed("acme/app", 1), "seen");

    hold.release();
    step_until(&mut harness, "the second unit's answer", |harness| {
        let services = harness.state().services.as_ref().expect("made in the first frame");
        services.lists.row(&pr("gl", 1)).is_some_and(|row| row.checks.is_some())
    });
    settle(&mut harness);
    let card = harness.state().card("gl");
    assert!(!card.changes().is_changed("acme/app", 1), "the same change, not a second one");
}

/// The read-ahead marks a neighbour whose detail shows another head. The user opens that pull
/// request; its page opens over the fresh detail read ahead and asks none of its own, so the lists
/// count that detail as the page's read: the mark goes, as after a read of the page's own.
#[test]
fn a_page_opened_over_a_read_ahead_detail_counts_as_seen() {
    let rows = vec![ahead_row(1, true), ahead_row(2, true)];
    let pushed = PullRequestSummary { head_sha: Some("c".repeat(40)), ..ahead_row(2, true) };
    let details = vec![detail_of(ahead_row(1, true)), detail_of(pushed)];
    let (mut harness, host) = ahead_page("lists-read-ahead-opened", rows, details);
    rest_on(&mut harness, 1);
    until_read_ahead(&mut harness, 2);
    assert!(harness.state().card("gl").changes().is_changed("acme/app", 2), "nobody saw it");

    let services = harness.state_mut().services();
    let page = cv_pr_session::session::PullRequestSession::open(pr("gl", 2), services);
    assert!(page.is_ok(), "the page opens");
    harness.run_steps(2);
    // A detail the page started is in flight until the host counted it.
    wait_for_background(&mut harness);
    assert_eq!(host.detail_requests_of(2), 1, "the page asked no detail of its own");
    assert!(!harness.state().card("gl").changes().is_changed("acme/app", 2), "seen on the page");
}

// Statuses a listing brings with its rows (`cv_runtime::lists`, `rows/status.rs`).

/// Regression (prl-row-status round b, correction a): the provider's cache answered the status
/// request a slim answer's rows sent before the full ones landed; without the cache they sent a
/// real one. Rows wait while a unit of their card is on its first load, and the full answer then
/// brings the status: no request, and the columns show it.
#[test]
fn a_slim_answer_before_the_full_ones_asks_no_status() {
    let hold = Hold::default();
    let answers = UnitAnswers::default()
        .rows("mine:a", vec![row("acme/app", 1)])
        .rows("mine:b", vec![row("acme/app", 1)])
        .held("mine:b", &hold);
    let host = Host { is_split: true, ..Host::new(answers) };
    host.bring("mine:b", vec![(1, passed(None))]);
    host.answer_statuses(vec![(1, passed(None))]);
    let mut harness = page("lists-status-slim-first", Setup::new(&[("gl", &host)]));
    step_until(&mut harness, "the slim answer's row", |harness| has(harness, "Change 1"));
    harness.run_steps(5);
    assert_eq!(granted(&harness), 0, "a unit of the card is on its first load");

    hold.release();
    step_until(&mut harness, "the brought status", |harness| has(harness, PASSED));
    settle(&mut harness);
    harness.run_steps(5);
    assert_eq!(granted(&harness), 0, "the full answer brought it");
}

/// Regression (prl-row-status round b, correction a): a full search answer's rows show their checks
/// in the frame they land, and ask nothing.
#[test]
fn rows_that_bring_their_status_show_it_in_their_first_frame_and_ask_nothing() {
    let open = overview_unit(StateFilter::Open);
    let host = Host::new(UnitAnswers::default().rows(&open, vec![row("acme/app", 1)]));
    host.bring(&open, vec![(1, passed(None))]);
    host.answer_statuses(vec![(1, passed(None))]);
    let mut harness = page("lists-status-brought", Setup::new(&[("gl", &host)]));
    step_until(&mut harness, "the row", |harness| has(harness, "Change 1"));
    assert!(has(&harness, PASSED), "the row's first frame shows its checks");
    settle(&mut harness);
    harness.run_steps(5);
    assert_eq!(granted(&harness), 0, "the listing brought the status");
}

/// Regression (prl-row-status round b, correction a): the provider's cache served a search's
/// status whatever copy of the row the table held. A search that lags a detail brings an older
/// status than the row shows: it is not learned, so the card asks once per relist, and nothing
/// once the search lists the detail's update time.
#[test]
fn a_search_that_lags_a_detail_costs_one_status_request_per_relist_and_none_after() {
    let open = overview_unit(StateFilter::Open);
    let searched = PullRequestSummary {
        updated_at: Some(row("acme/app", 1).created_at),
        ..row("acme/app", 1)
    };
    let host = Host::new(UnitAnswers::default().rows(&open, vec![searched.clone()]));
    host.bring(&open, vec![(1, passed(None))]);
    host.answer_statuses(vec![(1, passed(None))]);
    let mut harness = page("lists-status-lagging-search", Setup::new(&[("gl", &host)]));
    settle(&mut harness);
    step_until(&mut harness, "the brought status", |harness| has(harness, PASSED));

    harness.state().clock.advance(Duration::from_secs(5));
    let commented = PullRequestSummary {
        updated_at: searched.updated_at.map(|at| at + Duration::from_secs(60)),
        ..searched
    };
    {
        let services = harness.state_mut().services();
        let asked = services.wall_now();
        let detail = commented.clone();
        services.lists.learn_detail(&pr("gl", 1), detail, cv_runtime::lists::DetailBy::Page, asked);
    }
    harness.run_steps(5);
    assert_eq!(granted(&harness), 0, "the detail names no other commit");

    for (round, requests) in [(2, 1), (3, 2)] {
        next_listing(&mut harness, &host, round);
        step_until(&mut harness, "the request", |_| host.status_requests() == requests);
        harness.run_steps(5);
        let lags = "one per relist while the search lags: it brought an older status";
        assert_eq!(granted(&harness), requests as u64, "{lags}");
        assert_eq!(host.status_requests(), requests, "{lags}");
    }

    host.answer(UnitAnswers::default().rows(&open, vec![commented]));
    next_listing(&mut harness, &host, 4);
    harness.run_steps(5);
    assert_eq!(granted(&harness), 2, "the search lists the detail's update time");
    assert!(has(&harness, PASSED));
}

/// The split host's units in turn: `mine:a` listing `a`, `mine:b` listing `b`.
fn split_answers(a: Vec<PullRequestSummary>, b: Vec<PullRequestSummary>) -> UnitAnswers {
    UnitAnswers::default().rows("mine:a", a).rows("mine:b", b)
}

/// Frames until the split host's units were asked `(a, b)` times in all and the lists settled. The
/// clock moves on by the list's longest interval first, so the next scheduled loads are due, and
/// after `mine:a`'s load by a second: the schedule paces `mine:b`'s 200 ms behind it.
fn next_split_listing(harness: &mut Harness<'_, Scene>, host: &Host, (a, b): (usize, usize)) {
    harness.state().clock.advance(longest_interval());
    step_until(harness, "the next listing of mine:a", |_| asked(host, "mine:a") >= a);
    harness.state().clock.advance(Duration::from_secs(1));
    step_until(harness, "the next listing of mine:b", |_| asked(host, "mine:b") >= b);
    settle(harness);
}

/// Regression (review of prl-row-status round b2, entry 5): a card's rows took the oldest answer
/// of its units as their listing time, also that of a unit that keeps failing, so once a unit of
/// the card failed for good (a group removed or out of the token's reach), no relist of the units
/// that answer renewed a status. A card's rows renew with the units that answer.
#[test]
fn a_unit_that_keeps_failing_holds_no_status_renewal_back() {
    let host = Host {
        is_split: true,
        ..Host::new(split_answers(vec![row("acme/app", 1)], vec![row("acme/app", 2)]))
    };
    host.answer_statuses(vec![(1, passed(None)), (2, passed(None))]);
    let mut harness = page("lists-status-failing-unit", Setup::new(&[("gl", &host)]));
    settle(&mut harness);
    step_until(&mut harness, "the first request", |_| host.status_requests() == 1);

    let gone = UnitAnswers::default().rows("mine:a", vec![row("acme/app", 1)]);
    host.answer(gone.failing("mine:b", not_found()));
    // The unit that is not found is asked once more, then not retried.
    for (round, requests) in [((2, 2), 2), ((3, 2), 3)] {
        next_split_listing(&mut harness, &host, round);
        step_until(&mut harness, "the renewal", |_| host.status_requests() == requests);
        harness.run_steps(5);
        let renews = "each relist of the unit that answers renews its row once";
        assert_eq!(granted(&harness), requests as u64, "{renews}");
        assert_eq!(host.status_requests_of(1), requests, "{renews}");
    }
    assert_eq!(asked(&host, "mine:b"), 2, "a unit that is not found is not retried");
}

/// Regression (review of prl-row-status round b2, entry 8): a repository page that previews rows
/// the overview brought asked their statuses at once, its own unit still on its first load, and
/// again when its own listing landed. Its rows wait for that listing.
#[test]
fn a_repository_page_over_known_rows_asks_their_status_once_its_own_listing_landed() {
    let hold = Hold::default();
    let repository = repository_unit("acme/app");
    let answers = UnitAnswers::default()
        .rows(&overview_unit(StateFilter::Open), vec![row("acme/app", 1)])
        .rows(&repository, vec![row("acme/app", 1)])
        .held(&repository, &hold);
    let host = Host::new(answers);
    host.answer_statuses(vec![(1, passed(None))]);
    host.refuse_statuses("acme/app");
    let mut harness = page("lists-status-preview-waits", Setup::new(&[("gl", &host)]));
    settle(&mut harness);
    step_until(&mut harness, "the overview's request", |_| host.status_requests() == 1);
    wait_for_background(&mut harness);
    host.refused_statuses.lock().unwrap_or_else(PoisonError::into_inner).clear();

    // The row holds no status: the overview's request failed, and that failure was its page's.
    show_repository_page(&mut harness);
    step_until(&mut harness, "the preview of the row the overview brought", |harness| {
        has(harness, "Change 1")
    });
    harness.run_steps(5);
    assert_eq!(granted(&harness), 1, "the page's own unit is on its first load");

    harness.state().clock.advance(Duration::from_secs(5));
    hold.release();
    step_until(&mut harness, "the page's own listing", |_| asked(&host, &repository) == 1);
    settle(&mut harness);
    step_until(&mut harness, "the request", |_| host.status_requests() == 2);
    harness.run_steps(5);
    assert!(has(&harness, PASSED));
    assert_eq!(granted(&harness), 2, "one request, after the page's own listing");
    assert_eq!(host.status_requests(), 2, "one request, after the page's own listing");
}

/// Regression (review of prl-row-status round b2, entry 7): the Favorites lane asked a row's status
/// while the overview's full unit, asked before it, was still on its way. That answer's status was
/// kept out, as asked earlier, and the overview's card then asked again for the row its own unit
/// brings. The full answer confirms the requested status: no card that holds it asks.
#[test]
fn a_full_answer_after_another_cards_status_request_asks_nothing_more() {
    let (full, lane) = (Hold::default(), Hold::default());
    let open = overview_unit(StateFilter::Open);
    let starred = favorite_unit("acme/app");
    let answers = UnitAnswers::default()
        .rows(&open, vec![row("acme/app", 1)])
        .rows(&starred, vec![row("acme/app", 1)])
        .held(&open, &full)
        .held(&starred, &lane);
    let host = Host::new(answers);
    host.bring(&open, vec![(1, passed(None))]);
    host.answer_statuses(vec![(1, passed(None))]);
    let setup = Setup::new(&[("gl", &host)]).starring("gl", &["acme/app"]);
    let mut harness = page("lists-status-confirmed", setup);
    step_until(&mut harness, "both loads", |_| asked(&host, &open) + asked(&host, &starred) == 2);

    harness.state().clock.advance(Duration::from_secs(5));
    lane.release();
    step_until(&mut harness, "the lane's request", |_| host.status_requests() == 1);
    step_until(&mut harness, "its answer", |harness| has(harness, PASSED));
    harness.step();
    assert_eq!(granted(&harness), 1);

    harness.state().clock.advance(Duration::from_secs(5));
    full.release();
    step_until(&mut harness, "the overview's rows", |harness| {
        harness.state().card("gl").rows().is_some_and(|rows| !rows.is_empty())
    });
    settle(&mut harness);
    wait_for_background(&mut harness);
    harness.run_steps(5);
    assert_eq!(granted(&harness), 1, "the full answer confirmed the lane's status");
    assert_eq!(host.status_requests(), 1, "the full answer confirmed the lane's status");
}

/// Regression (closing review of prl-row-status round b, entry 1): the twin of the test above in
/// the other landing order. The overview's full answer lands while the lane's status request is
/// still on its way; the requested status then replaced the listed one and dropped the time the
/// listing landed, and the overview's card asked again for the row its own unit brings.
#[test]
fn a_full_answer_during_another_cards_status_request_asks_nothing_more() {
    let (full, lane, answer) = (Hold::default(), Hold::default(), Hold::default());
    let open = overview_unit(StateFilter::Open);
    let starred = favorite_unit("acme/app");
    let answers = UnitAnswers::default()
        .rows(&open, vec![row("acme/app", 1)])
        .rows(&starred, vec![row("acme/app", 1)])
        .held(&open, &full)
        .held(&starred, &lane);
    let host = Host::new(answers);
    host.bring(&open, vec![(1, passed(None))]);
    host.answer_statuses(vec![(1, passed(None))]);
    host.hold_statuses(&answer);
    let setup = Setup::new(&[("gl", &host)]).starring("gl", &["acme/app"]);
    let mut harness = page("lists-status-confirmed-in-flight", setup);
    step_until(&mut harness, "both loads", |_| asked(&host, &open) + asked(&host, &starred) == 2);

    harness.state().clock.advance(Duration::from_secs(5));
    lane.release();
    step_until(&mut harness, "the lane's request", |_| host.status_requests() == 1);

    harness.state().clock.advance(Duration::from_secs(5));
    full.release();
    step_until(&mut harness, "the overview's rows", |harness| {
        harness.state().card("gl").rows().is_some_and(|rows| !rows.is_empty())
    });
    harness.state().clock.advance(Duration::from_secs(5));
    answer.release();
    // The request's task writes its answer into the lists before it ends.
    wait_for_background(&mut harness);
    settle(&mut harness);
    wait_for_background(&mut harness);
    harness.run_steps(5);
    assert_eq!(granted(&harness), 1, "the full answer confirmed the lane's status");
    assert_eq!(host.status_requests(), 1, "the full answer confirmed the lane's status");
}

/// Regression (review of prl-row-status round b2, entries 2 and 13): only a hand-built row held a
/// vote's expiry, so nothing proved that a laid vote makes its row ask. A vote on a row of a card
/// of two units, of which only one lists the row, asks the row's status once at its expiry: that
/// unit's answer at the expiry does not move the card's listing time. The answer names the
/// reviewers and ends the vote.
#[test]
fn a_vote_past_its_expiry_asks_the_status_of_its_row_once() {
    let host = Host {
        is_split: true,
        ..Host::new(split_answers(vec![row("acme/app", 1)], vec![row("acme/app", 2)]))
    };
    host.answer_statuses(vec![(1, passed(Some(Vec::new()))), (2, passed(Some(Vec::new())))]);
    let mut harness = page("lists-status-vote-expiry", Setup::new(&[("gl", &host)]));
    settle(&mut harness);
    step_until(&mut harness, "the first request", |_| host.status_requests() == 1);
    wait_for_background(&mut harness);
    // The other unit's next load stays on its way: the card's listing time stands still.
    let other = Hold::default();
    let rows = split_answers(vec![row("acme/app", 1)], vec![row("acme/app", 2)]);
    host.answer(rows.held("mine:b", &other));

    harness.state().clock.advance(Duration::from_secs(5));
    let zoe = UserIdentity {
        id: "77".into(),
        display_name: "Zoe Reviewer".into(),
        login: Some("zoe".into()),
        avatar_url: None,
    };
    {
        let services = harness.state_mut().services();
        let vote = Effect::Vote(review_core::ReviewVote::Approved);
        assert!(writes::record(services, &pr("gl", 1), vote, Some(zoe)));
    }
    settle(&mut harness);
    harness.run_steps(5);
    let reviewers = |harness: &Harness<'_, Scene>| {
        let services = harness.state().services.as_ref().expect("made in the first frame");
        services.lists.row(&pr("gl", 1)).map(|row| row.reviewers.len())
    };
    assert_eq!(reviewers(&harness), Some(1), "the vote shows");
    assert_eq!(granted(&harness), 1, "inside the window nothing asks");

    // The other unit's interval passes too; its load stays on its way.
    harness.state().clock.advance(Duration::from_secs(125));
    step_until(&mut harness, "the status at the expiry", |_| host.status_requests() == 2);
    step_until(&mut harness, "the status's word on the votes", |harness| {
        reviewers(harness) == Some(0)
    });
    harness.run_steps(5);
    assert_eq!(granted(&harness), 2, "one request at the expiry, none after");
    assert_eq!(host.status_requests_of(1), 2, "for the voted row");
    other.release();
}

/// Regression (review of prl-row-status round b2, entry 15): no test above the due rule drove a
/// row that leaves the full search while a slim unit keeps listing it. The status the full search
/// brought last must not answer for it for good: once the card relisted without it, the row asks.
#[test]
fn a_row_the_full_search_stops_listing_asks_its_status_once() {
    let host = Host {
        is_split: true,
        ..Host::new(split_answers(vec![row("acme/app", 1)], vec![row("acme/app", 1)]))
    };
    host.bring("mine:b", vec![(1, passed(None))]);
    let failed =
        RowStatus { checks: vec![Check::new("build", CheckState::Failed)], ..RowStatus::default() };
    host.answer_statuses(vec![(1, failed)]);
    let mut harness = page("lists-status-left-the-search", Setup::new(&[("gl", &host)]));
    settle(&mut harness);
    harness.run_steps(5);
    assert_eq!(granted(&harness), 0, "the full unit brought the status");
    assert!(has(&harness, PASSED));

    host.answer(split_answers(vec![row("acme/app", 1)], Vec::new()));
    next_split_listing(&mut harness, &host, (2, 2));
    step_until(&mut harness, "the request", |_| host.status_requests() == 1);
    wait_for_background(&mut harness);
    step_until(&mut harness, "the requested status", |harness| !has(harness, PASSED));
    assert_eq!(granted(&harness), 1);
}
