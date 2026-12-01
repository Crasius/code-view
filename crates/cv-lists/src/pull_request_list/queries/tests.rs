use std::sync::Arc;
use std::time::Duration;

use cv_runtime::background::Background;
use cv_runtime::cache::page_cache::{self, PageCache};
use cv_services::Services;
use cv_testkit::clock::ManualClock;
use cv_testkit::{ScratchDir, poll_until, samples};
use review_core::http::Api;
use review_core::{
    Clock, Connection, ProviderError, ProviderKind, PullRequestQuery, PullRequestScope,
    PullRequestState, PullRequestSummary, StateFilter, WallTime,
};

use PullRequestScope::Visible;
use PullRequestState::Open;

use super::landing::catch_up;
use super::{
    ConnectionResult, ListRequest, PAGE_SIZE, RowChanges, demand, poll_results, query_cache_key,
};
use crate::pull_request_list::pauses::Pauses;
use crate::pull_request_list::spread::spread;

fn row(number: u64, state: PullRequestState) -> PullRequestSummary {
    let row = crate::pull_request_list::list_rows::tests::row;
    PullRequestSummary {
        state,
        repository_key: "cli/cli".into(),
        repository_name: "cli".into(),
        ..row(number)
    }
}

/// A result shown from `rows` that the page cache holds under `key`.
fn shown(key: &str, rows: Vec<PullRequestSummary>) -> ConnectionResult {
    let mut result = ConnectionResult::loaded_for_test("gh-1", ProviderKind::GitHub, rows);
    result.cache_key = key.to_owned();
    result.changes = RowChanges::new(result.load.ready().map(Vec::as_slice));
    result
}

struct NoScript;

impl cv_testkit::provider::Script for NoScript {}

/// Services in `scratch` whose providers answer as an empty platform; it stores no connection.
pub(super) fn services(scratch: &ScratchDir) -> Services {
    Services::new(egui::Context::default(), scratch.app_paths(), |_, _| {
        Arc::new(cv_testkit::provider::Scripted(NoScript))
    })
}

#[test]
fn an_edited_connection_lists_under_a_cache_key_of_its_own() {
    let connection = Connection {
        id: "gh-1".into(),
        name: "GitHub".into(),
        kind: ProviderKind::GitHub,
        base_url: ProviderKind::GitHub.default_base_url().into(),
        organizations: vec!["acme".into()],
        token: None,
    };
    let key = |connection: &Connection| {
        query_cache_key(connection, None, PullRequestScope::Visible, StateFilter::Open)
    };
    let renamed = Connection { name: "Work".into(), ..connection.clone() };
    assert_eq!(key(&connection), key(&renamed), "a new name lists the same rows");
    let edits = [
        Connection { organizations: vec!["acme".into(), "umbrella".into()], ..connection.clone() },
        Connection { token: Some("token".into()), ..connection.clone() },
        Connection { base_url: "https://github.example.com".into(), ..connection.clone() },
    ];
    for edited in &edits {
        assert_ne!(key(&connection), key(edited), "{:?}", edited.organizations);
        assert!(key(edited).starts_with("pulls|gh-1|"), "{}", key(edited));
    }
}

/// A list kept off screen shows the rows another list's answer updated once it polls again,
/// marked as changed by the host.
#[test]
fn a_shown_list_takes_the_rows_another_answer_patched() {
    let key = page_cache::list_part("gh-1|00ff", "cli/cli", Visible, StateFilter::Open);
    let mut cache = PageCache::default();
    cache.put_answer(&key, vec![row(1, Open), row(2, Open)], 10.0, 11.0);
    let mut result = shown(&key, vec![row(1, Open), row(2, Open)]);
    catch_up(&mut result, &mut cache);
    assert_eq!(result.load.ready().map(Vec::len), Some(2), "nothing patched");

    let overview = page_cache::list_part("gh-1|00ff", "*", Visible, StateFilter::Open);
    let pushed = PullRequestSummary { head_sha: Some("pushed".into()), ..row(2, Open) };
    spread(&mut cache, "gh-1", &overview, std::slice::from_ref(&pushed), 20.0);
    catch_up(&mut result, &mut cache);
    assert_eq!(result.load.ready(), Some(&vec![row(1, Open), pushed]));
    assert!(result.changes.is_changed("cli/cli", 2), "pushed on the host");
    assert!(!result.changes.is_changed("cli/cli", 1));
}

