//! Opening a pull request from the list, end to end: the click (or the title bar's search) hands
//! the row to the page, whose header paints it while the detail is still on its way; a pointer
//! resting on a row reads the pages around it ahead, so the click then fetches no commits again
//! and joins a detail request still on its way.

use egui::{Key, Modifiers, Pos2, Rect, Role, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use review_core::http::traffic;
use serde_json::json;

use super::ReviewApp;
use super::github_mock::{GitHubHost, NUMBER, OWNER, REPOSITORY, TITLE, pull_path, search_row};
use super::mock_host::NEVER;
use super::walkthrough::{SharingWindow, app, set_focus, wait_idle, wait_until};
use cv_runtime::route::{PullRequestKey, Route};
use cv_testkit::{Clicks, ScratchDir};

/// The connection of the test that counts joined requests: the app counts them per connection for
/// the whole process, so no other test may use its id.
const JOINING: &str = "list-warm-join";

/// The reads of the detail around that test's click: the list's read-ahead and the page's two.
const DETAIL_READS: usize = 3;

/// A host whose "mine" search lists pull request [`NUMBER`], and whose detail never answers.
fn slow_detail() -> GitHubHost {
    let host = GitHubHost::start(OWNER, &[search_row(NUMBER, TITLE, REPOSITORY)]);
    host.delay_detail(NEVER);
    host
}

/// The requests for pull request `number`'s detail so far.
fn detail_requests(host: &GitHubHost, number: u64) -> usize {
    host.count("GET", &pull_path(number))
}

/// The detail of pull request [`NUMBER`] was asked for.
fn was_detail_asked(host: &GitHubHost) -> bool {
    detail_requests(host, NUMBER) > 0
}

#[test]
fn the_header_paints_the_clicked_row_while_the_detail_loads() {
    let scratch = ScratchDir::new("list-warm-header");
    let host = slow_detail();
    let mut harness = app(&scratch, &[host.connection("gh", "Acme")]);
    let row = format!("{NUMBER} {TITLE}");
    wait_until(&mut harness, "the pull request row", |harness| {
        harness.query_by_label(&row).is_some()
    });
    harness.click_at(harness.get_by_label(&row).rect());
    // The frame the click lands in leaves the list, and the page it opens paints in that frame.
    let mut frames = 0;
    while harness.query_by_label(&row).is_some() {
        assert!(frames < 2, "the click opens the page");
        harness.step();
        frames += 1;
    }
    assert!(harness.query_by_label(TITLE).is_some(), "the header shows the row's title at once");
    assert!(
        harness.query_by_label("Copy link to #7").is_some(),
        "and its number, which copies the row's link"
    );
    // While the detail is on its way: the request leaves on the app's background runtime, which
    // may not have sent it yet when the page painted.
    wait_until(&mut harness, "the detail request", |_| was_detail_asked(&host));
    assert!(harness.query_by_label("Updating…").is_some(), "the row is not shown as final");
    assert!(
        harness.query_by_label("More actions").is_none(),
        "votes, merge and the menu wait for the detail"
    );
}

#[test]
fn the_header_paints_the_row_the_title_bar_search_opened() {
    let scratch = ScratchDir::new("list-warm-jump");
    let host = slow_detail();
    let mut harness = app(&scratch, &[host.connection("gh", "Acme")]);
    let row = format!("{NUMBER} {TITLE}");
    wait_until(&mut harness, "the pull request row", |harness| {
        harness.query_by_label(&row).is_some()
    });
    harness.key_press_modifiers(Modifiers::COMMAND, Key::K);
    harness.event(egui::Event::Text(TITLE.to_owned()));
    for _ in 0..3 {
        harness.step();
    }
    harness.key_press(Key::Enter);
    // The frame the Enter lands in leaves the list, and the page it opens paints in that frame.
    let mut frames = 0;
    while harness.query_by_label(&row).is_some() {
        assert!(frames < 2, "Enter opens the page");
        harness.step();
        frames += 1;
    }
    assert!(
        matches!(harness.state().route, Route::PullRequest(PullRequestKey { number: NUMBER, .. })),
        "the search opened the pull request"
    );
    assert!(harness.query_by_label(TITLE).is_some(), "the header shows the row's title at once");
    // While the detail is on its way.
    wait_until(&mut harness, "the detail request", |_| was_detail_asked(&host));
    assert!(harness.query_by_label("Updating…").is_some(), "the row is not shown as final");
}

/// The list row of pull request [`NUMBER`], once it shows.
fn row_rect(harness: &mut Harness<'_, ReviewApp>) -> Rect {
    let row = format!("{NUMBER} {TITLE}");
    wait_until(harness, "the pull request row", |harness| harness.query_by_label(&row).is_some());
    harness.get_by_label(&row).rect()
}

/// A point on the row's title, clear of its buttons.
fn on_title(row: Rect) -> Pos2 {
    row.left_center() + vec2(120.0, 0.0)
}

/// The pull request's detail (`GET /pulls/7`, with its reviews), and the repository over git: the
/// mirror's fetches of commits and blobs.
fn pulls_and_git(host: &GitHubHost) -> (usize, usize) {
    let git = format!("/{REPOSITORY}.git/");
    let fetches =
        host.requests().iter().filter(|request| request.url.path().starts_with(&git)).count();
    (detail_requests(host, NUMBER), fetches)
}

#[test]
fn a_resting_pointer_warms_the_page_so_the_click_fetches_nothing_again() {
    let scratch = ScratchDir::new("list-warm-rest");
    let host = GitHubHost::with_pull_request(scratch.path());
    let mut harness = app(&scratch, &[host.connection("gh", "Acme")]);
    let row = row_rect(&mut harness);
    assert_eq!(pulls_and_git(&host), (0, 0), "the list alone asks for neither");
    harness.hover_at(on_title(row));
    // The detail lands first, the commits and the counted files after it. The detail is fresh
    // only for a while after it landed, longer than the harness's quick clock may leave it here
    // (the click joining a detail on its way is the next test). The row shows the search's line
    // counts all along, so the warm-up is done once its fetches started and the app went idle.
    wait_until(&mut harness, "the warm-up's fetches", |_| pulls_and_git(&host).1 > 0);
    wait_idle(&mut harness);
    let (pulls, fetches) = pulls_and_git(&host);
    assert_eq!(pulls, 1, "the warm-up asked for the detail once");
    assert!(fetches > 0, "and fetched the commits, a small pull request counted");

    harness.click_at(harness.get_by_label(&format!("{NUMBER} {TITLE}")).rect());
    wait_until(&mut harness, "the listed files", |harness| {
        harness
            .query_by(|node| {
                node.role() == Role::Tab
                    && node.label().is_some_and(|label| label.starts_with("Files ("))
            })
            .is_some()
    });
    wait_idle(&mut harness);
    assert!(harness.query_by_label("More actions").is_some(), "the detail is on screen");
    assert_eq!(
        pulls_and_git(&host).1,
        fetches,
        "no fetch: the commits and the counted blobs came from the mirror"
    );
}

/// The page a click opens while the read ahead of its detail is on its way joins that request
/// instead of sending its own (the HTTP layer shares identical requests in flight): the page asks
/// for the detail twice (three requests when nothing joins), both on the read ahead's key.
#[test]
fn a_click_while_the_detail_is_read_ahead_joins_its_request() {
    let scratch = ScratchDir::new("list-warm-join");
    let host = slow_detail();
    let mut harness = app(&scratch, &[host.connection(JOINING, "Acme")]);
    let row = row_rect(&mut harness);
    let window = SharingWindow::open(host.writes());
    harness.hover_at(on_title(row));
    wait_until(&mut harness, "the read ahead of the rested row", |_| was_detail_asked(&host));
    harness.click_at(harness.get_by_label(&format!("{NUMBER} {TITLE}")).rect());
    // A join shows nothing on screen and reaches no host: it gives the signal of the wait below.
    let mut joins = traffic::joins();
    let _joins = harness.state().services.background.spawn(async move {
        while joins.changed().await.is_ok() {
            cv_testkit::signal::notify();
        }
    });
    // Each of the page's reads joined the request in flight or went out on its own.
    wait_until(&mut harness, "the page's reads of the detail", |_| {
        let joined = traffic::of(JOINING).map_or(0, |traffic| traffic.shared as usize);
        joined + detail_requests(&host, NUMBER) >= DETAIL_READS
    });
    assert!(matches!(harness.state().route, Route::PullRequest(_)), "the click opened the page");
    assert!(harness.query_by_label("Updating…").is_some(), "which waits for the detail");
    // Counted before the window closes: a write that finishes after the count cannot have added
    // a request to it.
    let sent = detail_requests(&host, NUMBER);
    window.close(host.writes()).assert_count(sent, 1, 2, "on the request the list sent");
}

/// The GraphQL searches that list pull requests so far.
fn searches(host: &GitHubHost) -> usize {
    let is_search = |body: &[u8]| String::from_utf8_lossy(body).contains("search(type: ISSUE");
    host.requests().iter().filter(|request| is_search(&request.body)).count()
}

/// The host merged the pull request after the list showed it. A pointer resting on its row reads
/// the merge ahead: the row leaves the open list without a list request, and the page then opened
/// from the title bar's search opens over the detail read ahead, with no wait for one of its own.
/// That the page asks no detail of its own is pinned by
/// `a_page_opened_over_a_read_ahead_detail_counts_as_seen` (cv-lists), not here.
#[test]
fn a_merge_read_ahead_leaves_the_list_and_the_page_opens_over_it() {
    let scratch = ScratchDir::new("list-warm-merge");
    let host = GitHubHost::with_pull_request(scratch.path());
    let mut harness = app(&scratch, &[host.connection("gh", "Acme")]);
    let row = row_rect(&mut harness);
    host.answer_merged();
    let listed = searches(&host);
    harness.hover_at(on_title(row));
    let label = format!("{NUMBER} {TITLE}");
    wait_until(&mut harness, "the merged row to leave the list", |harness| {
        harness.query_by_label(&label).is_none()
    });
    assert_eq!(detail_requests(&host, NUMBER), 1, "the read-ahead asked for the detail");
    // A list load the landing asked for keeps the lists busy until its answer is in, and the
    // mock recorded its request before it answered.
    wait_until(&mut harness, "the lists at rest", |harness| {
        let services = &harness.state().services;
        services.lists.quiet() && services.background.running() == 0
    });
    assert_eq!(searches(&host), listed, "and nothing asked for the list");

    harness.key_press_modifiers(Modifiers::COMMAND, Key::K);
    harness.event(egui::Event::Text(TITLE.to_owned()));
    for _ in 0..3 {
        harness.step();
    }
    harness.key_press(Key::Enter);
    let mut frames = 0;
    while !matches!(harness.state().route, Route::PullRequest(_)) {
        assert!(frames < 2, "Enter opens the page");
        harness.step();
        frames += 1;
    }
    for _ in 0..10 {
        assert!(harness.query_by_label(TITLE).is_some(), "the header shows the pull request");
        assert!(harness.query_by_label("Updating…").is_none(), "over the detail read ahead");
        harness.step();
    }
}

/// A window that is visible but not focused (beside another window that has the focus) reads a
/// rested row ahead as a focused one does: the read-ahead runs while the window can be seen
/// (`cv_base::platform::is_window_visible`).
#[test]
fn a_resting_pointer_reads_ahead_in_an_unfocused_visible_window() {
    let scratch = ScratchDir::new("list-warm-unfocused");
    let host = slow_detail();
    let mut harness = app(&scratch, &[host.connection("gh", "Acme")]);
    let row = row_rect(&mut harness);
    set_focus(&mut harness, false);
    harness.hover_at(on_title(row));
    wait_until(&mut harness, "the read ahead of the rested row", |_| was_detail_asked(&host));
    assert_eq!(detail_requests(&host, NUMBER), 1, "read once");
}

#[test]
fn a_pointer_that_moves_on_before_the_dwell_starts_nothing() {
    let scratch = ScratchDir::new("list-warm-pass");
    let host = slow_detail();
    let mut harness = app(&scratch, &[host.connection("gh", "Acme")]);
    let row = row_rect(&mut harness);
    // A quarter second a frame: the pointer never stays the 400 ms on the row.
    for step in 0..8u8 {
        harness.hover_at(on_title(row) + vec2(f32::from(step) * 6.0, 0.0));
        harness.step();
    }
    harness.hover_at(Pos2::new(row.center().x, row.bottom() + 200.0));
    for _ in 0..8 {
        harness.step();
    }
    assert!(!was_detail_asked(&host), "nothing warmed while the pointer was on its way");

    harness.hover_at(on_title(row));
    for _ in 0..3 {
        harness.step();
    }
    wait_until(&mut harness, "the warm-up of the rested row", |_| was_detail_asked(&host));
}

/// Resting on the second row reads the first three: the rested one and those painted above and
/// below it (a draft too); the fourth stays unread.
#[test]
fn a_resting_pointer_reads_the_rows_around_it_ahead() {
    let scratch = ScratchDir::new("list-warm-around");
    let mut draft = search_row(8, "Charlie", REPOSITORY);
    draft["isDraft"] = json!(true);
    let rows = [
        search_row(5, "Alpha", REPOSITORY),
        search_row(6, "Bravo", REPOSITORY),
        draft,
        search_row(9, "Delta", REPOSITORY),
    ];
    let host = GitHubHost::start(OWNER, &rows);
    let mut harness = app(&scratch, &[host.connection("gh", "Acme")]);
    let rows = [(5, "5 Alpha"), (6, "6 Bravo"), (8, "8 Charlie"), (9, "9 Delta")];
    wait_until(&mut harness, "the rows", |harness| {
        rows.iter().all(|(_, label)| harness.query_by_label(label).is_some())
    });
    // Top to bottom, as painted: (number, rect).
    let mut painted: Vec<(u64, Rect)> =
        rows.iter().map(|(number, label)| (*number, harness.get_by_label(label).rect())).collect();
    painted.sort_by(|a, b| a.1.top().total_cmp(&b.1.top()));
    let order: Vec<u64> = painted.iter().map(|(number, _)| *number).collect();
    let rested = painted[1].1;

    harness.hover_at(on_title(rested));
    wait_until(&mut harness, "the reads around the rested row", |_| {
        order[..3].iter().all(|number| detail_requests(&host, *number) > 0)
    });
    wait_idle(&mut harness);
    for number in &order[..3] {
        assert_eq!(
            detail_requests(&host, *number),
            1,
            "#{number}, at or beside the pointer, read once"
        );
    }
    assert_eq!(detail_requests(&host, order[3]), 0, "#{}, two rows away, not read", order[3]);
}
