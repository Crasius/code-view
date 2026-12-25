use std::collections::BTreeSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use cv_runtime::lists::policy::{BACKGROUND, KEPT, Schedule};
use cv_runtime::lists::{ListKey, Origin, UnitNote};
use cv_services::Services;
use cv_testkit::clock::ManualClock;
use cv_testkit::provider::{Hold, Script, Scripted, UnitAnswers, ask_unit, unit};
use cv_testkit::{ScratchDir, samples};
use review_core::http::Api;
use review_core::listing::{Keep, ListAsk, Listed, UnitRequest, UnitRows};
use review_core::{
    Connection, ProviderError, ProviderKind, PullRequestScope, StateFilter, WallTime,
};

use super::{Asked, ConnectionQueries, ConnectionResult, Moment, cache_stamp, card_freshness};
use crate::pull_request_list::ListSource;
use crate::pull_request_list::favorites::FavoriteQueries;
use crate::pull_request_list::pauses::Pauses;

struct NoScript;

impl cv_testkit::provider::Script for NoScript {}

/// Services in `scratch` whose providers answer as an empty platform; it stores no connection.
pub(in crate::pull_request_list) fn services(scratch: &ScratchDir) -> Services {
    Services::new(egui::Context::default(), scratch.app_paths(), |_, _| {
        Arc::new(cv_testkit::provider::Scripted(NoScript))
    })
}

fn github(token: Option<&str>) -> Connection {
    Connection {
        id: "gh-1".into(),
        name: "GitHub".into(),
        kind: ProviderKind::GitHub,
        base_url: ProviderKind::GitHub.default_base_url().expect("a cloud platform").into(),
        organizations: vec!["acme".into()],
        token: token.map(str::to_owned),
        password: None,
    }
}

/// The overview's one card of `services`' connection.
fn overview_card(services: &mut Services) -> ConnectionResult {
    let mut queries = ConnectionQueries::default();
    let (scope, state) = (PullRequestScope::Visible, StateFilter::Open);
    queries.ensure(services, &ListSource::Overview, scope, state, Asked::ByOwner);
    let mut cards = std::mem::take(&mut queries.results);
    assert_eq!(cards.len(), 1);
    cards.remove(0)
}

#[test]
fn an_edited_connection_lists_under_a_cache_key_of_its_own() {
    let connection = github(None);
    let renamed = Connection { name: "Work".into(), ..connection.clone() };
    assert_eq!(cache_stamp(&connection), cache_stamp(&renamed), "a new name lists the same rows");
    let edits = [
        Connection { organizations: vec!["acme".into(), "umbrella".into()], ..connection.clone() },
        Connection { token: Some("token".into()), ..connection.clone() },
        Connection { base_url: "https://github.example.com".into(), ..connection.clone() },
    ];
    for edited in &edits {
        assert_ne!(cache_stamp(&connection), cache_stamp(edited), "{:?}", edited.organizations);
        assert!(cache_stamp(edited).starts_with("gh-1|"), "{}", cache_stamp(edited));
    }

    // The card's list follows the stamp the lists hold: an added token lists anew.
    let scratch = ScratchDir::new("lists-edited-connection-key");
    let mut services = services(&scratch);
    services.connections.upsert(connection).expect("stored");
    services.end_frame(&services.background.ctx());
    let before = overview_card(&mut services).key().cloned().expect("a stamp");
    services.connections.upsert(github(Some("token"))).expect("stored");
    services.end_frame(&services.background.ctx());
    let after = overview_card(&mut services).key().cloned().expect("a stamp");
    assert_eq!(before.connection.id, after.connection.id);
    assert_ne!(before, after, "a token added lists under a key of its own");
}

/// A card's listing waits for the pause of an API its units go through (`ListUnit::api`): a
/// search's for GraphQL, a REST list's for REST; a load under way is held, not spinning.
#[test]
fn a_card_is_held_by_the_pause_of_its_units_api() {
    let card = |apis| {
        let rows = vec![samples::summary("cli/cli", 1)];
        let mut card = ConnectionResult::loaded_for_test("gh-1", ProviderKind::GitHub, rows)
            .with_apis_for_test(apis);
        card.loading_for_test(false);
        card
    };
    let (search, repository) = (card(vec![Api::GraphQl]), card(vec![Api::Rest]));
    let graphql = Pauses::of_test("gh-1", Api::GraphQl);
    let rest = Pauses::of_test("gh-1", Api::Rest);

    assert!(search.is_loading(), "under way");
    assert!(search.is_held(&graphql), "held");
    assert!(!search.is_held(&rest), "not the search's");
    assert!(repository.is_held(&rest) && !repository.is_held(&graphql), "a REST list");
}

