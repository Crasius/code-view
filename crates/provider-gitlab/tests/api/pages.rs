//! `Link`-header paging against a mock GitLab: the user's own merge requests follow the links to
//! the unit's row limit, a project or group unit reads one page, and a unit cut names the host's
//! `x-total`; on the label catalog (`GET /projects/:id/labels`) the next page is asked on the
//! configured host whatever host the link names, and a link whose path leaves the API root stops
//! the list with an error.

use review_core::listing::{ListAsk, Truncated};
use review_core::{Connection, Provider, ProviderError, PullRequestScope, StateFilter};
use serde_json::json;
use wiremock::matchers::{
    header, header_exists, method, path, query_param, query_param_is_missing,
};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::support::{self, TOKEN};

/// The overview's "Created by me" in `state` on a connection without groups: one `mine` unit.
fn created_by_me(state: StateFilter) -> ListAsk {
    ListAsk {
        scope: PullRequestScope::CreatedByMe,
        state,
        repository: None,
        repositories: Vec::new(),
        reviewed_by: None,
    }
}

/// The user's open unit follows `rel="next"` page after page up to its row limit (1,000, ours) and
/// stops there: the page the last one links is never asked, and the answer says it was cut. The
/// bug: every listing stopped after its first 100 rows.
#[tokio::test]
async fn pages_follow_the_link_header_to_the_row_limit() {
    let server = MockServer::start().await;
    support::mount_pages(&server, "/api/v4/merge_requests", "acme/cli", 10, true, None).await;

    let provider = support::provider(&server, Some(TOKEN));
    let answers = support::load(&provider, &created_by_me(StateFilter::Open)).await;

    let [answer] = answers.as_slice() else { panic!("one unit: {answers:?}") };
    let rows = answer.outcome.as_ref().expect("the user's rows");
    let numbers: Vec<u64> = rows.rows.iter().map(|row| row.number).collect();
    assert_eq!(numbers, (1..=1_000).collect::<Vec<_>>(), "every page in its order");
    assert_eq!(rows.truncated, Some(Truncated { shown: 1_000, total: None }));
}

/// How the group unit `acme` of a host with 250 rows was cut after its one page (100 rows, ours)
/// when the host names its total in `x-total`, or names none.
async fn group_cut(total: Option<u64>) -> Option<Truncated> {
    let server = MockServer::start().await;
    let route = "/api/v4/groups/acme/merge_requests";
    support::mount_pages(&server, route, "acme/cli", 1, true, total).await;
    // Anonymous: a public group's listing is the overview's only unit.
    let connection =
        Connection { organizations: vec!["acme".to_owned()], ..support::connection(&server, None) };
    let ask = ListAsk {
        scope: PullRequestScope::Visible,
        state: StateFilter::Open,
        repository: None,
        repositories: Vec::new(),
        reviewed_by: None,
    };

    let answers = support::load(&support::provider_on(connection), &ask).await;

    assert_eq!(answers.len(), 1, "one unit: {answers:?}");
    let answer = answers.into_iter().next().expect("the group's answer");
    answer.outcome.expect("the group's rows").truncated
}

/// Regression (the lead's live check of 2026-12-02): a group unit of a busy host paged to 300 rows
/// and read its first page once more before its rows showed. It asks once (the page its first one
/// links is never asked, `mount_pages`), lists 100 rows and says how many the host has in all.
/// The earlier bug: the total stayed unknown although the listing's first page named it.
#[tokio::test]
async fn a_busy_group_reads_one_page_and_names_the_hosts_total() {
    assert_eq!(group_cut(Some(250)).await, Some(Truncated { shown: 100, total: Some(250) }));
}

/// Without `x-total` (GitLab leaves it out above 10,000 rows) the total stays unknown; the unit
/// still says it was cut.
#[tokio::test]
async fn a_cut_unit_without_a_total_leaves_it_unknown() {
    assert_eq!(group_cut(None).await, Some(Truncated { shown: 100, total: None }));
}

