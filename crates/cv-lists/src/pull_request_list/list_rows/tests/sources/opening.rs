//! What a list page asks when the owner opens it: one request for a list without an answer, none
//! more while a load of its unit flies unless that load fails, and a list restored from disk
//! without its unit is planned and asked again.

use std::time::Duration;

use super::*;

/// Regression (review of round b's last round, entry 7): a repository page shown in the last run
/// whose unit never answered (its host failed) came back from disk without its unit, and no card
/// planned it again: opened after the restore it said "Loading" for good, sent no request, and the
/// lists changed every frame. Opened now, it asks its host once, and an idle page changes nothing.
#[test]
fn a_list_restored_without_its_unit_asks_its_host_when_opened() {
    let dir = Arc::new(ScratchDir::new("sources-restored-without-unit"));
    let site = repository_unit("acme/app");
    let failing = Host::new(UnitAnswers::default().failing(&site, network()));
    {
        let source = (repository_page("acme/app"), Vec::new());
        let mut harness = prepared_in(dir.clone(), source, &failing, (&[], |_| {}));
        settle(&mut harness);
        assert_eq!(failing.asked(&site), 1, "the last run's one request failed");
    }

    let answers = UnitAnswers::default()
        .rows(&overview_unit(), Vec::new())
        .rows(&site, vec![samples::summary("acme/app", 1)]);
    let host = Host::new(answers);
    let mut harness = prepared_in(dir, (ListSource::Overview, Vec::new()), &host, (&[], |_| {}));
    settle(&mut harness);
    harness.state_mut().page = PullRequestListPage::after(repository_page("acme/app"), None);
    cv_testkit::poll_until("the restored list's request", || {
        harness.step();
        host.asked(&site) == 1
    });
    settle(&mut harness);
    assert!(has(&harness, "Change 1"), "its answer shows");
    assert_eq!(host.asked(&site), 1, "one request");
    let changes = |harness: &Harness<'_, Scene>| {
        harness.state().services.as_ref().expect("made").lists.changes()
    };
    let before = changes(&harness);
    harness.run_steps(2);
    assert_eq!(changes(&harness), before, "an idle page changes nothing");
}

/// Regression (review of round b's last round, entry 8, first case): the repository page opened
/// while the Favorites lane's load of the same unit flew asked the unit by the owner as well, and
/// the host saw the same request twice. The flying load answers the page.
#[test]
fn a_page_opened_while_its_unit_loads_sends_no_second_request() {
    let hold = Hold::default();
    let shared = shared_unit("acme/app");
    let answers = UnitAnswers::default()
        .rows(&overview_unit(), Vec::new())
        .rows(&shared, vec![samples::summary("acme/app", 1)])
        .held(&shared, &hold);
    let host = Host { shares_units: true, ..Host::new(answers) };
    let mut harness = page("sources-open-during-load", ListSource::Overview, &host, &["acme/app"]);
    cv_testkit::poll_until("the lane's load of the repository", || {
        harness.step();
        host.asked(&shared) == 1
    });
    harness.state().clock.advance(Duration::from_secs(1));
    harness.state_mut().page = PullRequestListPage::after(repository_page("acme/app"), None);
    harness.run_steps(3);
    hold.release();
    settle(&mut harness);
    assert_eq!(host.asked(&shared), 1, "the flying load answers the page");
    assert!(has(&harness, "Change 1"));
    assert!(has(&harness, "acme/app: Checked"), "the answer is the list's");
    assert!(!has(&harness, "acme/app: Checking"), "no request of the owner's waits");
}

/// Regression (review of round b's fix2, entry 1): the repository page opened while the Favorites
/// lane's load of the same unit flew skipped the owner's ask, and when that load failed nothing
/// asked: the page the owner just opened said "Not updated" until the retry step. The owner's ask
/// is owed once the flying load ended without an answer, and goes out at once in class `User`,
/// without a click and before the retry step (the clock stands still).
#[test]
fn an_opened_page_whose_flying_load_fails_is_asked_at_once() {
    let hold = Hold::default();
    let shared = shared_unit("acme/app");
    let answers = UnitAnswers::default()
        .rows(&overview_unit(), Vec::new())
        .failing(&shared, network())
        .held(&shared, &hold);
    let host = Host { shares_units: true, ..Host::new(answers) };
    let mut harness = page("sources-open-load-fails", ListSource::Overview, &host, &["acme/app"]);
    cv_testkit::poll_until("the lane's load of the repository", || {
        harness.step();
        host.asked(&shared) == 1
    });
    harness.state().clock.advance(Duration::from_secs(1));
    harness.state_mut().page = PullRequestListPage::after(repository_page("acme/app"), None);
    harness.run_steps(3);
    assert_eq!(host.asked(&shared), 1, "the flying load answers the page");
    let key = harness.state().page.queries.cards()[0].key().cloned().expect("a list");

    hold.release();
    cv_testkit::poll_until("the flying load failed", || {
        harness.step();
        let view = harness.state_mut().services().lists.view(&key);
        view.is_some_and(|view| view.units.iter().any(|note| note.error.is_some()))
    });
    harness.run_steps(5);
    settle(&mut harness);
    assert_eq!(host.asked(&shared), 2, "the owner's ask goes out once the load failed");
    let classes = known::load_classes(&mut harness, "acme/app");
    assert_eq!(classes.last().map(String::as_str), Some("user"), "{classes:?}");
}

