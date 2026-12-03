use std::collections::BTreeSet;
use std::sync::Arc;

use cv_runtime::lists::policy::{BACKGROUND, KEPT};
use cv_services::Services;
use cv_testkit::{ScratchDir, samples};
use review_core::http::Api;
use review_core::{Connection, ProviderKind, PullRequestScope, StateFilter};

use super::{Asked, ConnectionQueries, ConnectionResult, Moment, cache_stamp, card_freshness};
use crate::pull_request_list::ListSource;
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
        base_url: ProviderKind::GitHub.default_base_url().into(),
        organizations: vec!["acme".into()],
        token: token.map(str::to_owned),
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
