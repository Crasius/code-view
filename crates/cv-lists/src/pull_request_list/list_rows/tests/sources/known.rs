//! A list's known rows (rows other lists brought before its own answer) are a preview: no header
//! counts them, the chip says the list's own state, and the page asks by the owner (class
//! `User`) only when opened by hand.

use std::time::Duration;

use super::*;

/// The classes the loads (answered or failed) of the units labelled `label` ran in, as the lists'
/// journal logged them.
pub(super) fn load_classes(harness: &mut Harness<'_, Scene>, label: &str) -> Vec<String> {
    let lines: Vec<String> =
        harness.state_mut().services().lists.journal().map(str::to_owned).collect();
    let classes = lines.iter().filter_map(|line| {
        let words: Vec<&str> = line.split_whitespace().collect();
        let outcome = words.get(4).copied().unwrap_or_default();
        let is_load = outcome == "loaded" || outcome.starts_with("failed");
        (words.get(2) == Some(&label) && is_load).then(|| words[3].to_owned())
    });
    classes.collect()
}

/// Regression: the repository page opened on skeleton rows until its own unit answered, though
/// the overview had loaded the repository's rows. It opens with them, says that its own list
/// loads, asks its own unit by the owner (class `User`), and its answer then is the list.
#[test]
fn a_repository_page_opens_with_the_rows_already_known() {
    let hold = Hold::default();
    let site = repository_unit("acme/app");
    let overview_rows = vec![samples::summary("acme/app", 1), samples::summary("acme/lib", 2)];
    let answers = UnitAnswers::default()
        .rows(&overview_unit(), overview_rows)
        .rows(&site, vec![samples::summary("acme/app", 3)])
        .held(&site, &hold);
    let host = Host::new(answers);
    let mut harness = overview("sources-known-rows", &host);
    settle(&mut harness);

    harness.state_mut().page = PullRequestListPage::after(repository_page("acme/app"), None);
    cv_testkit::poll_until("the repository's own unit asked", || {
        harness.step();
        host.asked(&site) == 1
    });
    harness.run_steps(2);
    assert!(has(&harness, "Change 1"), "the row the overview brought");
    assert!(!has(&harness, "Change 2"), "another repository's row");
    // Regression: the chip said "Checked {age}", the age of other lists, while its own loaded.
    assert!(has(&harness, "acme/app: Loading"), "its own list loads");
    assert!(!has(&harness, "acme/app: Checked"), "no age that is not the list's");
    let key = harness.state().page.queries.cards()[0].key().cloned().expect("a list");
    let is_checking = harness.state_mut().services().lists.is_checking(&key);
    assert!(is_checking, "the page opened by hand asks its unit by the owner");

    hold.release();
    settle(&mut harness);
    assert!(has(&harness, "Change 3"), "its own answer");
    assert!(!has(&harness, "Change 1"), "is the list now");
    assert!(has(&harness, "acme/app: Checked"), "its own age");
    assert_eq!(load_classes(&mut harness, "acme/app"), ["user"], "asked in class User");
}

/// Regression: a list without an answer of its own counted the rows other lists brought in its
/// headers, so a number changed when the own answer came. With the overview's repository filter
/// on `acme/app`, whose own unit is held: the overview's row shows, the card's and the section's
/// headers name no count and the chip says the list loads; after the own answer both count it.
#[test]
fn a_known_row_counts_in_no_header_until_its_own_list_answers() {
    let hold = Hold::default();
    let filtered = favorite_unit("acme/app");
    let own_rows = vec![samples::summary("acme/app", 1), samples::summary("acme/app", 3)];
    let answers = UnitAnswers::default()
        .rows(&overview_unit(), vec![samples::summary("acme/app", 1)])
        .rows(&filtered, own_rows)
        .held(&filtered, &hold);
    let host = Host::new(answers);
    let filter = |services: &mut Services| {
        services.settings.list_filters.repository = Some(("gl".into(), "acme/app".into()));
    };
    let source = (ListSource::Overview, Vec::new());
    let mut harness = prepared("sources-known-count", source, &host, (&[], filter));
    cv_testkit::poll_until("the overview's row on the filter's card", || {
        harness.step();
        has(&harness, "Change 1") && host.asked(&filtered) == 1
    });
    harness.run_steps(2);
    assert!(has(&harness, "gl, expanded"), "the card's header names no count");
    assert!(!has(&harness, "gl, 1 pull request"));
    assert!(has(&harness, "acme/app, expanded"), "nor does the section's");
    assert!(!has(&harness, "acme/app, 1 pull request"));
    assert_eq!(
        card_state(&harness),
        Some(CardFreshness::Loading { done: 0, of: 1, pending: Vec::new() })
    );

    hold.release();
    settle(&mut harness);
    assert!(has(&harness, "Change 3"), "the own answer");
    assert!(has(&harness, "gl, 2 pull requests, expanded"), "the card counts it");
    assert!(has(&harness, "acme/app, 2 pull requests, expanded"), "the section too");
}

