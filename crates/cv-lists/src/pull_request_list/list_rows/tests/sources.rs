//! Every source of a list says its own state and offers its own way out (plan section 3, switch
//! plan section "States", lane B): real pages over a scripted host on a manual clock.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};

use cv_runtime::intents;
use cv_runtime::route::{Navigator, Route};
use cv_services::Services;
use cv_testkit::clock::ManualClock;
use cv_testkit::provider::{Hold, Script, Scripted, UnitAnswers, ask_unit, unit};
use cv_testkit::{Clicks, ScratchDir, samples};
use cv_widgets::freshness::action;
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use review_core::listing::{Keep, ListAsk, Listed, Truncated, UnitRequest, UnitRows};
use review_core::{
    AccessProblem, Clock, Connection, ProblemAction, ProviderError, ProviderKind, PullRequestScope,
    RepositoryInfo, StateFilter, WallTime,
};
use review_store::ListFilters;

use crate::pull_request_list::filters::BROWSE_REPOSITORIES;
use crate::pull_request_list::queries::{CardFreshness, Moment, card_freshness};
use crate::pull_request_list::{ListSource, PullRequestListPage};

mod known;
mod opening;

const START: WallTime = WallTime::from_unix_millis(1_700_000_000_000);

/// A scripted unit's answer, as `async_trait` shapes `Script::load_unit`.
type Answer<'a> = Pin<Box<dyn Future<Output = review_core::Result<UnitRows>> + Send + 'a>>;

/// A scripted host: answers per unit (rows, failures, holds), whole answers for units that carry
/// an access problem or a row limit, and every unit it was asked. A starred repository's unit and
/// the repository page's are labelled with the repository; the overview lists `overview` when set.
#[derive(Clone, Default)]
struct Host {
    answers: Arc<Mutex<UnitAnswers>>,
    whole: Arc<Mutex<HashMap<String, UnitRows>>>,
    asked: Arc<Mutex<Vec<String>>>,
    overview: Vec<&'static str>,
    /// The repository page and the Favorites lane list a repository through one unit
    /// ([`shared_unit`]), as every provider plans it.
    shares_units: bool,
}

impl Host {
    fn new(answers: UnitAnswers) -> Self {
        Self { answers: Arc::new(Mutex::new(answers)), ..Self::default() }
    }

    fn answer(&self, answers: UnitAnswers) {
        *self.answers.lock().unwrap_or_else(PoisonError::into_inner) = answers;
    }

    fn whole(self, id: &str, rows: UnitRows) -> Self {
        self.whole.lock().unwrap_or_else(PoisonError::into_inner).insert(id.to_owned(), rows);
        self
    }

    fn asked(&self, id: &str) -> usize {
        let asked = self.asked.lock().unwrap_or_else(PoisonError::into_inner);
        asked.iter().filter(|asked| *asked == id).count()
    }
}

impl Script for Host {
    fn list_units(&self, ask: &ListAsk) -> Listed {
        let named = ask.repository.clone().or_else(|| ask.repositories.first().cloned());
        let units = match named {
            Some(label) if self.shares_units => {
                let id = format!("repo:{label}:{}", ask.state.name());
                let id = review_core::listing::UnitId::new(&id);
                vec![review_core::listing::ListUnit { id, label, ..ask_unit(ask) }]
            }
            Some(label) => vec![review_core::listing::ListUnit { label, ..ask_unit(ask) }],
            None if self.overview.is_empty() => vec![ask_unit(ask)],
            None => self.overview.iter().map(|id| unit(id)).collect(),
        };
        Listed { units, keep: Keep::All, awaits: Vec::new() }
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
        let id = request.unit.id.to_string();
        self.asked.lock().unwrap_or_else(PoisonError::into_inner).push(id.clone());
        cv_testkit::signal::notify();
        let whole = self.whole.lock().unwrap_or_else(PoisonError::into_inner).get(&id).cloned();
        let answers = self.answers.lock().unwrap_or_else(PoisonError::into_inner).clone();
        Box::pin(async move {
            match whole {
                Some(rows) => Ok(rows),
                None => answers.answer(request).await,
            }
        })
    }
}