/// A card whose connection the lists hold no stamp of (removed meanwhile) has no key: it leases
/// nothing, asks nothing and has no state of its own.
#[test]
fn a_card_without_a_connection_leases_nothing() {
    let scratch = ScratchDir::new("lists-card-without-connection");
    let mut services = services(&scratch);
    let connection =
        samples::connection("gone", ProviderKind::GitLab, "https://gitlab.example.com");
    let listing = super::Listing::connection(PullRequestScope::Visible, StateFilter::Open);
    let card = ConnectionResult::new(&mut services, &connection, listing);
    assert!(card.key().is_none(), "no stamp, no list");

    let mut queries = ConnectionQueries::of_cards_for_test(vec![card]);
    queries.lease(&mut services, &BTreeSet::from(["gone".to_owned()]));
    assert_eq!(queries.leasing().leased().count(), 0, "no lease");
    queries.revalidate(&services);
    queries.sync(&services, super::view::Reader::Shown);
    let card = &queries.cards()[0];
    assert!(card.rows().is_none() && card.error().is_none());
    let moment = Moment::at(review_core::WallTime::from_unix_millis(1_700_000_000_000));
    assert_eq!(card_freshness::of(card, &moment), None, "no state");
    assert!(services.lists.quiet(), "nothing loads");
}

/// Regression (review of prl-schedule's fix rounds, findings 2 and 8): the kept lists, set for
/// every page every frame, looked up the connection's stamp once per key (each lookup takes the
/// hosts' lock) and searched the kept keys for each background one. 80 kept and background keys of
/// one connection look its stamp up once, and each is leased once, in its class: a key in both
/// sets is kept.
#[test]
fn the_kept_lists_look_up_each_connection_once() {
    let scratch = ScratchDir::new("lists-keep-stamp-lookups");
    let mut services = services(&scratch);
    services.connections.upsert(github(Some("token"))).expect("stored");
    services.end_frame(&services.background.ctx());
    let connection = services.lists.stamp("gh-1").expect("a stamp");
    let key = |state, index: usize| cv_runtime::lists::ListKey {
        connection: connection.clone(),
        scope: PullRequestScope::Repository,
        state,
        repository: Some(format!("acme/repo-{index}")),
    };
    let kept: Vec<_> = (0..40).map(|index| key(StateFilter::Open, index)).collect();
    let mut background: Vec<_> = (0..40).map(|index| key(StateFilter::Closed, index)).collect();
    background.push(kept[0].clone());

    let before = services.lists.stamp_lookups();
    let leases = super::leases::Leasing::kept_leases(&services.lists, &kept, &background);
    assert_eq!(services.lists.stamp_lookups() - before, 1, "one lookup for one connection");
    let in_class = |class| leases.iter().filter(|lease| lease.class == class).count();
    assert_eq!((in_class(KEPT), in_class(BACKGROUND), leases.len()), (40, 40, 80));
    let shared: Vec<_> = leases.iter().filter(|lease| lease.key == kept[0]).collect();
    assert!(matches!(shared.as_slice(), [lease] if lease.class == KEPT), "kept once");
}

/// Regression: a card on its first load before its view named a source counted as answered, so
/// two connections loading for the first time said "Loading 2 of 2". Neither is done.
#[test]
fn cards_on_their_first_load_count_none_done() {
    let card = |id| {
        let mut card =
            ConnectionResult::loaded_for_test(id, ProviderKind::GitLab, Vec::new()).without_rows();
        card.loading_for_test(false);
        card
    };
    let cards = [card("a"), card("b")];
    let moment = Moment::at(review_core::WallTime::from_unix_millis(1_700_000_000_000));
    let state = card_freshness::roll_up(&cards, &moment).expect("both load");
    let counts = state.with_chip(|chip| match chip {
        cv_widgets::freshness::Freshness::Loading { done, of, .. } => Some((*done, *of)),
        _ => None,
    });
    assert_eq!(counts, Some((0, 2)), "{state:?}");
}

/// A scripted unit's answer, as `async_trait` shapes `Script::load_unit` (this crate does not
/// depend on the macro).
type Answer<'a> = Pin<Box<dyn Future<Output = review_core::Result<UnitRows>> + Send + 'a>>;