/// Regression: the first page of a unit, which carries `x-total`, was read past the shared answer
/// cache, so every load asked it in full although it sent an `ETag`. It goes through the cache
/// now: the cache keeps the total with the answer, so a 304 still names it. A group unit reads its
/// one page per load; the second load's carries `If-None-Match` and gets a 304.
#[tokio::test]
async fn a_second_load_revalidates_the_first_page_and_keeps_the_total() {
    let server = MockServer::start().await;
    let route = "/api/v4/groups/acme/merge_requests";
    for number in 1..=2_u64 {
        let rows: Vec<serde_json::Value> = (1..=support::PAGE)
            .map(|row| support::merge_request("acme/cli", 7, (number - 1) * support::PAGE + row, 1))
            .collect();
        let next =
            format!("{}{route}?page={}&per_page={}", server.uri(), number + 1, support::PAGE);
        let answer = ResponseTemplate::new(200)
            .set_body_json(serde_json::Value::Array(rows))
            .insert_header("ETag", format!("W/\"p{number}\"").as_str())
            .insert_header("x-total", "5357")
            .insert_header("Link", format!("<{next}>; rel=\"next\"").as_str());
        let on_page = |mock: wiremock::MockBuilder| {
            if number == 1 {
                mock.and(query_param_is_missing("page"))
            } else {
                mock.and(query_param("page", number.to_string()))
            }
        };
        // An unchanged page answers its validator with 304, without a body or headers.
        on_page(Mock::given(method("GET")).and(path(route)))
            .and(header_exists("if-none-match"))
            .respond_with(ResponseTemplate::new(304))
            .with_priority(1)
            .mount(&server)
            .await;
        on_page(Mock::given(method("GET")).and(path(route)))
            .respond_with(answer)
            .with_priority(2)
            .mount(&server)
            .await;
    }
    // Anonymous: a public group's listing is the overview's only unit.
    let connection =
        Connection { organizations: vec!["acme".to_owned()], ..support::connection(&server, None) };
    let provider = support::provider_on(connection);
    let ask = ListAsk {
        scope: PullRequestScope::Visible,
        state: StateFilter::Open,
        repository: None,
        repositories: Vec::new(),
        reviewed_by: None,
    };

    for load in 1..=2 {
        let answers = support::load(&provider, &ask).await;
        let [answer] = answers.as_slice() else { panic!("one unit: {answers:?}") };
        let cut = answer.outcome.as_ref().expect("the group's rows").truncated;
        assert_eq!(cut, Some(Truncated { shown: 100, total: Some(5357) }), "load {load}");
    }

    let requests = server.received_requests().await.expect("recorded");
    let asked = |page: Option<&str>| -> Vec<bool> {
        requests
            .iter()
            .filter(|request| {
                let number = request.url.query_pairs().find(|(key, _)| key == "page");
                number.map(|(_, value)| value.into_owned()) == page.map(str::to_owned)
            })
            .map(|request| request.headers.contains_key("if-none-match"))
            .collect()
    };
    assert_eq!(asked(None), [false, true], "the first page, revalidated on the second load");
    assert_eq!(asked(Some("2")), Vec::<bool>::new(), "the page it links, never asked");
}

/// Answers a listing of 250 merge requests ordered by update, newest first, 100 per page: once
/// the first page went out, merge request 150 is updated and moves to the top, so the later pages
/// start one row later, as offset paging does.
struct MovesWhilePaged {
    route: String,
    moved: std::sync::atomic::AtomicBool,
}

impl wiremock::Respond for MovesWhilePaged {
    fn respond(&self, request: &wiremock::Request) -> ResponseTemplate {
        use std::sync::atomic::Ordering;
        const ROWS: u64 = 250;
        let number: u64 = request
            .url
            .query_pairs()
            .find(|(key, _)| key == "page")
            .and_then(|(_, value)| value.parse().ok())
            .unwrap_or(1);
        let order: Vec<u64> = if self.moved.load(Ordering::SeqCst) {
            std::iter::once(150).chain((1..=ROWS).filter(|iid| *iid != 150)).collect()
        } else {
            (1..=ROWS).collect()
        };
        if number == 1 {
            self.moved.store(true, Ordering::SeqCst);
        }
        let start = usize::try_from((number - 1) * support::PAGE).unwrap_or(usize::MAX);
        let rows: Vec<serde_json::Value> = order
            .iter()
            .skip(start)
            .take(100)
            .map(|iid| support::merge_request("acme/cli", 7, *iid, 1))
            .collect();
        let answer = ResponseTemplate::new(200).set_body_json(serde_json::Value::Array(rows));
        if number * support::PAGE < ROWS {
            let next = format!("{}?page={}&per_page={}", self.route, number + 1, support::PAGE);
            answer.insert_header("Link", format!("<{next}>; rel=\"next\"").as_str())
        } else {
            answer
        }
    }
}

/// Regression: a merge request updated while its unit paged moved onto the first page, which the
/// walk had read already, and the pages after it shifted by one: it was on no page read, the row
/// before it came twice, and the unit's whole answer left it out until the next load. A walk of
/// more than one page asks the first page once more and keeps every row once. Only the user's own
/// units walk more than one page.
#[tokio::test]
async fn a_merge_request_updated_while_its_unit_pages_stays_listed() {
    let server = MockServer::start().await;
    let route = "/api/v4/merge_requests";
    let host = MovesWhilePaged {
        route: format!("{}{route}", server.uri()),
        moved: std::sync::atomic::AtomicBool::new(false),
    };
    Mock::given(method("GET")).and(path(route)).respond_with(host).mount(&server).await;

    let provider = support::provider(&server, Some(TOKEN));
    let answers = support::load(&provider, &created_by_me(StateFilter::Open)).await;

    let [answer] = answers.as_slice() else { panic!("one unit: {answers:?}") };
    let rows = &answer.outcome.as_ref().expect("the user's rows").rows;
    let mut numbers: Vec<u64> = rows.iter().map(|row| row.number).collect();
    assert_eq!(numbers.first(), Some(&150), "the moved merge request leads: {numbers:?}");
    numbers.sort_unstable();
    assert_eq!(numbers, (1..=250).collect::<Vec<_>>(), "every merge request once");
}