/// The overview's unit in its default filters.
fn overview_unit() -> String {
    ask_unit(&crate::pull_request_list::queries::ask(
        PullRequestScope::Visible,
        StateFilter::Open,
        None,
    ))
    .id
    .to_string()
}

/// The unit of the starred `repository` in the overview's default filters.
fn favorite_unit(repository: &str) -> String {
    let ask = ListAsk {
        repositories: vec![repository.to_owned()],
        ..crate::pull_request_list::queries::ask(PullRequestScope::Visible, StateFilter::Open, None)
    };
    ask_unit(&ask).id.to_string()
}

/// The one unit of `repository` in state Open of a host that [`Host::shares_units`].
fn shared_unit(repository: &str) -> String {
    format!("repo:{repository}:{}", StateFilter::Open.name())
}

/// The repository page's unit of `repository` in its default filters.
fn repository_unit(repository: &str) -> String {
    repository_unit_in(repository, ListFilters::default().repository_state)
}

/// The repository page's unit of `repository` in the state filter `state`.
fn repository_unit_in(repository: &str, state: StateFilter) -> String {
    let source =
        ListSource::Repository { connection_id: "gl".into(), repository_key: repository.into() };
    let filters = ListFilters { repository_state: state, ..ListFilters::default() };
    let (scope, state) = PullRequestListPage::new(source).query(&filters);
    let ask = crate::pull_request_list::queries::ask(scope, state, Some(repository.to_owned()));
    ask_unit(&ask).id.to_string()
}

fn status(status: u16) -> ProviderError {
    ProviderError::Status { status, path: "/list".into(), body: String::new() }
}

fn network() -> ProviderError {
    ProviderError::Network("offline".into())
}

/// The page of `source` over the GitLab connection `gl`, answered by `host`, with `stars`.
struct Scene {
    services: Option<Services>,
    page: PullRequestListPage,
    navigator: Navigator,
    host: Host,
    stars: Vec<&'static str>,
    /// What the Repositories page cached of the connection's repositories.
    repositories: Vec<RepositoryInfo>,
    /// Settings the test sets before the first frame.
    prepare: fn(&mut Services),
    /// Another page shows: each frame reads the page ahead (`PullRequestListPage::warm`) instead
    /// of showing it.
    is_hidden: bool,
    clock: ManualClock,
    dir: Arc<ScratchDir>,
}

impl Scene {
    fn services(&mut self) -> &mut Services {
        self.services.as_mut().expect("made in the first frame")
    }

    fn make(&self, ctx: egui::Context) -> Services {
        let host = self.host.clone();
        let factory = move |_: Connection, _| {
            let provider: Arc<dyn review_core::Provider> = Arc::new(Scripted(host.clone()));
            provider
        };
        let mut services = Services::new(ctx, self.dir.app_paths(), factory);
        let connection = Connection {
            token: Some("scripted".into()),
            ..samples::connection("gl", ProviderKind::GitLab, "https://gitlab.example.com")
        };
        let cached = crate::repositories::unsearched_key(&connection);
        services.cache.put(&cached, self.repositories.clone(), 0.0);
        services.connections.upsert(connection).expect("the test profile keeps tokens");
        for repository in &self.stars {
            services.settings.favorites.toggle("gl", repository);
        }
        (self.prepare)(&mut services);
        services.set_clock(Arc::new(self.clock.clone()));
        services
    }
}

fn page(
    name: &str,
    source: ListSource,
    host: &Host,
    stars: &[&'static str],
) -> Harness<'static, Scene> {
    page_with(name, (source, Vec::new()), host, stars)
}

/// [`page`], with the connection's `repositories` cached as the Repositories page caches them.
fn page_with(
    name: &str,
    (source, repositories): (ListSource, Vec<RepositoryInfo>),
    host: &Host,
    stars: &[&'static str],
) -> Harness<'static, Scene> {
    prepared(name, (source, repositories), host, (stars, |_| {}))
}

