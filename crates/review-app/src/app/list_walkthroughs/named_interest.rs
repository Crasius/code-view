//! What the owner names loads first (plan D9, section 4.1), in the whole app on the scripted hosts:
//! the overview's repository filter, a collapsed card the owner expands, a role switch that reads
//! the units "All" already holds, the footer of a cut card and the repository page that opens with
//! the rows other lists brought. Each test asserts what the screen shows and the host's ordered
//! log; an answer the test keeps back is held at the host (`Script::hold`), and the waits step
//! frames for a signal while it is held, never for the lists to be quiet. A count that says a
//! request came once or not at all is read where no hold is open, once the background work ended
//! (`settle_background`); a journal line the test reads is part of its wait's signal.

use egui_kittest::Harness;
use egui_kittest::kittest::{AccessKitNode, NodeT, Queryable};
use review_store::AppSettings;

use super::super::ReviewApp;
use super::super::walkthrough::{
    app_with, has, pick_role, press, press_role, pump, saved_paths, settle_background, step,
    wait_until, wait_until_unsettled,
};
use super::frames::{journal, label, rows, slot};
use super::hosts::{GitHubListHost, GitLabListHost, START, World};
use cv_runtime::route::Route;
use cv_testkit::{Clicks, ScratchDir};
use egui::accesskit::Role;
use review_core::PullRequestScope;
use review_core::http::{Api, Class};

/// Every list request of the GitHub host: the searches, the repositories' pull requests, the user,
/// the organizations and the owners' kinds.
const GITHUB_LISTS: [&str; 5] = [
    "/api/graphql#search",
    "/api/v3/repos/*/pulls",
    "/api/v3/user",
    "/api/v3/user/orgs",
    "/api/v3/users/*",
];
/// Every list request of the GitLab host: the group, project and own listings.
const GITLAB_LISTS: &str = "/api/v4/*merge_requests";

/// The whole app on `connection` saved, with `stars` of it starred and `collapsed` connections
/// collapsed, in a window of `size` at a quarter second a frame.
fn app(
    scratch: &ScratchDir,
    connection: &review_core::Connection,
    stars: &[String],
    collapsed: bool,
    size: [f32; 2],
) -> Harness<'static, ReviewApp> {
    let paths = saved_paths(scratch, std::slice::from_ref(connection));
    let mut settings = AppSettings::default();
    for repository in stars {
        settings.favorites.toggle(&connection.id, repository);
    }
    if collapsed {
        settings.collapsed_connections.insert(connection.id.clone());
    }
    settings.save(&paths.settings_file()).expect("save the settings");
    let builder = Harness::builder().with_size(size).with_step_dt(0.25);
    app_with(builder, paths, cv_providers::create_provider)
}

/// Whether a header of the page counts its rows (", 4 pull requests, expanded").
fn counts(harness: &Harness<'_, ReviewApp>) -> bool {
    harness.query_all_by_label_contains(" pull requests, ").next().is_some()
        || harness.query_all_by_label_contains(" pull request, ").next().is_some()
}

/// The labels that hold `name`, joined: a status ("org-01/repo-02: Loading") or a card's header
/// ("Scripted GitHub, expanded, loading").
fn labels(harness: &Harness<'_, ReviewApp>, name: &str) -> String {
    let nodes = harness.query_all_by_label_contains(name);
    let labels: Vec<String> =
        nodes.map(|node| node.accesskit_node().label().unwrap_or_default()).collect();
    labels.join(" | ")
}

/// Whether a label that holds `name` says its list loads.
fn says_loading(harness: &Harness<'_, ReviewApp>, name: &str) -> bool {
    labels(harness, name).to_lowercase().contains("loading")
}

