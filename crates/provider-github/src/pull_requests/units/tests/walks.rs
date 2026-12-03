//! How far a unit pages and when it says it is cut: the limits by state, the scan of a merged or
//! closed repository list, null nodes, and rows that move while a unit pages.

use std::sync::atomic::{AtomicU64, Ordering};

use review_core::listing::{ListAsk, Truncated, UnitRequest};
use review_core::{PullRequestScope, StateFilter};
use serde_json::{Value, json};
use wiremock::matchers::{body_string_contains, method, path, query_param};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

use super::{
    INVOLVED, Paged, answer, fixture, graphql, in_repository, node, numbers, ok_json, page_number,
    page_of, provider_with_token, query, results, timed_out, unit,
};

/// `GET /repos/acme/site/pulls?state=closed` with `pages` linked pages of 100 rows, each with three
/// closed without a merge; the last page names a further one when `names_more`.
struct ClosedPages {
    origin: String,
    pages: u64,
    names_more: bool,
}

impl Respond for ClosedPages {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let page = page_number(request);
        let rows: Vec<Value> = (1..=100)
            .map(|index| {
                let mut row = fixture("pull_request");
                row["number"] = json!((page - 1) * 100 + index);
                row["state"] = json!("closed");
                row["closed_at"] = json!("2026-10-01T10:00:00Z");
                row["merged_at"] =
                    if index <= 3 { Value::Null } else { json!("2026-10-01T10:00:00Z") };
                row
            })
            .collect();
        let answer = ok_json(Value::Array(rows));
        if page == self.pages && !self.names_more {
            return answer;
        }
        let next = format!(
            "<{}/api/v3/repos/acme/site/pulls?state=closed&sort=updated&direction=desc&per_page=100&page={}>; rel=\"next\"",
            self.origin,
            page + 1
        );
        answer.insert_header("link", next.as_str())
    }
}

fn closed(repository: &str) -> ListAsk {
    ListAsk {
        state: StateFilter::Closed,
        ..in_repository(repository, PullRequestScope::Repository)
    }
}

/// Regression (entries 3, 14, 19 of the second review): a Closed repository list that ran out of
/// scan pages was cut without saying so. It scans five pages and says it is cut while the host
/// still names a further page; when the host names none, it is whole.
#[tokio::test]
async fn a_closed_repository_list_that_runs_out_of_scan_pages_says_truncated() {
    for names_more in [true, false] {
        let server = MockServer::start().await;
        let pages = ClosedPages { origin: server.uri(), pages: 5, names_more };
        Mock::given(method("GET"))
            .and(path("/api/v3/repos/acme/site/pulls"))
            .and(query_param("state", "closed"))
            .respond_with(pages)
            .expect(6)
            .mount(&server)
            .await;
        let provider = provider_with_token(&server);
        let site = unit(&provider, &closed("acme/site"), "repo:acme/site:closed");

        let rows = answer(&provider, UnitRequest::full(site)).await.expect("the closed list");
        assert_eq!(rows.rows.len(), 15, "names more: {names_more}");
        let cut = names_more.then_some(Truncated { shown: 15, total: None });
        assert_eq!(rows.truncated, cut, "names more: {names_more}");
    }
}