/// Review of round b's fix3: the same for the owner's state switch on a shown repository page.
/// Merged's first load still flies (held) when the owner switches back to Open and on to Merged
/// again: the switch leaves Merged to that load, and when it fails the owner's ask goes out at
/// once in class `User`, without a click and before the retry step (the clock stands still).
#[test]
fn a_state_switch_onto_a_list_whose_flying_load_fails_is_asked_at_once() {
    let hold = Hold::default();
    let merged = repository_unit_in("acme/app", StateFilter::Merged);
    let answers = UnitAnswers::default()
        .rows(&repository_unit("acme/app"), vec![samples::summary("acme/app", 1)])
        .failing(&merged, network())
        .held(&merged, &hold);
    let host = Host::new(answers);
    let mut harness = page("sources-switch-load-fails", repository_page("acme/app"), &host, &[]);
    settle(&mut harness);

    harness.state_mut().services().settings.list_filters.repository_state = StateFilter::Merged;
    cv_testkit::poll_until("Merged's first load", || {
        harness.step();
        host.asked(&merged) == 1
    });
    harness.state_mut().services().settings.list_filters.repository_state = StateFilter::Open;
    harness.run_steps(3);
    harness.state_mut().services().settings.list_filters.repository_state = StateFilter::Merged;
    harness.run_steps(3);
    assert_eq!(host.asked(&merged), 1, "the flying load answers the switched-to list");
    let key = harness.state().page.queries.cards()[0].key().cloned().expect("a list");

    hold.release();
    cv_testkit::poll_until("the flying load failed", || {
        harness.step();
        let view = harness.state_mut().services().lists.view(&key);
        view.is_some_and(|view| view.units.iter().any(|note| note.error.is_some()))
    });
    harness.run_steps(5);
    settle(&mut harness);
    assert_eq!(host.asked(&merged), 2, "the owner's ask goes out once the load failed");
    let classes = known::load_classes(&mut harness, "acme/app");
    assert_eq!(classes.last().map(String::as_str), Some("user"), "{classes:?}");
}

/// Regression (review of round b's last round, entry 8, second case): repository A, then B, then
/// Back to A while A's first load was held: each new page asked A by the owner, a second request
/// after the first answer. The first load answers the page that comes back.
#[test]
fn a_page_opened_again_while_its_first_load_flies_asks_once() {
    let hold = Hold::default();
    let (app, lib) = (repository_unit("acme/app"), repository_unit("acme/lib"));
    let answers = UnitAnswers::default()
        .rows(&app, vec![samples::summary("acme/app", 1)])
        .rows(&lib, vec![samples::summary("acme/lib", 2)])
        .held(&app, &hold);
    let host = Host::new(answers);
    let mut harness = page("sources-open-again", repository_page("acme/app"), &host, &[]);
    cv_testkit::poll_until("A's first load", || {
        harness.step();
        host.asked(&app) == 1
    });
    harness.state().clock.advance(Duration::from_secs(1));
    harness.state_mut().page = PullRequestListPage::after(repository_page("acme/lib"), None);
    cv_testkit::poll_until("B's load", || {
        harness.step();
        host.asked(&lib) == 1
    });
    harness.state().clock.advance(Duration::from_secs(1));
    harness.state_mut().page = PullRequestListPage::after(repository_page("acme/app"), None);
    harness.run_steps(3);
    hold.release();
    settle(&mut harness);
    assert_eq!(host.asked(&app), 1, "A's first load answers the page that came back");
    assert!(has(&harness, "Change 1"));
    assert!(!has(&harness, "acme/app: Checking"), "no request of the owner's waits");
}

/// Review of round b's last round, entry 17 (part 6): a repository page whose first build found no
/// list (its connection had no stamp yet) opens on the first build that has one: its list is asked
/// by the owner (class `User`).
#[test]
fn a_repository_page_without_a_list_at_first_asks_by_the_owner_once_it_has_one() {
    let site = repository_unit("acme/app");
    let host = Host::new(UnitAnswers::default().rows(&site, vec![samples::summary("acme/app", 1)]));
    let source =
        ListSource::Repository { connection_id: "gl2".into(), repository_key: "acme/app".into() };
    let mut harness = page("sources-late-stamp", source, &host, &[]);
    harness.run_steps(3);
    assert_eq!(host.asked(&site), 0, "no connection, no list");

    let connection = Connection {
        token: Some("scripted".into()),
        ..samples::connection("gl2", ProviderKind::GitLab, "https://gitlab2.example.com")
    };
    harness.state_mut().services().connections.upsert(connection).expect("saved");
    cv_testkit::poll_until("the list asked once it has a stamp", || {
        harness.step();
        host.asked(&site) == 1
    });
    settle(&mut harness);
    assert_eq!(known::load_classes(&mut harness, "acme/app"), ["user"]);
}