/// Ten owners with a repository each on GitHub, nine of them starred, their listings held until
/// the request gate's six slots are full and three more wait in the gate. The owner picks the
/// tenth repository in the repository filter: its listing is the gate's first list request after
/// the pick, ahead of the starred listings queued before it, as soon as one slot frees, and its rows
/// show while the rest is held. The gate's aging is switched off for the host
/// (`review_core::http::set_aging`): the order of classes is asserted, and a run suspended past the
/// aging (10 s of real time) would let the oldest starred listing take the slot.
#[test]
fn a_repository_filter_loads_that_repository_first() {
    let host = GitHubListHost::start(World::generated(10, 1, 2));
    let origin = host.uri();
    review_core::http::set_aging(&origin, Api::Rest, std::time::Duration::MAX);
    // The rows' line counts queue there too, in the background class.
    let queued = |class| review_core::http::slots(&origin, Api::Rest).queued_in(class);
    let starred: Vec<String> = (1..=9).map(|owner| format!("org-0{owner}/repo-01")).collect();
    let listings = host.script().hold("/api/v3/repos/org-0*");
    let scratch = ScratchDir::new("named-filter");
    let connection = host.connection("github", "Scripted GitHub");
    let mut harness = app(&scratch, &connection, &starred, false, [1440.0, 6_000.0]);
    let log = host.script().log();
    let filtered = "org-10/repo-01";
    // The three other starred listings wait in the gate (beside them a request of the overview's
    // own chain that came after the slots filled).
    wait_until_unsettled(&mut harness, "the starred listings held, the own rows in", |harness| {
        listings.waiting() == 6
            && rows(harness).contains(&(filtered.to_owned(), 1))
            && queued(Class::Visible) >= 3
    });
    assert_eq!(queued(Class::User), 0, "nothing the owner asked waits yet");

    press(&mut harness, "Repository: All repositories");
    log.enter("filter");
    press(&mut harness, &format!("{filtered}  ·  Scripted GitHub"));
    wait_until_unsettled(&mut harness, "the filter's card loading", |harness| {
        says_loading(harness, "Scripted GitHub, ")
    });
    // The card says it loads once its load started; the gate is the signal that the filter's
    // listing waits there beside the three starred ones, so a freed slot can go to it.
    wait_until_unsettled(&mut harness, "the filter's listing queued in the gate", |_| {
        queued(Class::User) == 1
    });
    // The own rows' checks and the overview's searches may still reach the host: they pass
    // GraphQL's gate, not the full one. Only the REST gate's list requests count.
    let gated = &GITHUB_LISTS[1..];
    let held = log.of_kinds("filter", gated);
    assert!(held.is_empty(), "the gate's slots are full: {log}");
    listings.release_one();
    wait_until_unsettled(&mut harness, "the filtered repository's rows", |harness| {
        has(harness, &label(filtered, 2)) && has(harness, &label(filtered, 1))
    });
    let lists = log.of_kinds("filter", gated);
    let first = lists.first().map(|entry| entry.path.clone()).unwrap_or_default();
    assert_eq!(first, format!("/api/v3/repos/{filtered}/pulls"), "the filter's first: {log}");
    assert!(listings.waiting() >= 5, "the rest is held: {log}");
    listings.release();
}

/// A GitLab connection collapsed from the start asks nothing; expanding its card asks its lists
/// at once, as the owner's own load (class "user" in the journal).
#[test]
fn an_expanded_card_loads_at_once() {
    let host = GitLabListHost::start(World::generated(2, 1, 2));
    let scratch = ScratchDir::new("named-expand");
    let connection = host.connection("gitlab", "Scripted GitLab");
    let mut harness = app(&scratch, &connection, &[], true, [1440.0, 900.0]);
    let log = host.script().log();
    wait_until(&mut harness, "the collapsed card", |harness| {
        has(harness, "Scripted GitLab, collapsed")
    });
    settle_background(&mut harness);
    pump(&mut harness, 30.0);
    assert_eq!(
        log.count(super::hosts::START, GITLAB_LISTS),
        0,
        "a collapsed card asks nothing: {log}"
    );

    log.enter("expand");
    harness.click_at(harness.get_by_label_contains("Scripted GitLab, collapsed").rect());
    // Two groups and the owner's two own listings inside them.
    wait_until_unsettled(&mut harness, "the card's four listings", |_| {
        log.count("expand", GITLAB_LISTS) == 4
    });
    // Only the group listings bring row 2; the own listings are loads of their own, so their
    // journal lines are part of the signal.
    let loads = |journal: &str| journal.lines().filter(|line| line.contains(" loaded ")).count();
    wait_until_unsettled(&mut harness, "the rows of both groups and four loads", |harness| {
        has(harness, &label("org-01/repo-01", 2))
            && has(harness, &label("org-02/repo-01", 2))
            && loads(&journal(harness)) == 4
    });
    // No hold is open: once the work ended, a listing asked twice is in the log and the journal.
    settle_background(&mut harness);
    assert_eq!(log.count("expand", GITLAB_LISTS), 4, "each listing once: {log}");
    let journal = journal(&harness);
    assert_eq!(loads(&journal), 4, "four loads: {journal}");
    let mut lines = journal.lines().filter(|line| line.contains(" loaded "));
    assert!(lines.all(|line| line.contains(" user loaded ")), "by the owner: {journal}");
}