/// [`page_with`], with settings `prepare` sets before the first frame.
fn prepared(
    name: &str,
    (source, repositories): (ListSource, Vec<RepositoryInfo>),
    host: &Host,
    (stars, prepare): (&[&'static str], fn(&mut Services)),
) -> Harness<'static, Scene> {
    let dir = Arc::new(ScratchDir::new(name));
    prepared_in(dir, (source, repositories), host, (stars, prepare))
}

/// [`prepared`] in the data folder `dir`: a second harness on the same folder is the next run.
fn prepared_in(
    dir: Arc<ScratchDir>,
    (source, repositories): (ListSource, Vec<RepositoryInfo>),
    host: &Host,
    (stars, prepare): (&[&'static str], fn(&mut Services)),
) -> Harness<'static, Scene> {
    let state = Scene {
        services: None,
        page: PullRequestListPage::new(source),
        navigator: Navigator::default(),
        host: host.clone(),
        stars: stars.to_vec(),
        repositories,
        prepare,
        is_hidden: false,
        clock: ManualClock::new(START),
        dir,
    };
    Harness::builder().with_size([1280.0, 900.0]).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, scene: &mut Scene| {
            if scene.services.is_none() {
                cv_base::theme::fonts::install(ui.ctx());
                scene.services = Some(scene.make(ui.ctx().clone()));
            }
            let Scene { services, page, navigator, is_hidden, .. } = scene;
            let services = services.as_mut().expect("made above");
            if *is_hidden {
                page.warm(services);
            } else {
                page.show(ui, services, navigator);
            }
            services.end_frame(ui.ctx());
        },
        state,
    )
}

fn overview(name: &str, host: &Host) -> Harness<'static, Scene> {
    page(name, ListSource::Overview, host, &[])
}

/// Steps until every leased list has nothing left to do, then one frame more.
fn settle(harness: &mut Harness<'_, Scene>) {
    cv_testkit::poll_until("the lists to settle", || {
        harness.step();
        let state = harness.state();
        let Some(services) = &state.services else {
            return false;
        };
        let leased = state.page.queries.leasing().leased();
        let keys: Vec<_> = leased.chain(state.page.favorites.leasing().leased()).cloned().collect();
        !keys.is_empty() && services.lists.is_settled(&keys)
    });
    harness.run_steps(3);
}

fn has(harness: &Harness<'_, Scene>, label: &str) -> bool {
    harness.query_by_label_contains(label).is_some()
}

fn button(harness: &Harness<'_, Scene>, label: &str) -> egui::Rect {
    harness.get_by_role_and_label(Role::Button, label).rect()
}

fn opened(harness: &Harness<'_, Scene>) -> Vec<String> {
    let commands = harness.output().platform_output.commands.clone();
    let urls = commands.into_iter().filter_map(|command| match command {
        egui::OutputCommand::OpenUrl(open) => Some(open.url),
        _ => None,
    });
    urls.collect()
}

fn routed(harness: &mut Harness<'_, Scene>) -> Option<Route> {
    harness.state_mut().navigator.take().0.map(|request| request.route)
}

/// The state of the overview's card `gl` now.
fn card_state(harness: &Harness<'_, Scene>) -> Option<CardFreshness> {
    let card = &harness.state().page.queries.cards()[0];
    card_freshness::of(card, &Moment::at(harness.state().clock.wall()))
}

/// A unit's answer that left out an organisation, with `actions` as its ways out.
fn blocked(actions: Vec<ProblemAction>) -> UnitRows {
    let access = AccessProblem {
        status: 403,
        credential: review_core::Credential::Token,
        title: "acme hides its pull requests from this token".into(),
        fix: "Authorize the token for acme".into(),
        actions,
    };
    UnitRows { access: Some(access), ..UnitRows::full(vec![samples::summary("acme/app", 1)]) }
}