/// Regression (the lead's live check of 2026-12-02: a very large public project showed its rows
/// after 21 s): a project unit paged to 300 open rows and read its first page once more. In every
/// state it takes the newest 100 (ours, one page): the page its first one links is never asked,
/// and the unit says it was cut, with the host's total. The earlier bug: a merged, closed or all
/// list paged to the open list's limit, up to ten pages before its first row.
#[tokio::test]
async fn a_busy_project_reads_one_page_in_every_state() {
    let server = MockServer::start().await;
    let route = "/api/v4/projects/acme%2Fcli/merge_requests";
    for state in ["opened", "merged", "closed", "all"] {
        let rows: Vec<serde_json::Value> =
            (1..=support::PAGE).map(|iid| support::merge_request("acme/cli", 7, iid, 1)).collect();
        let next = format!("{}{route}?page=2&per_page=100", server.uri());
        Mock::given(method("GET"))
            .and(path(route))
            .and(query_param("state", state))
            .and(query_param_is_missing("page"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::Value::Array(rows))
                    .insert_header("x-total", "250")
                    .insert_header("Link", format!("<{next}>; rel=\"next\"").as_str()),
            )
            .expect(1)
            .mount(&server)
            .await;
    }
    Mock::given(method("GET"))
        .and(path(route))
        .and(query_param("page", "2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .expect(0)
        .mount(&server)
        .await;
    let provider = support::provider(&server, Some(TOKEN));

    for state in [StateFilter::Open, StateFilter::Merged, StateFilter::Closed, StateFilter::All] {
        let ask = ListAsk {
            scope: PullRequestScope::Repository,
            state,
            repository: Some("acme/cli".to_owned()),
            repositories: Vec::new(),
            reviewed_by: None,
        };
        let answers = support::load(&provider, &ask).await;
        let [answer] = answers.as_slice() else { panic!("one unit: {answers:?}") };
        let rows = answer.outcome.as_ref().expect("the repository's rows");
        assert_eq!(rows.rows.len(), 100, "{state:?}");
        assert_eq!(rows.truncated, Some(Truncated { shown: 100, total: Some(250) }), "{state:?}");
    }
}

const REPO: &str = "group/app";
const LABELS: &str = "/api/v4/projects/group%2Fapp/labels";

fn page(name: &str, next: Option<&str>) -> ResponseTemplate {
    let answer = ResponseTemplate::new(200).set_body_json(json!([{ "name": name }]));
    match next {
        Some(link) => answer.insert_header("Link", format!("<{link}>; rel=\"next\"").as_str()),
        None => answer,
    }
}

async fn mount_page(server: &MockServer, number: Option<&str>, answer: ResponseTemplate) {
    let mock = Mock::given(method("GET")).and(path(LABELS)).and(header("PRIVATE-TOKEN", TOKEN));
    let mock = match number {
        Some(number) => mock.and(query_param("page", number)),
        None => mock.and(query_param_is_missing("page")),
    };
    mock.respond_with(answer).expect(1).mount(server).await;
}

/// The bug: a `Link` header naming another host took `PRIVATE-TOKEN` there.
#[tokio::test]
async fn page_links_never_take_the_token_to_another_host() {
    let server = MockServer::start().await;
    let elsewhere = MockServer::start().await;
    let second = format!("{}{LABELS}?page=2&per_page=100", elsewhere.uri());
    let third = format!("{}{LABELS}?page=3&per_page=100", server.uri());
    mount_page(&server, None, page("bug", Some(&second))).await;
    mount_page(&server, Some("2"), page("docs", Some(&third))).await;
    mount_page(&server, Some("3"), page("ui", None)).await;

    let labels =
        support::provider(&server, Some(TOKEN)).available_labels(REPO).await.expect("labels");

    let names: Vec<&str> = labels.iter().map(|label| label.name.as_str()).collect();
    assert_eq!(names, ["bug", "docs", "ui"]);
    assert!(
        elsewhere.received_requests().await.expect("recorded").is_empty(),
        "the host the link named got no request"
    );
}

#[tokio::test]
async fn a_page_link_outside_the_api_root_stops_the_list() {
    for link in ["/api/v4evil/x?page=2", "not a url"] {
        let server = MockServer::start().await;
        let next =
            if link.starts_with('/') { format!("{}{link}", server.uri()) } else { link.to_owned() };
        mount_page(&server, None, page("bug", Some(&next))).await;

        let error = support::provider(&server, Some(TOKEN))
            .available_labels(REPO)
            .await
            .expect_err("the link leaves the API root");

        assert!(
            matches!(&error, ProviderError::Decode(message) if message.contains("pagination link")),
            "{link}: {error:?}"
        );
        assert_eq!(server.received_requests().await.expect("recorded").len(), 1, "{link}");
    }
}