/// Regression: the Favorites lane, collapsed and never loaded, named the rows the overview
/// brought of its starred repository as its count and their age as its own. It names neither and
/// asks nothing.
#[test]
fn a_collapsed_lane_counts_no_known_row() {
    let answers =
        UnitAnswers::default().rows(&overview_unit(), vec![samples::summary("acme/app", 1)]);
    let host = Host::new(answers);
    let collapse = |services: &mut Services| services.settings.favorites.is_collapsed = true;
    let source = (ListSource::Overview, Vec::new());
    let mut harness = prepared("sources-known-lane", source, &host, (&["acme/app"], collapse));
    settle(&mut harness);
    assert!(has(&harness, "Change 1"), "the overview's row");
    let lane = harness.query_by_role_and_label(Role::Button, "Favorites (1 repository), collapsed");
    assert!(lane.is_some(), "no count and no age of other lists");
    assert_eq!(host.asked(&favorite_unit("acme/app")), 0, "a collapsed lane asks nothing");
}

/// Regression (review of round b's fix, should-fix 1): the collapsed Favorites lane, never loaded,
/// whose starred repository's rows the overview's copy from the last run brought, said "Saved
/// {age}" with the age of the overview's list. Rows other lists brought from disk are a preview
/// too: the lane names no count and no state of its own.
#[test]
fn a_collapsed_lane_over_saved_known_rows_names_no_state() {
    let hold = Hold::default();
    let answers =
        UnitAnswers::default().rows(&overview_unit(), vec![samples::summary("acme/app", 1)]);
    let host = Host::new(answers.clone());
    let collapse = |services: &mut Services| services.settings.favorites.is_collapsed = true;
    let dir = Arc::new(ScratchDir::new("sources-known-lane-saved"));
    let source = || (ListSource::Overview, Vec::new());
    {
        let mut harness = prepared_in(dir.clone(), source(), &host, (&["acme/app"], collapse));
        settle(&mut harness);
        assert!(has(&harness, "Change 1"), "the overview's row");
    }

    host.answer(answers.held(&overview_unit(), &hold));
    let mut harness = prepared_in(dir, source(), &host, (&["acme/app"], collapse));
    cv_testkit::poll_until("the saved row on the lane's card", || {
        harness.step();
        let lane = harness.state().page.favorites.cards();
        lane.first().is_some_and(|card| card.rows().is_some())
    });
    harness.run_steps(2);
    let state = harness.state();
    let lane =
        card_freshness::roll_up(state.page.favorites.cards(), &Moment::at(state.clock.wall()));
    assert_eq!(lane, None, "no age and no saved copy of other lists");
    let name = harness.query_by_role_and_label(Role::Button, "Favorites (1 repository), collapsed");
    assert!(name.is_some(), "no count of other lists");
    assert_eq!(host.asked(&favorite_unit("acme/app")), 0, "a collapsed lane asks nothing");
    // Review of round b's last round, entry 17 (part 4): the rows are a copy of an earlier run, so
    // the row statuses wait for the list's own answer (`StatusRow::waits_for_listing`).
    let lane = &harness.state().page.favorites.cards()[0];
    assert!(lane.is_saved(), "saved known rows are a saved copy");
    hold.release();
}