/// A scripted host: answers per unit that a test may swap (a request takes the answers of the
/// moment it is asked), every unit it was asked noted.
#[derive(Clone, Default)]
struct Host {
    answers: Arc<Mutex<UnitAnswers>>,
    asked: Arc<Mutex<Vec<String>>>,
    /// The units every ask lists; none: one unit per ask ([`ask_unit`]).
    units: Vec<String>,
}

impl Host {
    fn new(answers: UnitAnswers) -> Self {
        Self { answers: Arc::new(Mutex::new(answers)), ..Self::default() }
    }

    /// A host that lists `units` for every ask.
    fn with_units(answers: UnitAnswers, units: &[&str]) -> Self {
        Self { units: units.iter().map(|&id| id.to_owned()).collect(), ..Self::new(answers) }
    }

    fn answer(&self, answers: UnitAnswers) {
        *self.answers.lock().unwrap_or_else(PoisonError::into_inner) = answers;
    }

    /// How often the host was asked for `unit`.
    fn asked(&self, unit: &str) -> usize {
        let asked = self.asked.lock().unwrap_or_else(PoisonError::into_inner);
        asked.iter().filter(|id| *id == unit).count()
    }
}

impl Script for Host {
    fn list_units(&self, ask: &ListAsk) -> Listed {
        let units = match self.units.as_slice() {
            [] => vec![ask_unit(ask)],
            ids => ids.iter().map(|id| unit(id)).collect(),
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
        self.asked.lock().unwrap_or_else(PoisonError::into_inner).push(request.unit.id.to_string());
        cv_testkit::signal::notify();
        let answers = self.answers.lock().unwrap_or_else(PoisonError::into_inner).clone();
        Box::pin(async move { answers.answer(request).await })
    }
}

/// The unit of the overview's card in the default filters.
fn overview_unit() -> String {
    let ask = super::ask(PullRequestScope::Visible, StateFilter::Open, None);
    ask_unit(&ask).id.to_string()
}

/// The unit of the Favorites card of the starred `repository` in the default filters.
fn favorite_unit(repository: &str) -> String {
    let ask = ListAsk {
        repositories: vec![repository.to_owned()],
        ..super::ask(PullRequestScope::Visible, StateFilter::Open, None)
    };
    ask_unit(&ask).id.to_string()
}

/// The overview's cards and the Favorites lane of one GitLab connection "gl" on `host`, each frame
/// as the page runs it: build, sync, lease the open cards (every card is on screen), tick.
struct Rig {
    services: Services,
    queries: ConnectionQueries,
    favorites: FavoriteQueries,
    clock: ManualClock,
    scratch: ScratchDir,
}

impl Rig {
    fn new(name: &str, host: &Host, stars: &[&str]) -> Self {
        Self::in_dir(ScratchDir::new(name), host, stars)
    }

    /// The app started again on the same data folder: the lists come back as saved copies.
    fn restart(self, host: &Host) -> Self {
        let Self { services, scratch, .. } = self;
        drop(services);
        Self::in_dir(scratch, host, &[])
    }

    fn in_dir(scratch: ScratchDir, host: &Host, stars: &[&str]) -> Self {
        let provider = host.clone();
        let mut services =
            Services::new(egui::Context::default(), scratch.app_paths(), move |_, _| {
                Arc::new(Scripted(provider.clone()))
            });
        let connection = Connection {
            token: Some("scripted".into()),
            ..samples::connection("gl", ProviderKind::GitLab, "https://gitlab.example.com")
        };
        services.connections.upsert(connection).expect("the test profile keeps tokens");
        for repository in stars {
            services.settings.favorites.toggle("gl", repository);
        }
        let clock = ManualClock::new(WallTime::from_unix_millis(1_700_000_000_000));
        services.set_clock(Arc::new(clock.clone()));
        let queries = ConnectionQueries::default();
        let favorites = FavoriteQueries::default();
        Self { services, queries, favorites, clock, scratch }
    }

    /// The start of a frame: the cards built and synced with the lists' views.
    fn sync(&mut self) {
        let Self { services, queries, favorites, .. } = self;
        let (scope, state) = (PullRequestScope::Visible, StateFilter::Open);
        queries.ensure(services, &ListSource::Overview, scope, state, Asked::ByOwner);
        favorites.ensure(services, scope, state);
        queries.sync(services, super::view::Reader::Shown);
        favorites.sync(services, super::view::Reader::Shown);
    }