/// GitHub's "All" names the role units, so after it answered a switch to "Created by me" and to
/// "Assigned to me" shows their rows at once from the units it holds, asks the host nothing, and
/// the page still says when it checked.
#[test]
fn switching_role_shows_current_rows_without_a_load() {
    let host = GitHubListHost::start(World::generated(2, 2, 4));
    let scratch = ScratchDir::new("named-role-switch");
    let mut harness = host.harness(&scratch);
    let log = host.script().log();
    // The newest repository's rows, at the top of the page.
    let (mine, asked, other) =
        (label("org-01/repo-01", 1), label("org-01/repo-01", 4), label("org-01/repo-01", 2));
    wait_until_unsettled(&mut harness, "All with every source answered", |harness| {
        has(harness, &mine) && has(harness, &other) && slot(harness).contains("Checked")
    });

    log.enter("switch");
    pick_role(&mut harness, "Created by me");
    wait_until_unsettled(&mut harness, "the owner's own rows", |harness| {
        has(harness, &mine) && !has(harness, &other) && !has(harness, &asked)
    });
    assert!(slot(&harness).contains("Checked"), "still checked: {}", slot(&harness));
    pick_role(&mut harness, "Assigned to me");
    wait_until_unsettled(&mut harness, "the review requests", |harness| {
        has(harness, &asked) && !has(harness, &mine) && !has(harness, &other)
    });
    assert!(slot(&harness).contains("Checked"), "still checked: {}", slot(&harness));
    // No hold is open: once the work ended, a load either switch started is in the log.
    settle_background(&mut harness);
    assert!(log.of_kinds("switch", &GITHUB_LISTS).is_empty(), "no list request: {log}");
}

