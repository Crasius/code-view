//! A list's known rows (rows other lists brought before its own answer) are a preview: no header
//! counts them, the chip says the list's own state, and the page asks by the owner (class
//! `User`) only when opened by hand.

use super::*;

/// The classes the loads (answered or failed) of the units labelled `label` ran in, as the lists'
/// journal logged them.
fn load_classes(harness: &mut Harness<'_, Scene>, label: &str) -> Vec<String> {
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
}