    fn frame(&mut self) {
        self.sync();
        let Self { services, queries, favorites, .. } = self;
        queries.lease(services, &BTreeSet::from(["gl".to_owned()]));
        favorites.lease(services, true);
        let ctx = services.background.ctx();
        services.end_frame(&ctx);
    }

    /// Frames until `is_done` holds.
    fn frames_until(&mut self, what: &str, mut is_done: impl FnMut(&Self) -> bool) {
        cv_testkit::poll_until(what, || {
            self.frame();
            is_done(self)
        });
    }

    /// Frames until `key` has nothing left to do at the end of two frames in a row, then one more,
    /// whose tick writes the last landing's journal line. A landing that falls after a frame's
    /// lease set read its flight leaves the list settled at that frame's end; the ask it owes goes
    /// out in the next frame's lease set, which the second check sees as the owner's pending want.
    fn settle(&mut self, key: &ListKey) {
        let mut was_settled = false;
        self.frames_until("the list to settle", |rig| {
            let is_settled = rig.services.lists.is_settled(std::slice::from_ref(key))
                && rig.services.background.running() == 0;
            let is_done = was_settled && is_settled;
            was_settled = is_settled;
            is_done
        });
        self.frame();
    }

    fn loads_of(&self, unit: &str) -> Vec<&str> {
        let journal = self.services.lists.journal();
        journal.filter(|line| line.contains(unit) && line.contains(" loaded")).collect()
    }
}

/// The key of the overview's card.
fn card_key(rig: &Rig) -> ListKey {
    rig.queries.cards()[0].key().cloned().expect("a stamp")
}

/// The key of the Favorites lane's one card.
fn lane_key(rig: &Rig) -> ListKey {
    rig.favorites.cards()[0].key().cloned().expect("a stamp")
}

/// The overview's card is collapsed and expanded again a second after its load went out.
fn collapse_and_expand_the_card(rig: &mut Rig) {
    rig.clock.advance(Duration::from_secs(1));
    rig.services.settings.collapsed_connections.insert("gl".to_owned());
    rig.frame();
    rig.frame();
    rig.services.settings.collapsed_connections.remove("gl");
    rig.queries.expand(&rig.services, "gl");
    rig.frame();
    rig.frame();
}

/// The Favorites lane is collapsed and expanded again a second after its card's load went out.
fn collapse_and_expand_the_lane(rig: &mut Rig) {
    rig.clock.advance(Duration::from_secs(1));
    rig.services.settings.favorites.is_collapsed = true;
    rig.frame();
    rig.frame();
    rig.services.settings.favorites.is_collapsed = false;
    rig.favorites.expand(&rig.services);
    rig.frame();
    rig.frame();
}

/// Regression (review of prl-fast-proof, entry 12): the owner collapsed a card while its load flew
/// and expanded it again; the expand owed the card the owner's ask, dated after the flying load's,
/// so that load could not serve it and a second request followed its landing. The flying load
/// answers the owner (`Leasing::ask_unless_flying`).
#[test]
fn expanding_a_card_whose_load_flies_asks_nothing_more() {
    let open = overview_unit();
    let hold = Hold::default();
    let answers = UnitAnswers::default().rows(&open, vec![samples::summary("acme/app", 1)]);
    let host = Host::new(answers.held(&open, &hold));
    let mut rig = Rig::new("lists-expand-while-flying", &host, &[]);
    rig.frames_until("the card's first load", |_| host.asked(&open) == 1);
    let key = card_key(&rig);
    assert!(rig.services.lists.is_loading(&key), "held at the host");

    collapse_and_expand_the_card(&mut rig);
    hold.release();
    rig.settle(&key);
    assert_eq!(
        host.asked(&open),
        1,
        "the flying load answers the owner: {:?}",
        rig.loads_of(&open)
    );
}

/// The Favorites lane's twin of [`expanding_a_card_whose_load_flies_asks_nothing_more`].
#[test]
fn expanding_the_lane_whose_load_flies_asks_nothing_more() {
    let starred = favorite_unit("acme/app");
    let hold = Hold::default();
    let answers = UnitAnswers::default()
        .rows(&overview_unit(), Vec::new())
        .rows(&starred, vec![samples::summary("acme/app", 1)]);
    let host = Host::new(answers.held(&starred, &hold));
    let mut rig = Rig::new("lists-expand-lane-while-flying", &host, &["acme/app"]);
    rig.frames_until("the starred card's first load", |_| host.asked(&starred) == 1);
    let key = lane_key(&rig);
    assert!(rig.services.lists.is_loading(&key), "held at the host");

    collapse_and_expand_the_lane(&mut rig);
    hold.release();
    rig.settle(&key);
    let loads = rig.loads_of(&starred);
    assert_eq!(host.asked(&starred), 1, "the flying load answers the owner: {loads:?}");
}

/// The flying load the expand waited for fails, and the list has no answer of this run: the
/// owner's ask goes out at once, without a click and before the retry step (the clock stands).
#[test]
fn an_expanded_card_whose_flying_load_fails_is_asked_by_the_owner() {
    let open = overview_unit();
    let hold = Hold::default();
    let offline = ProviderError::Network("offline".into());
    let host = Host::new(UnitAnswers::default().failing(&open, offline).held(&open, &hold));
    let mut rig = Rig::new("lists-expand-flying-fails", &host, &[]);
    rig.frames_until("the card's first load", |_| host.asked(&open) == 1);
    let key = card_key(&rig);
    // The owner's ask is answered; the held load keeps its failure.
    host.answer(UnitAnswers::default().rows(&open, vec![samples::summary("acme/app", 1)]));

    collapse_and_expand_the_card(&mut rig);
    hold.release();
    rig.frames_until("the owner's ask to land", |rig| {
        let by_owner = rig.loads_of(&open).iter().any(|line| line.contains(" user loaded"));
        host.asked(&open) == 2 && by_owner
    });
    rig.settle(&key);
    let loads = rig.loads_of(&open);
    assert_eq!(host.asked(&open), 2, "the failed load and the owner's ask: {loads:?}");
}

/// Regression (review of prl-fast-proof-fix2): the card's load landed after the frame's sync, so
/// the card as synced was due and its load no longer flew when the owner expanded it; the expand
/// asked the host a second time. The store, read after the flight, shows the fresh answer
/// (`leases::is_fresh`).
#[test]
fn expanding_a_card_whose_load_landed_since_the_sync_asks_nothing_more() {
    let open = overview_unit();
    let hold = Hold::default();
    let answers = UnitAnswers::default().rows(&open, vec![samples::summary("acme/app", 1)]);
    let host = Host::new(answers.held(&open, &hold));
    let mut rig = Rig::new("lists-expand-landed-since-sync", &host, &[]);
    rig.frames_until("the card's first load", |_| host.asked(&open) == 1);
    let key = card_key(&rig);

    // The frame's sync copies the card while the load is held; the load lands before the click.
    rig.sync();
    hold.release();
    cv_testkit::poll_until("the load to land", || !rig.services.lists.is_loading(&key));
    let card = &rig.queries.cards()[0];
    assert!(super::is_due(card, &rig.services), "the card as synced shows no answer yet");
    rig.queries.expand(&rig.services, "gl");
    rig.settle(&key);
    let loads = rig.loads_of(&open);
    assert_eq!(host.asked(&open), 1, "the landed load answers the owner: {loads:?}");
}

/// A card of two units, one of whose loads flies, is expanded once its answer is older than a
/// lease's `on_lease`: the flight is the list's (`leases`, module doc), so the owner asks neither
/// unit. The flying unit's load answers the card; the other unit loads in its lease's class, not
/// by the owner.
#[test]
fn expanding_a_card_of_two_units_one_flying_asks_neither_by_the_owner() {
    let (flying, idle) = ("group:a", "group:b");
    let hold = Hold::default();
    let answers = UnitAnswers::default()
        .rows(flying, vec![samples::summary("acme/app", 1)])
        .rows(idle, vec![samples::summary("acme/lib", 2)]);
    let host = Host::with_units(answers.held(flying, &hold), &[flying, idle]);
    let mut rig = Rig::new("lists-expand-two-units", &host, &[]);
    rig.frames_until("the idle unit's answer", |rig| {
        host.asked(flying) == 1 && !rig.loads_of(idle).is_empty()
    });
    let key = card_key(&rig);
    // The idle unit's answer ages past `on_lease` while the other unit's load flies (the
    // expand below moves the clock one second more): the card is due.
    rig.clock.advance(Schedule::unseen().on_lease);
    assert!(rig.services.lists.is_loading(&key), "held at the host");

    collapse_and_expand_the_card(&mut rig);
    hold.release();
    rig.settle(&key);
    let loads = rig.loads_of(idle);
    assert_eq!(host.asked(flying), 1, "the flying load answers the card: {loads:?}");
    let by_owner = loads.iter().filter(|line| line.contains(" user loaded")).count();
    assert_eq!(by_owner, 0, "the owner asked neither unit: {loads:?}");
}

/// The card was collapsed until its answer was older than a lease's `on_lease`, with no load in
/// flight: expanding it asks by the owner (`queries::card::is_stale`, the age leg).
#[test]
fn expanding_a_card_whose_answer_aged_past_on_lease_asks_by_the_owner() {
    let open = overview_unit();
    let host = Host::new(UnitAnswers::default().rows(&open, vec![samples::summary("acme/app", 1)]));
    let mut rig = Rig::new("lists-expand-aged", &host, &[]);
    rig.frames_until("the card's first answer", |rig| !rig.loads_of(&open).is_empty());
    let key = card_key(&rig);
    rig.settle(&key);

    rig.services.settings.collapsed_connections.insert("gl".to_owned());
    rig.frame();
    rig.clock.advance(Schedule::unseen().on_lease + Duration::from_secs(1));
    rig.frame();
    rig.services.settings.collapsed_connections.remove("gl");
    rig.queries.expand(&rig.services, "gl");
    rig.settle(&key);
    let loads = rig.loads_of(&open);
    assert_eq!(host.asked(&open), 2, "the first load and the owner's: {loads:?}");
    assert!(loads.iter().any(|line| line.contains(" user loaded")), "by the owner: {loads:?}");
}

/// After a restart the collapsed card shows the saved copy of the earlier run, dated now: expanding
/// it asks by the owner (`queries::card::is_stale`, the saved leg).
#[test]
fn expanding_a_restored_card_asks_by_the_owner() {
    let open = overview_unit();
    let host = Host::new(UnitAnswers::default().rows(&open, vec![samples::summary("acme/app", 1)]));
    let rig = {
        let mut rig = Rig::new("lists-expand-restored", &host, &[]);
        rig.frames_until("the card's first answer", |rig| !rig.loads_of(&open).is_empty());
        let key = card_key(&rig);
        rig.settle(&key);
        let cold = rig.scratch.app_paths().cold_cache_dir();
        let files = |kind: &str| std::fs::read_dir(cold.join(kind)).map_or(0, Iterator::count);
        cv_testkit::poll_until("the list on the disk", || {
            files("list-unit") >= 1 && files("list-entry") >= 1
        });
        rig
    };

    let mut rig = rig.restart(&host);
    rig.services.settings.collapsed_connections.insert("gl".to_owned());
    rig.frames_until("the saved copy", |rig| {
        let restored = |note: &UnitNote| note.origin == Some(Origin::Restored);
        let view =
            rig.queries.cards().first().and_then(|card| rig.services.lists.view(card.key()?));
        view.is_some_and(|view| {
            view.known == Some(Origin::Restored) || view.units.iter().any(restored)
        })
    });
    assert_eq!(host.asked(&open), 1, "a collapsed card loads nothing");
    let key = card_key(&rig);
    rig.services.settings.collapsed_connections.remove("gl");
    rig.queries.expand(&rig.services, "gl");
    rig.settle(&key);
    let loads = rig.loads_of(&open);
    assert_eq!(host.asked(&open), 2, "the earlier run's load and the owner's: {loads:?}");
    assert!(loads.iter().any(|line| line.contains(" user loaded")), "by the owner: {loads:?}");
}

/// Regression (review of prl-interest-b-fix2): with gone repositories of two connections behind
/// "Partly failed", a line's "Open repositories" named no line and opened no connection's page.
/// Each line's button opens its own line's connection.
#[test]
fn a_gone_repository_line_opens_its_own_connection() {
    use cv_widgets::freshness::{ChipAction, SourceAction};

    use super::sources::{Line, WayOut};

    let gone = |name: &str, connection_id: &str| Line {
        name: name.into(),
        message: "not found".into(),
        age: None,
        action: SourceAction::OpenRepositories,
        way: Some(WayOut::OpenRepositories(Some(connection_id.into()))),
    };
    let lines = vec![gone("acme/gone", "gl"), gone("octo/gone", "gh")];
    let state = card_freshness::CardFreshness::PartlyFailed { of: 2, lines };
    for (index, connection_id) in [(0, "gl"), (1, "gh")] {
        let way = state.way_out(ChipAction::OpenRepositoriesOf(index));
        assert_eq!(way, Some(WayOut::OpenRepositories(Some(connection_id.into()))), "line {index}");
    }
}