/// A start in "Created by me" on GitHub before the login is known (review of prl-units-tidy,
/// entry 8): the first load reads the user once, and once it answered the list is the shared
/// `involves:@me` search kept by the login. So a refresh sends that search and no `author:@me`
/// search, and a switch to another role and back sends no list request on the way back. (The
/// state filter has an "All" of its own, so the role switched to is "Assigned to me".)
#[test]
fn a_list_planned_before_the_login_takes_the_shared_search_on_github() {
    let host = GitHubListHost::start(World::generated(2, 2, 4));
    let scratch = ScratchDir::new("named-created-first");
    let connection = host.connection("github", "Scripted GitHub");
    let paths = saved_paths(&scratch, std::slice::from_ref(&connection));
    let mut settings = AppSettings::default();
    settings.list_filters.scope = PullRequestScope::CreatedByMe;
    settings.save(&paths.settings_file()).expect("save the settings");
    // A short frame step keeps the way back inside the lease window below at any frame pace: 200
    // frames for its 20 s (ours), where the way back takes about 35 frames plus the load's.
    let builder = Harness::builder().with_size([1440.0, 2_000.0]).with_step_dt(0.1);
    let mut harness = app_with(builder, paths, cv_providers::create_provider);
    let log = host.script().log();
    let (mine, asked, other) =
        (label("org-01/repo-01", 1), label("org-01/repo-01", 4), label("org-01/repo-01", 2));
    let search = GITHUB_LISTS[0];
    wait_until_unsettled(&mut harness, "the owner's own rows", |harness| {
        has(harness, &mine) && !has(harness, &other) && slot(harness).contains("Checked")
    });
    settle_background(&mut harness);
    assert_eq!(log.count(START, GITHUB_LISTS[2]), 1, "one read of the user: {log}");

    log.enter("refresh");
    let refreshed = harness.ctx.input(|input| input.time);
    harness.click_at(harness.get_by_label("Refresh (F5)").rect());
    wait_until(&mut harness, "the refresh's search", |_| log.count("refresh", search) > 0);
    settle_background(&mut harness);
    let searches = log.of_kinds("refresh", &[search]);
    let is_shared = searches.iter().all(|entry| entry.query.contains("involves:@me"));
    assert!(!searches.is_empty() && is_shared, "the shared search alone: {log}");

    pick_role(&mut harness, "Assigned to me");
    wait_until_unsettled(&mut harness, "the review requests", |harness| {
        has(harness, &asked) && !has(harness, &mine) && slot(harness).contains("Checked")
    });
    settle_background(&mut harness);
    log.enter("back");
    pick_role(&mut harness, "Created by me");
    // A list whose lease comes back later than this after its last answer loads by the lease rule
    // (`Cause::Appeared`), not by a new plan: the way back must be inside it.
    let window = cv_runtime::lists::policy::Schedule::unseen().on_lease.as_secs_f64();
    let elapsed = harness.ctx.input(|input| input.time) - refreshed;
    assert!(
        elapsed < window,
        "the way back lies inside the lease window of {window} s: {elapsed} s after the refresh"
    );
    wait_until_unsettled(&mut harness, "the owner's own rows again", |harness| {
        has(harness, &mine) && !has(harness, &asked) && !has(harness, &other)
    });
    settle_background(&mut harness);
    assert!(log.of_kinds("back", &GITHUB_LISTS).is_empty(), "no list request: {log}");
}

/// A GitLab group of 120 merge requests in two projects: its listing reads one page of 100, so the
/// connection's card is cut and its footer says how many rows show, with "Choose repository" (a
/// window tall enough to lay the footer out). The
/// button opens the repository picker; choosing a project lists that project's rows, those past
/// the cut included, with one request.
#[test]
fn a_cut_card_says_so_and_the_repository_filter_lists_the_rest() {
    let host = GitLabListHost::start(World::generated(1, 2, 60));
    let scratch = ScratchDir::new("named-cut-card");
    let connection = host.connection("gitlab", "Scripted GitLab");
    // Tall enough for the card's footer to be laid out: the list lays out only the rows on screen.
    let mut harness = app(&scratch, &connection, &[], false, [1440.0, 24_000.0]);
    let log = host.script().log();
    let chosen = "org-01/repo-02";
    wait_until(&mut harness, "the group's page and the own rows", |harness| {
        rows(harness).len() > 100 && slot(harness).contains("Checked")
    });
    settle_background(&mut harness);
    let shown = rows(&harness);
    assert!(!shown.contains(&(chosen.to_owned(), 2)), "row 2 is past the cut");

    // The count is the card's own rows (`cards/footer.rs`), not every row of the overview.
    // A label keeps its text in its value (`cv_widgets::glyph::speak_as`).
    let value = |node: &AccessKitNode<'_>| node.value().unwrap_or_default();
    let footer = harness
        .query_all_by(move |node| value(node).starts_with("Showing the newest "))
        .next()
        .map(|node| value(&node.accesskit_node()))
        .unwrap_or_default();
    // Every row of the overview is this card's here: the group's page and the own listings.
    let says = format!("Showing the newest {} pull requests.", shown.len());
    assert_eq!(footer, says, "the cut card's footer");
    press_role(&mut harness, Role::Button, "Choose repository");
    log.enter("pick");
    press(&mut harness, &format!("{chosen}  ·  Scripted GitLab"));
    wait_until(&mut harness, "the chosen project's rows", |harness| {
        rows(harness).contains(&(chosen.to_owned(), 2))
    });
    assert!(has(&harness, "Repository: org-01/repo-02"), "the filter is set");
    // No hold is open: once the work ended, a second listing is in the log.
    settle_background(&mut harness);
    let lists: Vec<_> =
        log.in_phase("pick").into_iter().filter(|entry| entry.is(GITLAB_LISTS)).collect();
    assert_eq!(lists.len(), 1, "one request: {log}");
    assert!(lists[0].is("/api/v4/projects/*/merge_requests"), "the project's listing: {log}");
}