/// The card's own listing failed; another list's answer patches its rows. They show, and the card
/// still says its listing failed, with the time of its last own answer.
#[test]
fn a_patch_keeps_the_failure_and_the_answer_time() {
    let key = page_cache::list_part("gh-1|00ff", "cli/cli", Visible, StateFilter::Open);
    let mut cache = PageCache::default();
    cache.put_answer(&key, vec![row(1, Open)], 10.0, 11.0);
    let mut result = shown(&key, vec![row(1, Open)]);
    catch_up(&mut result, &mut cache);
    let answered = result.answered_wall();
    assert_eq!(answered, cache.answered_wall(&key), "seeded from the page cache");

    let background = Background::new(egui::Context::default());
    result.load.start(&background, async { Err(ProviderError::Local("offline".into())) });
    poll_until("the failed listing", || {
        result.load.poll();
        result.load.refresh_error().is_some()
    });

    let overview = page_cache::list_part("gh-1|00ff", "*", Visible, StateFilter::Open);
    let renamed = PullRequestSummary { title: "Renamed".into(), ..row(1, Open) };
    spread(&mut cache, "gh-1", &overview, std::slice::from_ref(&renamed), 20.0);
    catch_up(&mut result, &mut cache);
    assert_eq!(result.load.ready(), Some(&vec![renamed]), "the patched rows show");
    assert_eq!(result.load.refresh_error(), Some("offline"), "the failure stays");
    assert_eq!(result.answered_wall(), answered, "a patch is no answer of the card's");
    assert!(result.answered_at.abs() < f64::EPSILON, "the rows' checks are not renewed");
}

/// A repository's list and the Favorites lane list one repository under one page cache key. The
/// list's answer shows in the lane at once, with its time, and the lane asks for nothing.
#[test]
fn two_pages_on_one_key_show_the_same_rows() {
    let scratch = ScratchDir::new("lists-two-pages-one-key");
    let mut services = services(&scratch);
    let connection = samples::connection("gl", ProviderKind::GitLab, "https://gitlab.example.com");
    let query =
        PullRequestQuery::in_repository("cli/cli".into(), Visible, StateFilter::Open, PAGE_SIZE);
    let key = query_cache_key(&connection, Some("cli/cli"), query.scope, StateFilter::Open);
    let clock = ManualClock::new(WallTime::from_unix_millis(1_700_000_000_000));
    services.set_clock(Arc::new(clock.clone()));
    services.cache.put(&key, vec![row(1, Open)], 0.0);
    let request = ListRequest::Query(query);
    let page = |services: &mut Services| {
        ConnectionResult::new(services, &connection, key.clone(), request.clone())
    };
    let mut pages = [page(&mut services), page(&mut services)];
    let seeded = pages[1].answered_wall();
    clock.advance(Duration::from_secs(90));

    let renamed = PullRequestSummary { title: "Renamed".into(), ..row(1, Open) };
    let answer = vec![renamed, row(2, Open)];
    let answered = answer.clone();
    pages[0].load.start(&services.background, async move { Ok(answered) });
    poll_until("the repository list's answer", || {
        poll_results(&mut pages, &mut services);
        !pages[0].load.is_loading()
    });

    assert_eq!(pages[0].load.ready(), Some(&answer));
    assert_eq!(pages[1].load.ready(), Some(&answer), "the lane shows the same rows");
    let answered = clock.wall();
    assert_eq!(pages[0].answered_wall(), Some(answered));
    assert_eq!(pages[1].answered_wall(), Some(answered), "the answer's time, not the seeded one");
    assert_ne!(pages[1].answered_wall(), seeded);
    assert!(!demand::is_due(&pages[1], &services), "nothing left to ask");
    assert!(!pages[1].load.is_loading() && !pages[1].demand.is_wanted());
}

/// A GitHub listing across repositories goes through the GraphQL search: that pause holds it,
/// and it does not spin as under way. A REST pause holds a repository's own list instead.
#[test]
fn a_github_listing_is_held_by_the_graphql_pause() {
    let background = Background::new(egui::Context::default());
    let mut overview = shown("gh", vec![row(1, Open)]);
    let mut repository = shown("gh-repo", vec![row(1, Open)]);
    repository.request = ListRequest::Query(PullRequestQuery::in_repository(
        "cli/cli".into(),
        Visible,
        StateFilter::Open,
        PAGE_SIZE,
    ));
    for result in [&mut overview, &mut repository] {
        result.load.start(&background, std::future::pending());
    }
    let graphql = Pauses::of_test("gh-1", Api::GraphQl);
    let rest = Pauses::of_test("gh-1", Api::Rest);

    assert!(overview.is_refreshing(&Pauses::default()), "under way without a pause");
    assert!(overview.is_held(&graphql) && !overview.is_refreshing(&graphql), "held");
    assert!(!overview.is_held(&rest) && overview.is_refreshing(&rest), "not the search's");
    assert!(repository.is_held(&rest) && !repository.is_held(&graphql), "a REST list");

    let mut gitlab = shown("gl", vec![row(1, Open)]);
    gitlab.kind = ProviderKind::GitLab;
    assert!(gitlab.is_held(&rest) && !gitlab.is_held(&graphql), "GitLab lists through REST");
}