/// Regression (review of round b's fix, should-fix 2; review of its fix2, entry 5): a card whose
/// own list never answered and whose unit our quota guard held said "Checked {age} · slowed" with
/// the age of the rows other lists brought. Through the page: the overview brought `acme/app`'s
/// row, the host's quota of the connection runs low, and with the window minimized the overview's
/// filter on `acme/app` leases its list as a kept one, which the guard holds. The card shows the
/// row and names no state; shown again, the list loads and its own answer names its age.
#[test]
fn a_held_own_list_under_known_rows_names_no_age() {
    let filtered = favorite_unit("acme/app");
    let own = vec![samples::summary("acme/app", 1), samples::summary("acme/app", 2)];
    let answers = UnitAnswers::default()
        .rows(&overview_unit(), vec![samples::summary("acme/app", 1)])
        .rows(&filtered, own);
    let host = Host::new(answers);
    let mut harness = overview("sources-known-slowed", &host);
    harness.step();
    let origin = low_quota(&mut harness, "gl");
    let services = harness.state_mut().services();
    let on_host =
        services.connection("gl").cloned().map(|it| Connection { base_url: origin, ..it });
    services.connections.upsert(on_host.expect("the connection")).expect("saved");
    settle(&mut harness);
    assert!(has(&harness, "Change 1"), "the overview's row");

    set_minimized(&mut harness, true);
    harness.state_mut().is_hidden = true;
    let filter = Some(("gl".into(), "acme/app".into()));
    harness.state_mut().services().settings.list_filters.repository = filter;
    cv_testkit::poll_until("our quota guard holds the filter's list", || {
        harness.step();
        let lists = &harness.state_mut().services().lists;
        lists.journal().any(|line| line.contains(" acme/app ") && line.contains("held:slowed"))
    });
    harness.state_mut().is_hidden = false;
    harness.run_steps(2);
    assert!(has(&harness, "Change 1"), "the row the overview brought");
    assert_eq!(card_state(&harness), None, "no age and no state of other lists");
    assert_eq!(host.asked(&filtered), 0, "held");

    set_minimized(&mut harness, false);
    cv_testkit::poll_until("the filter's own answer", || {
        harness.step();
        has(&harness, "Change 2")
    });
    settle(&mut harness);
    let state = card_state(&harness);
    assert!(matches!(state, Some(CardFreshness::Checked { .. })), "{state:?}");
}

/// A card of rows other lists brought, as `sync` builds it (no age of its own): quiet it names
/// nothing, while its own list loads it says so.
#[test]
fn a_card_of_known_rows_names_only_its_own_load() {
    use crate::pull_request_list::queries::ConnectionResult;
    let moment = Moment::at(START);
    let known = || {
        let rows = vec![samples::summary("acme/app", 1)];
        ConnectionResult::loaded_for_test("gl", ProviderKind::GitLab, rows).known_for_test()
    };
    assert_eq!(card_freshness::of(&known(), &moment), None);
    let mut loading = known();
    loading.loading_for_test(false);
    let state = card_freshness::of(&loading, &moment);
    assert_eq!(state, Some(CardFreshness::Loading { done: 0, of: 1, pending: Vec::new() }));
}

/// The window's minimized state from the next frame on.
fn set_minimized(harness: &mut Harness<'_, Scene>, is_minimized: bool) {
    let viewport = harness.input_mut().viewports.entry(egui::ViewportId::ROOT).or_default();
    viewport.minimized = Some(is_minimized);
}