/// A role unit in a state other than Open lists the newest 100 rows and no more: one page, cut
/// because the host names a next one, the host's count as its total.
#[tokio::test]
async fn a_merged_role_list_takes_one_page_of_the_newest() {
    let server = MockServer::start().await;
    let nodes: Vec<Value> =
        (1..=100).map(|number| node("acme/app", number, "2026-10-01T10:00:00Z", None)).collect();
    graphql(r#""q":"is:pr is:merged involves:@me sort:updated""#)
        .respond_with(ok_json(json!({ "data": { "search": { "issueCount": 640,
            "pageInfo": { "hasNextPage": true, "endCursor": "100" }, "nodes": nodes } } })))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider_with_token(&server);
    let merged = ListAsk { state: StateFilter::Merged, ..query(PullRequestScope::Visible) };
    let involved = unit(&provider, &merged, "mine:involved:merged");

    let rows = answer(&provider, UnitRequest::full(involved)).await.expect("the newest");
    assert_eq!(rows.rows.len(), 100);
    assert_eq!(rows.truncated, Some(Truncated { shown: 100, total: Some(640) }));
}

/// Regression (entry 5 of the second review): null nodes (results single sign-on hides) were not
/// counted, so a search that reached its limit with them asked on or said nothing. They count as
/// fetched: 99 rows and one null reach the limit of 100, and the host's count says more matched.
#[tokio::test]
async fn null_nodes_count_as_fetched_results() {
    let server = MockServer::start().await;
    let mut nodes: Vec<Value> =
        (1..=99).map(|number| node("acme/app", number, "2026-10-01T10:00:00Z", None)).collect();
    nodes.push(Value::Null);
    graphql(r#""q":"is:pr is:merged involves:@me sort:updated""#)
        .respond_with(ok_json(json!({
            "data": { "search": { "issueCount": 150,
                "pageInfo": { "hasNextPage": false, "endCursor": "100" }, "nodes": nodes } },
            "errors": [{ "type": "FORBIDDEN", "path": ["search", "nodes", 99],
                "message": "Resource protected by organization SAML enforcement." }]
        })))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider_with_token(&server);
    let merged = ListAsk { state: StateFilter::Merged, ..query(PullRequestScope::Visible) };
    let involved = unit(&provider, &merged, "mine:involved:merged");

    let rows = answer(&provider, UnitRequest::full(involved)).await.expect("the rows");
    assert_eq!(rows.rows.len(), 99);
    assert_eq!(rows.truncated, Some(Truncated { shown: 99, total: Some(150) }));
}

/// A search of 150 rows of `acme/app` sorted by update, pages of 100 by an offset cursor. After
/// its first page it serves, #120 is updated and moves to the front.
struct MovingSearch {
    served: AtomicU64,
}

impl Respond for MovingSearch {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let body: Value = serde_json::from_slice(&request.body).unwrap_or_default();
        let offset: usize = body["variables"]["cursor"]
            .as_str()
            .and_then(|cursor| cursor.parse().ok())
            .unwrap_or(0);
        let moved = self.served.fetch_add(1, Ordering::SeqCst) > 0;
        let mut order: Vec<u64> = (1..=150).collect();
        if moved {
            order.retain(|number| *number != 120);
            order.insert(0, 120);
        }
        let nodes: Vec<Value> = order
            .iter()
            .skip(offset)
            .take(100)
            .map(|number| node("acme/app", *number, "2026-10-01T10:00:00Z", None))
            .collect();
        let end = offset + nodes.len();
        ok_json(json!({ "data": { "search": { "issueCount": 150,
            "pageInfo": { "hasNextPage": end < 150, "endCursor": end.to_string() },
            "nodes": nodes } } }))
    }
}

/// Regression (entry 20 of the second review): a pull request updated while a unit paged moved to
/// the front and was on no page still read, so it left the list until the next load. A walk of more
/// than one page reads the first once more and adds it; the row the shift repeated is kept once.
#[tokio::test]
async fn a_pull_request_updated_while_a_search_pages_stays_listed() {
    let server = MockServer::start().await;
    graphql(INVOLVED)
        .respond_with(MovingSearch { served: AtomicU64::new(0) })
        .expect(3)
        .mount(&server)
        .await;
    let provider = provider_with_token(&server);
    let involved = unit(&provider, &query(PullRequestScope::Visible), "mine:involved:open");

    let answered = answer(&provider, UnitRequest::full(involved)).await.expect("the rows");
    let mut listed = numbers(&answered.rows);
    assert_eq!(listed.first(), Some(&120), "the moved row, first");
    listed.sort_unstable();
    assert_eq!(listed, (1..=150).collect::<Vec<_>>(), "every row once");
    // Regression (review of prl-row-status round b2, point 7): the statuses of the second read had
    // no test. The moved row brings its status from it, and no row brings two.
    let mut statuses: Vec<u64> = answered.statuses.iter().map(|status| status.number).collect();
    statuses.sort_unstable();
    assert_eq!(statuses, (1..=150).collect::<Vec<_>>(), "every row's status once, #120's too");
}

/// `GET /repos/acme/app/pulls?state=closed`: `rows` closed pull requests by update, pages of 100,
/// the even ones closed without a merge. After `moves_after` pages served, #`moved` is updated and
/// moves to the front.
struct MovingRepository {
    origin: String,
    served: AtomicU64,
    rows: u64,
    moved: u64,
    moves_after: u64,
}

impl MovingRepository {
    fn new(server: &MockServer, rows: u64, moved: u64, moves_after: u64) -> Self {
        Self { origin: server.uri(), served: AtomicU64::new(0), rows, moved, moves_after }
    }
}

impl Respond for MovingRepository {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let page = usize::try_from(page_number(request)).unwrap_or(1);
        let has_moved = self.served.fetch_add(1, Ordering::SeqCst) >= self.moves_after;
        let mut order: Vec<u64> = (1..=self.rows).collect();
        if has_moved {
            order.retain(|number| *number != self.moved);
            order.insert(0, self.moved);
        }
        let rows: Vec<Value> = order
            .iter()
            .skip((page - 1) * 100)
            .take(100)
            .map(|number| {
                let mut row = fixture("pull_request");
                row["number"] = json!(number);
                row["state"] = json!("closed");
                row["closed_at"] = json!("2026-10-01T10:00:00Z");
                row["merged_at"] =
                    if number % 2 == 0 { Value::Null } else { json!("2026-10-01T10:00:00Z") };
                row
            })
            .collect();
        let answer = ok_json(Value::Array(rows));
        if u64::try_from(page * 100).unwrap_or(u64::MAX) >= self.rows {
            return answer;
        }
        let next = format!(
            "<{}/api/v3/repos/acme/app/pulls?state=closed&sort=updated&direction=desc&per_page=100&page={}>; rel=\"next\"",
            self.origin,
            page + 1
        );
        answer.insert_header("link", next.as_str())
    }
}