/// Regression: a refused token said "Not loaded" with Retry, which a refusal never cures. It says
/// "Sign-in needed" with Fix, on the chip and in the card's note, and Fix opens the setup.
#[test]
fn a_refused_token_says_sign_in_needed_and_offers_fix() {
    let host = Host::new(UnitAnswers::default().failing(&overview_unit(), status(401)));
    let mut harness = overview("sources-refused", &host);
    settle(&mut harness);
    assert!(has(&harness, "gl: Sign-in needed"));
    assert!(has(&harness, "Pull requests: Sign-in needed"), "the page's slot");
    assert!(harness.query_by_role_and_label(Role::Button, "Fix").is_some(), "the note's way out");
    harness.click_at(button(&harness, "Fix gl"));
    harness.step();
    assert_eq!(
        intents::take_fix_request(&harness.ctx).map(|request| request.connection_id).as_deref(),
        Some("gl")
    );
}

/// Regression: an organisation hidden by single sign-on had no state of its own. It says "Needs SSO
/// for {org}" from the action's organisation, and Authorize opens that action's page.
#[test]
fn a_blocked_organisation_offers_authorize() {
    let action = ProblemAction {
        label: "Authorize for acme".into(),
        url: "https://gitlab.example.com/orgs/acme/sso".into(),
        organization: Some("acme".into()),
    };
    let host = Host::default().whole(&overview_unit(), blocked(vec![action]));
    let mut harness = overview("sources-sso", &host);
    settle(&mut harness);
    assert!(has(&harness, "gl: Needs SSO for acme"));
    assert!(has(&harness, "Change 1"), "the rows the token sees stay");
    harness.click_at(button(&harness, "Authorize gl"));
    harness.step();
    assert_eq!(opened(&harness), ["https://gitlab.example.com/orgs/acme/sso"]);
}

/// An access problem without a page to fix it is the token's: "Sign-in needed" with Fix, never a
/// text without a way out.
#[test]
fn a_blocked_source_without_a_link_offers_fix() {
    let host = Host::default().whole(&overview_unit(), blocked(Vec::new()));
    let mut harness = overview("sources-blocked-no-link", &host);
    settle(&mut harness);
    assert!(has(&harness, "gl: Sign-in needed"));
    assert!(matches!(
        card_state(&harness),
        Some(CardFreshness::SignInNeeded { message, .. }) if message.starts_with("acme hides")
    ));
    harness.click_at(button(&harness, "Fix gl"));
    harness.step();
    assert_eq!(
        intents::take_fix_request(&harness.ctx).map(|request| request.connection_id).as_deref(),
        Some("gl")
    );
}

/// Regression: a starred repository that is gone said "Not updated" with Retry. It says
/// "Repository not found" with Remove star and "Open repositories", in the lane's chip and note;
/// Remove star unstars it.
#[test]
fn a_starred_repository_that_is_gone_offers_remove_star() {
    let answers = UnitAnswers::default()
        .rows(&overview_unit(), Vec::new())
        .failing(&favorite_unit("acme/gone"), status(404));
    let host = Host::new(answers);
    let mut harness = page("sources-gone-star", ListSource::Overview, &host, &["acme/gone"]);
    settle(&mut harness);
    assert!(has(&harness, "Favorites: Repository not found"));
    assert!(harness.query_by_role_and_label(Role::Button, "Open repositories Favorites").is_some());
    assert!(harness.query_by_role_and_label(Role::Button, "Remove star").is_some(), "the note");
    harness.click_at(button(&harness, "Remove star Favorites"));
    harness.run_steps(2);
    let favorites = &harness.state_mut().services().settings.favorites;
    assert!(!favorites.contains("gl", "acme/gone"), "the star is gone");
}