/// The quota our guard reads for the connection `connection_id`: a host on loopback answers one
/// request of the connection's with 100 of 2,000 requests left (5 %) until a reset in an hour.
/// Returns the host's origin, which the connection must name for its lists to read that quota.
fn low_quota(harness: &mut Harness<'_, Scene>, connection_id: &str) -> String {
    use std::io::{Read, Write};

    use cv_runtime::background::TaskPoll;
    use review_core::http::image::{Anonymous, Validators, fetch};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a loopback port");
    let origin = format!("http://{}", listener.local_addr().expect("bound"));
    let since_epoch = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let reset = since_epoch.expect("after the epoch").as_secs() + 3_600;
    // Detached: it ends with its one answer.
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("the request");
        let (mut request, mut buffer) = (Vec::new(), [0; 1024]);
        while !request.windows(4).any(|end| end == b"\r\n\r\n") {
            let read = stream.read(&mut buffer).expect("read");
            if read == 0 {
                break;
            }
            request.extend_from_slice(&buffer[..read]);
        }
        let answer = format!(
            "HTTP/1.1 200 OK\r\nRateLimit-Limit: 2000\r\nRateLimit-Remaining: 100\r\n\
             RateLimit-Reset: {reset}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(answer.as_bytes()).expect("answered");
    });
    let (url, id) = (format!("{origin}/quota"), connection_id.to_owned());
    let mut task = harness.state_mut().services().background.spawn(async move {
        let known = Validators::default();
        let fetched = fetch(&url, "*/*", 1_024, &known, &Anonymous);
        // Only the quota its headers named counts; the body is empty.
        let _answer = review_core::http::for_connection(&id, fetched).await;
    });
    cv_testkit::poll_until("the host's quota read", || !matches!(task.poll(), TaskPoll::Pending));
    origin
}

/// Regression (review of round b's fix, should-fix 5): nothing pinned that the owner's state
/// switch on a shown repository page asks the new state's list by the owner (class `User`).
#[test]
fn a_state_switch_by_hand_asks_the_repository_page_as_the_owner() {
    let site = repository_unit("acme/app");
    let host = Host::new(UnitAnswers::default().rows(&site, vec![samples::summary("acme/app", 1)]));
    let mut harness = page("sources-switch-by-hand", repository_page("acme/app"), &host, &[]);
    settle(&mut harness);
    assert_eq!(load_classes(&mut harness, "acme/app"), ["user"], "opened by hand");

    harness.state_mut().services().settings.list_filters.repository_state = StateFilter::Merged;
    settle(&mut harness);
    assert_eq!(load_classes(&mut harness, "acme/app"), ["user", "user"]);
}

/// Regression: a token edit rebuilt the repository page's card for the connection's new stamp and
/// asked its list as if the owner had opened the page: class `User`, ahead of everything else
/// that waits. The app's own rebuild loads as the page's lease says (class `Visible`).
#[test]
fn a_token_edit_asks_the_repository_page_by_no_owner() {
    let site = repository_unit("acme/app");
    let host = Host::new(UnitAnswers::default().rows(&site, vec![samples::summary("acme/app", 1)]));
    let mut harness = page("sources-token-edit", repository_page("acme/app"), &host, &[]);
    settle(&mut harness);
    assert_eq!(load_classes(&mut harness, "acme/app"), ["user"], "opened by hand");

    let services = harness.state_mut().services();
    let edited = services.connection("gl").cloned().map(|it| Connection { token: None, ..it });
    services.connections.upsert(edited.expect("the connection")).expect("saved");
    cv_testkit::poll_until("the list under the new stamp asked", || {
        harness.step();
        host.asked(&site) == 2
    });
    settle(&mut harness);
    assert_eq!(load_classes(&mut harness, "acme/app"), ["user", "visible"]);
}

/// Regression: a read-ahead of the repository page (`warm`) that rebuilt its cards for a state
/// switched meanwhile asked the new state's list as the owner (class `User`). It loads as the
/// read-ahead's lease says.
#[test]
fn a_read_ahead_rebuild_asks_nothing_as_the_owner() {
    let site = repository_unit("acme/app");
    let host = Host::new(UnitAnswers::default().rows(&site, vec![samples::summary("acme/app", 1)]));
    let mut harness = page("sources-warm-rebuild", repository_page("acme/app"), &host, &[]);
    settle(&mut harness);
    assert_eq!(load_classes(&mut harness, "acme/app"), ["user"], "opened by hand");

    harness.state_mut().is_hidden = true;
    harness.state_mut().services().settings.list_filters.repository_state = StateFilter::Merged;
    settle(&mut harness);
    assert_eq!(load_classes(&mut harness, "acme/app"), ["user", "visible"]);
}