/// The same for a repository's closed scan, the one REST list of a repository unit that reads more
/// than one page: two pages hold 75 of its 100 rows, then the first page once more.
#[tokio::test]
async fn a_pull_request_updated_while_a_closed_repository_scans_stays_listed() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v3/repos/acme/app/pulls"))
        .and(query_param("state", "closed"))
        .respond_with(MovingRepository::new(&server, 150, 120, 1))
        .expect(3)
        .mount(&server)
        .await;
    let provider = provider_with_token(&server);
    let unit = unit(&provider, &closed("acme/app"), "repo:acme/app:closed");

    let rows = answer(&provider, UnitRequest::full(unit)).await.expect("the rows");
    assert_eq!(rows.truncated, None, "the host named no further page");
    let mut listed = numbers(&rows.rows);
    assert_eq!(listed.first(), Some(&120), "the moved row, first");
    listed.sort_unstable();
    assert_eq!(listed, (2..=150).step_by(2).collect::<Vec<_>>(), "every kept row once");
}

/// Regression (should-fix finding 3 of the one-page review): the scan filled its 100 kept rows,
/// and the second read of the first page put a moved row before them, so the unit listed 101 rows
/// and said it showed more than its limit. The moved row stays first, the oldest kept row leaves.
#[tokio::test]
async fn a_full_closed_scan_with_a_moved_row_stays_at_its_limit() {
    let server = MockServer::start().await;
    // Pages 1 and 2 before the move hold 50 kept rows each; then page 1 with #250 in front.
    Mock::given(method("GET"))
        .and(path("/api/v3/repos/acme/app/pulls"))
        .and(query_param("state", "closed"))
        .respond_with(MovingRepository::new(&server, 300, 250, 2))
        .expect(3)
        .mount(&server)
        .await;
    let provider = provider_with_token(&server);
    let unit = unit(&provider, &closed("acme/app"), "repo:acme/app:closed");

    let rows = answer(&provider, UnitRequest::full(unit)).await.expect("the rows");
    assert_eq!(rows.truncated, Some(Truncated { shown: 100, total: None }));
    let listed = numbers(&rows.rows);
    assert_eq!(listed.first(), Some(&250), "the moved row, first");
    let newest: Vec<u64> = (2..=198).step_by(2).collect();
    assert_eq!(listed.get(1..), Some(newest.as_slice()), "the newest kept rows");
}

