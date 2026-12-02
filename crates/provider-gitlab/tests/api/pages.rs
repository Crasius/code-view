//! `Link`-header paging against a mock GitLab: a repository's merge requests follow the links
//! to the unit's row limit, and a unit cut there names the host's `x-total`; on the label catalog
//! (`GET /projects/:id/labels`) the next page is asked on the configured host whatever host the
//! link names, and a link whose path leaves the API root stops the list with an error.

use review_core::listing::{ListAsk, Truncated};
use review_core::{Connection, Provider, ProviderError, PullRequestScope, StateFilter};
use serde_json::json;
use wiremock::matchers::{header, method, path, query_param, query_param_is_missing};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::support::{self, TOKEN};

/// A repository's unit follows `rel="next"` page after page up to its row limit (1,000, ours) and
/// stops there: the page the last one links is never asked, and the answer says it was cut. The
/// bug: every listing stopped after its first 100 rows.
#[tokio::test]
async fn pages_follow_the_link_header_to_the_row_limit() {
    let server = MockServer::start().await;
    let route = "/api/v4/projects/acme%2Fcli/merge_requests";
    support::mount_pages(&server, route, "acme/cli", 10, true, None).await;
    let ask = ListAsk {
        scope: PullRequestScope::Repository,
        state: StateFilter::Open,
        repository: Some("acme/cli".to_owned()),
        repositories: Vec::new(),
        window: None,
    };

    let answers = support::load(&support::provider(&server, Some(TOKEN)), &ask).await;

    let [answer] = answers.as_slice() else { panic!("one unit: {answers:?}") };
    let rows = answer.outcome.as_ref().expect("the repository's rows");
    let numbers: Vec<u64> = rows.rows.iter().map(|row| row.number).collect();
    assert_eq!(numbers, (1..=1000).collect::<Vec<_>>(), "every page in its order");
    assert_eq!(rows.truncated, Some(Truncated { shown: 1000, total: None }));
}

/// How the group unit `acme` was cut at its row limit (300, ours) when its host names `total` rows
/// in `x-total`, or names none.
async fn group_cut(total: Option<u64>) -> Option<Truncated> {
    let server = MockServer::start().await;
    let route = "/api/v4/groups/acme/merge_requests";
    support::mount_pages(&server, route, "acme/cli", 3, true, total).await;
    let connection = Connection {
        organizations: vec!["acme".to_owned()],
        ..support::connection(&server, Some(TOKEN))
    };
    let ask = ListAsk {
        scope: PullRequestScope::Visible,
        state: StateFilter::Open,
        repository: None,
        repositories: Vec::new(),
        window: None,
    };

    let answers = support::load(&support::provider_on(connection), &ask).await;

    assert_eq!(answers.len(), 1, "one unit: {answers:?}");
    let answer = answers.into_iter().next().expect("the group's answer");
    answer.outcome.expect("the group's rows").truncated
}

/// A cut unit says how many rows the host has in all when the host says so. The bug: the total
/// stayed unknown although the listing's first page named it.
#[tokio::test]
async fn a_cut_unit_names_the_hosts_total() {
    assert_eq!(group_cut(Some(5357)).await, Some(Truncated { shown: 300, total: Some(5357) }));
}

/// Without `x-total` (GitLab leaves it out above 10,000 rows) the total stays unknown; the unit
/// still says it was cut.
#[tokio::test]
async fn a_cut_unit_without_a_total_leaves_it_unknown() {
    assert_eq!(group_cut(None).await, Some(Truncated { shown: 300, total: None }));
}

/// A second load of a cut unit names the total again. Its first page, which carries `x-total`, is
/// read past the shared answer cache (it keeps no header), so it is asked again in full without
/// `If-None-Match` although it sent an `ETag`; the pages after it are revalidated. This pins that
/// known cost: a cache that keeps the total turns the first assertion on the requests around.
#[tokio::test]
async fn a_second_load_keeps_the_total_and_revalidates_only_the_later_pages() {
    let server = MockServer::start().await;
    let route = "/api/v4/groups/acme/merge_requests";
    for number in 1..=4_u64 {
        let rows: Vec<serde_json::Value> = (1..=support::PAGE)
            .map(|row| support::merge_request("acme/cli", 7, (number - 1) * support::PAGE + row, 1))
            .collect();
        let next =
            format!("{}{route}?page={}&per_page={}", server.uri(), number + 1, support::PAGE);
        let answer = ResponseTemplate::new(200)
            .set_body_json(serde_json::Value::Array(rows))
            .insert_header("ETag", format!("\"p{number}\"").as_str())
            .insert_header("x-total", "5357")
            .insert_header("Link", format!("<{next}>; rel=\"next\"").as_str());
        let mock = Mock::given(method("GET")).and(path(route));
        let mock = if number == 1 {
            mock.and(query_param_is_missing("page"))
        } else {
            mock.and(query_param("page", number.to_string()))
        };
        mock.respond_with(answer).mount(&server).await;
    }
    let connection = Connection {
        organizations: vec!["acme".to_owned()],
        ..support::connection(&server, Some(TOKEN))
    };
    let provider = support::provider_on(connection);
    let ask = ListAsk {
        scope: PullRequestScope::Visible,
        state: StateFilter::Open,
        repository: None,
        repositories: Vec::new(),
        window: None,
    };

    for load in 1..=2 {
        let answers = support::load(&provider, &ask).await;
        let [answer] = answers.as_slice() else { panic!("one unit: {answers:?}") };
        let cut = answer.outcome.as_ref().expect("the group's rows").truncated;
        assert_eq!(cut, Some(Truncated { shown: 300, total: Some(5357) }), "load {load}");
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
    assert_eq!(asked(None), [false, false], "the first page, read in full on both loads");
    assert_eq!(asked(Some("2")), [false, true], "the second page, revalidated on the second load");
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