/// A repository page over rows the overview brought whose own unit fails says "Not updated" with
/// its way out, never "Checked" with the other list's age.
#[test]
fn a_failed_own_list_under_known_rows_says_not_updated() {
    let site = repository_unit("acme/app");
    let answers = UnitAnswers::default()
        .rows(&overview_unit(), vec![samples::summary("acme/app", 1)])
        .failing(&site, network());
    let host = Host::new(answers);
    let mut harness = overview("sources-known-failed", &host);
    settle(&mut harness);

    harness.state_mut().page = PullRequestListPage::after(repository_page("acme/app"), None);
    settle(&mut harness);
    assert!(has(&harness, "Change 1"), "the row the overview brought stays");
    assert!(has(&harness, "acme/app: Not updated"));
    assert!(!has(&harness, "acme/app: Checked"));
    // Regression (review of round b's last round, entries 5 and 15): its tooltip said "Rows were
    // checked {age}" with the age of the overview's answer.
    let state = card_state(&harness);
    let has_no_age = matches!(state, Some(CardFreshness::Failed { has_rows: true, age: None, .. }));
    assert!(has_no_age, "{state:?}");
}

/// The repository page over rows the overview brought, opened with its own unit held, then
/// answered with `own`: the harness after the overview settled and the page opened.
fn opened_over_known_rows(
    name: &str,
    own: UnitAnswers,
    prepare: fn(&mut Services),
) -> (Harness<'static, Scene>, Host) {
    let answers = own.rows(&overview_unit(), vec![samples::summary("acme/app", 1)]);
    let host = Host::new(answers);
    let mut harness = prepared(name, (ListSource::Overview, Vec::new()), &host, (&[], prepare));
    settle(&mut harness);
    harness.state_mut().page = PullRequestListPage::after(repository_page("acme/app"), None);
    (harness, host)
}

/// Review of round b's last round, entry 17 (part 5): the chip over known rows, through the page,
/// when the list's own unit is refused: "Sign-in needed", without the age of the rows other lists
/// brought.
#[test]
fn a_refused_own_list_under_known_rows_says_sign_in_needed_without_an_age() {
    let site = repository_unit("acme/app");
    let own = UnitAnswers::default().failing(&site, status(401));
    let (mut harness, _host) = opened_over_known_rows("sources-known-refused", own, |_| {});
    settle(&mut harness);
    assert!(has(&harness, "Change 1"));
    assert!(has(&harness, "acme/app: Sign-in needed"));
    let state = card_state(&harness);
    assert!(matches!(state, Some(CardFreshness::SignInNeeded { age: None, .. })), "{state:?}");
}

/// Review of round b's last round, entry 17 (part 5) and entry 15: the chip over known rows while
/// the host's pause holds the list's own unit says "Waiting" without an age, and while the owner's
/// ask waits behind a hold of the connection, "Checking".
#[test]
fn known_rows_under_a_pause_or_a_waiting_ask_name_no_age() {
    let hold = Hold::default();
    let site = repository_unit("acme/app");
    let own = UnitAnswers::default().rows(&site, Vec::new()).held(&site, &hold);
    let (mut harness, host) = opened_over_known_rows("sources-known-paused", own, |_| {});
    cv_testkit::poll_until("the page's own unit asked", || {
        harness.step();
        host.asked(&site) == 1
    });
    harness.run_steps(2);
    let now = harness.state().clock.wall();
    let card = &harness.state().page.queries.cards()[0];
    let paused =
        Moment::at(now).holding("gl", review_core::http::Api::Rest, Duration::from_secs(60));
    let state = card_freshness::of(card, &paused);
    assert!(matches!(state, Some(CardFreshness::Waiting { age: None, .. })), "{state:?}");
    hold.release();

    let answers = UnitAnswers::default()
        .rows(&overview_unit(), vec![samples::summary("acme/app", 1)])
        .rows(&site, Vec::new());
    let host = Host::new(answers);
    let mut harness = overview("sources-known-checking", &host);
    settle(&mut harness);
    harness.state_mut().services().lists.hold("gl");
    harness.state_mut().page = PullRequestListPage::after(repository_page("acme/app"), None);
    harness.run_steps(4);
    assert_eq!(host.asked(&site), 0, "the hold keeps the ask waiting");
    assert!(has(&harness, "Change 1"));
    assert!(has(&harness, "acme/app: Checking"), "the owner's ask waits behind the hold");
    assert!(!has(&harness, "acme/app: Checked"));
}