/// The same on the repository's own page: no star to remove, only the way to the repositories of
/// its connection (review of round b's last round, entry 10).
#[test]
fn a_gone_repository_page_offers_the_repositories() {
    let host =
        Host::new(UnitAnswers::default().failing(&repository_unit("acme/gone"), status(404)));
    let source =
        ListSource::Repository { connection_id: "gl".into(), repository_key: "acme/gone".into() };
    let mut harness = page("sources-gone-page", source, &host, &[]);
    settle(&mut harness);
    assert!(has(&harness, "acme/gone: Repository not found"));
    assert!(harness.query_by_label_contains("Remove star").is_none());
    harness.click_at(button(&harness, "Open repositories acme/gone"));
    harness.step();
    let connection = Route::Connection { connection_id: "gl".into() };
    assert_eq!(routed(&mut harness), Some(connection), "its connection's repositories");
}

/// Regression: one failing unit failed the whole header with the first failure's text. Two of
/// three starred repositories fail in different ways: the lane says "2 of 3 not updated", Show
/// lists both with their own actions and "Retry all", and Retry of one asks that one only.
#[test]
fn the_failed_sources_list_names_each_source_and_its_action() {
    let answers = UnitAnswers::default()
        .rows(&overview_unit(), Vec::new())
        .rows(&favorite_unit("acme/a"), vec![samples::summary("acme/a", 1)])
        .failing(&favorite_unit("acme/b"), status(404))
        .failing(&favorite_unit("acme/c"), network());
    let host = Host::new(answers);
    let stars = ["acme/a", "acme/b", "acme/c"];
    let mut harness = page("sources-partly-failed", ListSource::Overview, &host, &stars);
    settle(&mut harness);
    assert!(has(&harness, "Favorites: 2 of 3 not updated"));
    harness.click_at(button(&harness, "Show Favorites"));
    harness.run_steps(2);
    assert!(harness.query_by_role_and_label(Role::Button, "Remove star acme/b").is_some());
    assert!(harness.query_by_role_and_label(Role::Button, "Retry acme/c").is_some());
    assert!(harness.query_by_label("Retry all").is_some());
    assert!(harness.query_by_label_contains("Retry acme/a").is_none(), "it answered");

    harness.click_at(button(&harness, "Retry acme/c"));
    settle(&mut harness);
    assert_eq!(host.asked(&favorite_unit("acme/c")), 2, "the retried source");
    assert_eq!(host.asked(&favorite_unit("acme/a")), 1, "no other source");
    let journal: Vec<String> =
        harness.state_mut().services().lists.journal().map(str::to_owned).collect();
    assert_eq!(host.asked(&favorite_unit("acme/b")), 1, "{journal:#?}");
}

/// Regression: when every source failed in a different way, the lane showed the most pressing
/// kind alone and hid the others' ways out. Two starred repositories, one gone and one offline,
/// say "2 of 2 not updated", and each keeps its own action.
#[test]
fn every_source_failed_in_different_ways_keeps_each_way_out() {
    let answers = UnitAnswers::default()
        .rows(&overview_unit(), Vec::new())
        .failing(&favorite_unit("acme/b"), status(404))
        .failing(&favorite_unit("acme/c"), network());
    let host = Host::new(answers);
    let stars = ["acme/b", "acme/c"];
    let mut harness = page("sources-all-failed", ListSource::Overview, &host, &stars);
    settle(&mut harness);
    assert!(has(&harness, "Favorites: 2 of 2 not updated"));
    harness.click_at(button(&harness, "Show Favorites"));
    harness.run_steps(2);
    assert!(harness.query_by_role_and_label(Role::Button, "Remove star acme/b").is_some());
    assert!(harness.query_by_role_and_label(Role::Button, "Retry acme/c").is_some());
}

/// A card of three units of which one answered says "Loading 1 of 3" and names the two still
/// loading; after them it says when it was checked.
#[test]
fn several_sources_loading_say_k_of_n() {
    let hold = Hold::default();
    let answers = UnitAnswers::default()
        .rows("mine:a", vec![samples::summary("acme/app", 1)])
        .rows("mine:b", Vec::new())
        .rows("mine:c", Vec::new())
        .held("mine:b", &hold)
        .held("mine:c", &hold);
    let host = Host { overview: vec!["mine:a", "mine:b", "mine:c"], ..Host::new(answers) };
    let mut harness = overview("sources-loading", &host);
    cv_testkit::poll_until("the first unit's rows", || {
        harness.step();
        has(&harness, "Change 1")
    });
    assert!(has(&harness, "gl: Loading 1 of 3"));
    let pending = vec!["mine:b".to_owned(), "mine:c".to_owned()];
    assert_eq!(card_state(&harness), Some(CardFreshness::Loading { done: 1, of: 3, pending }));

    hold.release();
    settle(&mut harness);
    assert!(has(&harness, "gl: Checked"));
}