/// Regression (blocking finding 2 of the fix review): a merged or closed repository role unit read
/// its small first page and stopped there, 20 rows of the whole batch. The row limit ends the walk:
/// the newest 100, cut only while the host names more.
#[tokio::test]
async fn a_merged_repository_role_unit_takes_the_newest_100() {
    for (served, cut) in [(100, None), (150, Some(Truncated { shown: 100, total: Some(150) }))] {
        let server = MockServer::start().await;
        // The first page of 20, the other 80, the first page once more.
        graphql(r#""q":"is:pr is:merged review-requested:@me repo:acme/app sort:updated""#)
            .respond_with(Paged { served, matched: served })
            .expect(3)
            .mount(&server)
            .await;
        let provider = provider_with_token(&server);
        let merged = ListAsk {
            state: StateFilter::Merged,
            repositories: vec!["acme/app".to_owned()],
            ..query(PullRequestScope::ReviewRequested)
        };
        let role = PullRequestScope::ReviewRequested.name();
        let app = unit(&provider, &merged, &format!("repo:acme/app:{role}:merged"));

        let rows = answer(&provider, UnitRequest::full(app)).await.expect("the newest");
        assert_eq!(rows.rows.len(), 100, "served {served}");
        assert_eq!(rows.truncated, cut, "served {served}");
    }
}

/// Regression (should-fix finding 4 of the fix review): a gateway timeout on the small first page
/// halved the page size from 100, so the same page of 20 was asked again three times. It is asked
/// at half the size that ran out of time.
#[tokio::test]
async fn a_timed_out_small_first_page_is_asked_at_half_its_size() {
    let server = MockServer::start().await;
    let review = r#""q":"is:pr is:open review-requested:@me repo:acme/app sort:updated""#;
    graphql(review)
        .and(body_string_contains(r#""first":20"#))
        .respond_with(timed_out())
        .expect(1)
        .mount(&server)
        .await;
    graphql(review)
        .and(body_string_contains(r#""first":10,"#))
        .respond_with(results(&[node("acme/app", 7, "2026-10-01T10:00:00Z", None)]))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider_with_token(&server);
    let role = PullRequestScope::ReviewRequested.name();
    let ask = in_repository("acme/app", PullRequestScope::ReviewRequested);
    let app = unit(&provider, &ask, &format!("repo:acme/app:{role}:open"));

    let rows = answer(&provider, UnitRequest::full(app)).await.expect("10 passed");
    assert_eq!((numbers(&rows.rows), rows.page_size), (vec![7], Some(10)));
}

/// Should-fix finding 4 of the fix review: the closing read of the first page only adds rows, so
/// its failure failed a unit whose pages were all read. The walked rows stand.
#[tokio::test]
async fn a_failed_second_read_of_the_first_page_keeps_the_walked_rows() {
    let server = MockServer::start().await;
    graphql(INVOLVED)
        .and(body_string_contains(r#""cursor":null"#))
        .respond_with(page_of(&[node("acme/app", 1, "2026-10-02T10:00:00Z", None)], true))
        .up_to_n_times(1)
        .with_priority(1)
        .expect(1)
        .mount(&server)
        .await;
    graphql(INVOLVED)
        .and(body_string_contains(r#""cursor":null"#))
        .respond_with(ResponseTemplate::new(500))
        .expect(1)
        .mount(&server)
        .await;
    graphql(INVOLVED)
        .and(body_string_contains(r#""cursor":"c""#))
        .respond_with(results(&[node("acme/app", 2, "2026-10-01T10:00:00Z", None)]))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider_with_token(&server);
    let involved = unit(&provider, &query(PullRequestScope::Visible), "mine:involved:open");

    let rows = answer(&provider, UnitRequest::full(involved)).await.expect("both pages");
    assert_eq!(numbers(&rows.rows), [1, 2]);
}

/// A search in Open reads its small first page, then pages on at full size only while the host
/// names more.
#[tokio::test]
async fn a_repository_role_search_pages_on_from_its_small_first_page() {
    let server = MockServer::start().await;
    graphql(r#""q":"is:pr is:open review-requested:@me repo:acme/app sort:updated""#)
        .and(body_string_contains(r#""first":20"#))
        .respond_with(ok_json(json!({ "data": { "search": { "issueCount": 25,
            "pageInfo": { "hasNextPage": true, "endCursor": "20" },
            "nodes": (1..=20).map(|number| node("acme/app", number, "2026-10-01T10:00:00Z", None)).collect::<Vec<_>>() } } })))
        .expect(2)
        .mount(&server)
        .await;
    graphql(r#""q":"is:pr is:open review-requested:@me repo:acme/app sort:updated""#)
        .and(body_string_contains(r#""first":100"#))
        .respond_with(ok_json(json!({ "data": { "search": { "issueCount": 25,
            "pageInfo": { "hasNextPage": false, "endCursor": "25" },
            "nodes": (21..=25).map(|number| node("acme/app", number, "2026-10-01T10:00:00Z", None)).collect::<Vec<_>>() } } })))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider_with_token(&server);
    let review = in_repository("acme/app", PullRequestScope::ReviewRequested);
    let role = PullRequestScope::ReviewRequested.name();
    let unit = unit(&provider, &review, &format!("repo:acme/app:{role}:open"));

    let rows = answer(&provider, UnitRequest::full(unit)).await.expect("the rows");
    assert_eq!(numbers(&rows.rows), (1..=25).collect::<Vec<_>>());
    assert_eq!(rows.truncated, None);
}