/// Regression (review of round b's last round, entry 4): a repository page under a saved person
/// filter, over rows of other people the overview brought, said "No pull requests created by
/// Alice here." while its own list still loaded. It keeps its skeleton until its own answer; then
/// the note is the list's.
#[test]
fn a_preview_says_no_empty_result_until_its_own_list_answers() {
    let hold = Hold::default();
    let site = repository_unit("acme/app");
    let own = UnitAnswers::default()
        .rows(&site, vec![samples::summary("acme/app", 2)])
        .held(&site, &hold);
    let alice = |services: &mut Services| {
        services.settings.list_filters.repository_person =
            Some(review_store::ListPerson::Someone {
                id: "7".into(),
                login: Some("alice".into()),
                display_name: "Alice".into(),
            });
    };
    let (mut harness, host) = opened_over_known_rows("sources-known-empty", own, alice);
    cv_testkit::poll_until("the page's own unit asked", || {
        harness.step();
        host.asked(&site) == 1
    });
    harness.run_steps(2);
    let note = "No pull requests created by Alice here.";
    assert!(!has(&harness, note), "the list has not answered");

    hold.release();
    settle(&mut harness);
    assert!(has(&harness, note), "its own answer has none of hers");
}

/// The same in the Favorites lane: the overview's repository filter on another repository hides
/// the rows the overview brought of the starred one; the lane says nothing empty until the starred
/// repository's own list answered.
#[test]
fn a_lane_of_previews_says_no_empty_result_until_its_lists_answer() {
    let hold = Hold::default();
    let starred = favorite_unit("acme/app");
    let answers = UnitAnswers::default()
        .rows(&overview_unit(), vec![samples::summary("acme/app", 1)])
        .rows(&favorite_unit("acme/lib"), vec![samples::summary("acme/lib", 5)])
        .rows(&starred, vec![samples::summary("acme/app", 1)])
        .held(&starred, &hold);
    let host = Host::new(answers);
    let filter = |services: &mut Services| {
        services.settings.list_filters.repository = Some(("gl".into(), "acme/lib".into()));
    };
    let source = (ListSource::Overview, Vec::new());
    let mut harness = prepared("sources-known-lane-empty", source, &host, (&["acme/app"], filter));
    cv_testkit::poll_until("the filter's rows and the lane's ask", || {
        harness.step();
        has(&harness, "Change 5") && host.asked(&starred) == 1
    });
    harness.run_steps(2);
    let note = "No pull requests in the chosen repository.";
    assert!(!has(&harness, note), "the starred list has not answered");

    hold.release();
    settle(&mut harness);
    assert!(has(&harness, note), "its own answer lies outside the filter");
}

/// Regression (review of round b's last round, entry 13): no test held a card with its own
/// restored unit beside known rows, where only the own rows count. The lane, the filter's card on
/// the starred repository and its section count the two saved rows, not the overview's third.
#[test]
fn a_restored_list_counts_only_its_own_rows_beside_known_ones() {
    let dir = Arc::new(ScratchDir::new("sources-known-restored-count"));
    let starred = favorite_unit("acme/app");
    let own = vec![samples::summary("acme/app", 1), samples::summary("acme/app", 2)];
    let first = UnitAnswers::default().rows(&overview_unit(), Vec::new()).rows(&starred, own);
    let host = Host::new(first);
    let source = || (ListSource::Overview, Vec::new());
    {
        let mut harness = prepared_in(dir.clone(), source(), &host, (&["acme/app"], |_| {}));
        settle(&mut harness);
        assert!(has(&harness, "Favorites (1 repository), 2 pull requests, expanded"));
    }

    let hold = Hold::default();
    let overview_rows = (1..=3).map(|number| samples::summary("acme/app", number)).collect();
    let second = UnitAnswers::default()
        .rows(&overview_unit(), overview_rows)
        .rows(&starred, Vec::new())
        .held(&starred, &hold);
    host.answer(second);
    let filter = |services: &mut Services| {
        services.settings.list_filters.repository = Some(("gl".into(), "acme/app".into()));
    };
    let mut harness = prepared_in(dir, source(), &host, (&["acme/app"], filter));
    cv_testkit::poll_until("the overview's first answer", || {
        harness.step();
        host.asked(&overview_unit()) == 2
    });
    harness.run_steps(2);
    // The overview answers again, later than the saved copy of the starred repository's list.
    harness.state().clock.advance(Duration::from_secs(60));
    let Scene { page, services, .. } = harness.state_mut();
    page.relist_for_test(services.as_ref().expect("made"));
    cv_testkit::poll_until("the overview's third row beside the saved two", || {
        harness.step();
        shows(&harness, "Change 3")
    });
    harness.run_steps(2);
    assert!(has(&harness, "Favorites (1 repository), 2 pull requests, expanded"), "the lane");
    // The filter's card label shows on two nodes; either says the count.
    assert!(shows(&harness, "gl, 2 pull requests, expanded"), "the filter's card");
    assert!(shows(&harness, "acme/app, 2 pull requests, expanded"), "the section");
    assert!(!shows(&harness, "3 pull requests"), "no count takes the known row");
    assert!(has(&harness, "Favorites: Saved"), "the lane's own saved copy");
    hold.release();
}