/// The repository page opens with the rows the overview's units brought, on its first frame:
/// no count (the page counts its rows nowhere) and "Loading"; it asks its own unit once, as the
/// owner's load, and says it checked once that answered.
#[test]
fn a_repository_page_opens_with_known_rows_and_checks_its_own_unit() {
    let host = GitHubListHost::start(World::generated(2, 2, 4));
    let scratch = ScratchDir::new("named-repository-page");
    let mut harness = host.harness(&scratch);
    let log = host.script().log();
    let repository = "org-01/repo-02";
    wait_until(&mut harness, "every row of the overview", |harness| {
        let rows = rows(harness);
        (1..=4).all(|number| rows.contains(&(repository.to_owned(), number)))
    });
    settle_background(&mut harness);

    let page = host.script().hold("/api/v3/repos/*");
    log.enter("open");
    let route = Route::RepositoryPullRequests {
        connection_id: "github".to_owned(),
        repository_key: repository.to_owned(),
    };
    harness.state_mut().navigator.go(route);
    step(&mut harness);
    let known = (1..=4).all(|number| has(&harness, &label(repository, number)));
    assert!(known, "the known rows on the first frame");
    // The page counts its rows nowhere today; this pins "no count from a preview" for the day it
    // gets a header count.
    assert!(!counts(&harness), "no count from known rows");
    wait_until_unsettled(&mut harness, "the page's own listing held", |_| page.waiting() == 1);
    let status = format!("{repository}: ");
    assert!(
        says_loading(&harness, &status),
        "the page says it loads: {}",
        labels(&harness, &status)
    );
    page.release();
    let checked = format!("{repository}: Checked");
    // A landing writes the store before its journal line: the line is part of the signal.
    let own_loads = |journal: &str| {
        let lines = journal.lines();
        lines.filter(|line| line.contains(repository) && line.contains(" loaded ")).count()
    };
    wait_until_unsettled(&mut harness, "its own unit checked", |harness| {
        harness.query_all_by_label_contains(&checked).next().is_some()
            && own_loads(&journal(harness)) >= 1
    });
    assert!((1..=4).all(|number| has(&harness, &label(repository, number))), "the rows stay");
    // The hold is released: once the work ended, a second ask is in the log and the journal.
    settle_background(&mut harness);
    // The page's person filter offers "Me" and asks the signed-in user for it (`PullRequestListPage::
    // me`, `Identities`): the provider kept the user the overview's reach read, so `current_user`
    // answers from memory without a request.
    assert_eq!(log.count("open", "/api/v3/user"), 0, "the signed-in user from memory: {log}");
    let lists = log.of_kinds("open", &GITHUB_LISTS);
    let lists = lists.iter().filter(|entry| !entry.is("/api/v3/user"));
    let paths: Vec<&str> = lists.map(|entry| entry.path.as_str()).collect();
    assert_eq!(paths, [format!("/api/v3/repos/{repository}/pulls")], "its own unit once: {log}");
    let journal = journal(&harness);
    let mut own =
        journal.lines().filter(|line| line.contains(repository) && line.contains(" loaded "));
    assert_eq!(own_loads(&journal), 1, "its own unit once: {journal}");
    assert!(own.all(|line| line.contains(" user loaded ")), "by the owner: {journal}");
}