/// Regression: a failed refresh never said when it is tried again. With rows kept, its tooltip
/// ends with " Next try in {countdown}."
#[test]
fn a_planned_retry_names_its_time() {
    let answers =
        || UnitAnswers::default().rows(&overview_unit(), vec![samples::summary("acme/app", 1)]);
    let host = Host::new(answers());
    let mut harness = overview("sources-next-try", &host);
    settle(&mut harness);
    host.answer(UnitAnswers::default().failing(&overview_unit(), network()));
    harness.click_at(button(&harness, "Refresh gl"));
    settle(&mut harness);
    assert!(has(&harness, "gl: Not updated"));
    assert!(matches!(card_state(&harness), Some(CardFreshness::Failed { next_try: Some(_), .. })));
    harness.hover_at(harness.get_by_label("gl: Not updated").rect().center());
    harness.run_steps(60);
    let tooltip = harness.query_by_label_contains("The last refresh failed");
    let text = tooltip.map(|node| format!("{node:?}")).unwrap_or_default();
    assert!(harness.query_by_label_contains(" Next try in ").is_some(), "{text}");
}

/// The repository page of `repository` on `gl`.
fn repository_page(repository: &str) -> ListSource {
    ListSource::Repository { connection_id: "gl".into(), repository_key: repository.into() }
}

/// An answer of `rows` cut at its row limit, of `total` rows on the host.
fn cut(rows: Vec<review_core::PullRequestSummary>, total: Option<u64>) -> UnitRows {
    let truncated = Truncated { shown: rows.len(), total };
    UnitRows { truncated: Some(truncated), ..UnitRows::full(rows) }
}

/// Regression: a connection's card cut at its row limit offered "Open repositories" and told the
/// user to star one, though the overview's repository filter lists a repository's own newest rows.
/// The footer says how many show and "Choose repository" opens the repository picker.
#[test]
fn a_cut_overview_card_offers_the_repository_filter() {
    let rows = vec![samples::summary("acme/app", 1), samples::summary("acme/app", 2)];
    let host = Host::default().whole(&overview_unit(), cut(rows, Some(250)));
    let mut harness = overview("sources-cut-overview", &host);
    settle(&mut harness);
    assert!(has(&harness, "Showing the newest 2 pull requests."));
    assert!(!has(&harness, "Star a repository to list all of its pull requests"), "the old text");
    let browse = |harness: &Harness<'_, Scene>| {
        harness.query_by_role_and_label(Role::MenuItem, BROWSE_REPOSITORIES).is_some()
    };
    assert!(!browse(&harness), "the picker is closed");
    harness.click_at(button(&harness, action::CHOOSE_REPOSITORY));
    // The click's frame asks, the next opens the picker, its first frame measures the list.
    harness.run_steps(5);
    assert!(browse(&harness), "the repository picker opened");
    assert_eq!(routed(&mut harness), None, "the page stays");
}

/// Pull request `number` of `repository` as GitHub and GitLab list it: with the host's update time.
fn updated(repository: &str, number: u64) -> review_core::PullRequestSummary {
    let summary = samples::summary(repository, number);
    review_core::PullRequestSummary { updated_at: Some(summary.created_at), ..summary }
}