/// Regression (review of round b's last round, entry 14): nothing pinned that expanding a lane
/// over rows other lists brought asks its list by the owner: those rows' age is not the list's,
/// so the card is due however fresh they are.
#[test]
fn expanding_a_lane_over_known_rows_asks_its_list_as_the_owner() {
    let site = favorite_unit("acme/app");
    let own = vec![samples::summary("acme/app", 1), samples::summary("acme/app", 2)];
    let answers = UnitAnswers::default()
        .rows(&overview_unit(), vec![samples::summary("acme/app", 1)])
        .rows(&site, own);
    let host = Host::new(answers);
    let collapse = |services: &mut Services| services.settings.favorites.is_collapsed = true;
    let source = (ListSource::Overview, Vec::new());
    let mut harness =
        prepared("sources-known-lane-expand", source, &host, (&["acme/app"], collapse));
    settle(&mut harness);
    assert_eq!(host.asked(&site), 0, "a collapsed lane asks nothing");

    harness.click_at(button(&harness, "Favorites (1 repository), collapsed"));
    cv_testkit::poll_until("the lane's own unit asked", || {
        harness.step();
        host.asked(&site) == 1
    });
    settle(&mut harness);
    assert_eq!(load_classes(&mut harness, "acme/app"), ["user"], "the owner's expand asks");
    assert!(has(&harness, "Favorites (1 repository), 2 pull requests, expanded"));
}

/// Review of round b's last round, entry 17 (part 3): a cut starred repository's footer in the
/// lane names the repository, and the overview filter's own cut list says how many of the most
/// recently updated show, with the way to the repository on its host.
#[test]
fn a_cut_favorite_and_the_filters_cut_list_say_their_count() {
    let starred = favorite_unit("acme/app");
    let rows = vec![samples::summary("acme/app", 1), samples::summary("acme/app", 2)];
    let host = Host::new(UnitAnswers::default().rows(&overview_unit(), Vec::new()))
        .whole(&starred, cut(rows, Some(250)));
    let info = RepositoryInfo {
        key: "acme/app".into(),
        name: "app".into(),
        description: None,
        web_url: "https://gitlab.example.com/acme/app".into(),
        default_branch: Some("main".into()),
    };
    let filter = |services: &mut Services| {
        services.settings.list_filters.repository = Some(("gl".into(), "acme/app".into()));
    };
    let source = (ListSource::Overview, vec![info]);
    let mut harness = prepared("sources-cut-favorite", source, &host, (&["acme/app"], filter));
    settle(&mut harness);
    let text = "Showing the 2 most recently updated pull requests of 250.";
    assert!(has(&harness, &format!("acme/app: {text}")), "the lane names the repository");
    assert_eq!(harness.query_all_by_label(text).count(), 1, "the filter's card does not");
    let opens = harness.query_all_by_role_and_label(Role::Button, "Open acme/app in browser");
    assert_eq!(opens.count(), 2, "each footer opens the repository");
}

/// Some node's label holds `text`: a row or header that shows on several nodes (the lane and the
/// filter's card list the same row) counts once.
fn shows(harness: &Harness<'_, Scene>, text: &str) -> bool {
    harness.query_all_by_label_contains(text).next().is_some()
}