/// A card of one repository cut at its row limit says how many of the most recently updated pull
/// requests show and of how many, and opens the repository on its host where its web address is
/// at hand; without one it only says so.
#[test]
fn a_cut_repository_card_names_its_count_and_total() {
    let unit = repository_unit("acme/app");
    let rows = vec![updated("acme/app", 1), updated("acme/app", 2)];
    let host = Host::default().whole(&unit, cut(rows, Some(250)));
    let info = RepositoryInfo {
        key: "acme/app".into(),
        name: "app".into(),
        description: None,
        web_url: "https://gitlab.example.com/acme/app".into(),
        default_branch: Some("main".into()),
    };
    let source = (repository_page("acme/app"), vec![info]);
    let mut harness = page_with("sources-cut-repository", source, &host, &[]);
    settle(&mut harness);
    assert!(has(&harness, "Showing the 2 most recently updated pull requests of 250."));
    harness.click_at(button(&harness, "Open acme/app in browser"));
    harness.step();
    assert_eq!(opened(&harness), ["https://gitlab.example.com/acme/app"]);

    let host = Host::default().whole(&unit, cut(vec![updated("acme/app", 1)], None));
    let mut harness =
        page("sources-cut-repository-unknown", repository_page("acme/app"), &host, &[]);
    settle(&mut harness);
    assert!(has(&harness, "Showing the 1 most recently updated pull request."));
    let action = harness.query_by_role_and_label(Role::Button, "Open acme/app in browser");
    assert!(action.is_none(), "no web address at hand: no action");
}

/// The connection `gl` as an Azure DevOps organization.
fn on_azure_devops(services: &mut Services) {
    let connection = Connection {
        token: Some("scripted".into()),
        ..samples::connection("gl", ProviderKind::AzureDevOps, "https://dev.azure.com/acme")
    };
    services.connections.upsert(connection).expect("the test profile keeps tokens");
}

/// Regression (the release check of 0.1.12): a cut Azure DevOps repository card said it showed
/// the most recently updated pull requests, but Azure DevOps rows carry no update time and its
/// lists come newest created first. Its footer says it shows the newest ones.
#[test]
fn a_cut_azure_devops_repository_card_says_newest() {
    let unit = repository_unit("acme/app");
    let rows = vec![samples::summary("acme/app", 2), samples::summary("acme/app", 1)];
    assert!(rows.iter().all(|row| row.updated_at.is_none()), "as Azure DevOps lists them");
    let host = Host::default().whole(&unit, cut(rows, None));
    let source = (repository_page("acme/app"), Vec::new());
    let mut harness = prepared("sources-cut-azure", source, &host, (&[], on_azure_devops));
    settle(&mut harness);
    let services = harness.state().services.as_ref();
    let kind = services.and_then(|services| services.connections.find("gl")).map(|it| it.kind);
    assert_eq!(kind, Some(ProviderKind::AzureDevOps), "the card's connection");
    assert!(has(&harness, "Showing the newest 2 pull requests."), "the order Azure DevOps lists");
    assert!(!has(&harness, "most recently updated"), "no order the rows cannot tell");
}

/// Regression: one failed source of a card marked every row of it "was not updated", also the rows
/// of the source that answered. Only a row every source that names it failed says so, naming the
/// source; the card's header still names the failed one.
#[test]
fn a_row_of_a_healthy_source_carries_no_failure() {
    let healthy = || UnitAnswers::default().rows("mine:a", vec![samples::summary("acme/app", 1)]);
    let answers = healthy().rows("mine:b", vec![samples::summary("acme/app", 2)]);
    let host = Host { overview: vec!["mine:a", "mine:b"], ..Host::new(answers) };
    let mut harness = overview("sources-row-failure", &host);
    settle(&mut harness);
    host.answer(healthy().failing("mine:b", network()));
    harness.click_at(button(&harness, "Refresh gl"));
    settle(&mut harness);
    let state = card_state(&harness);
    let names = matches!(&state, Some(CardFreshness::Failed { message, .. }) if message.starts_with("mine:b: "));
    assert!(names, "the header names the failed source: {state:?}");
    let failed: Vec<String> = harness
        .query_all_by_label_contains("was not updated")
        .filter_map(|node| node.accesskit_node().label())
        .collect();
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert!(failed[0].starts_with("!2 was not updated: mine:b: "), "{failed:?}");
}
