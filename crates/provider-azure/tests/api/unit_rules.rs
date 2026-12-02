//! The walk rules of the list units (module doc of `pull_requests/units.rs`, Walks): a role unit
//! reads one page outside Open and walks in Open, a walk keeps each pull request once and sorts
//! its rows, and a page that brings nothing new ends the walk with a cut.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};

use review_core::listing::Truncated;
use review_core::{PullRequestScope, StateFilter};
use serde_json::Value;
use wiremock::matchers::{path, query_param};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

use crate::overview::{
    ME, Paged, ids, load, load_one, mount_me, organization_listing, page, pull_request, query,
    received,
};
use crate::support::{TOKEN, provider};

const LIST: &str = "/north/_apis/git/pullrequests";

/// Regression (C8): a role unit walked up to eleven requests in every state on every refresh.
/// Outside Open it reads one page and says it is cut when the page is full; in Open it walks to
/// the short page.
#[tokio::test]
async fn a_role_unit_outside_open_reads_one_page() {
    for (state, status) in [
        (StateFilter::Merged, "completed"),
        (StateFilter::Closed, "abandoned"),
        (StateFilter::All, "all"),
    ] {
        let server = MockServer::start().await;
        mount_me(&server, "north").await;
        Mock::given(path(LIST))
            .and(query_param("searchCriteria.status", status))
            .and(query_param("searchCriteria.creatorId", ME))
            .respond_with(Paged { project: "Web", rows: 450 })
            .mount(&server)
            .await;
        let provider = provider(&server, &["north"], Some(TOKEN));

        let ask = review_core::listing::ListAsk { state, ..query(PullRequestScope::CreatedByMe) };
        let answers = load(&provider, &ask).await;
        let rows = answers[0].outcome.as_ref().expect("the role unit answers");
        assert_eq!(rows.rows.len(), 100, "{state:?}");
        assert_eq!(rows.truncated, Some(Truncated { shown: 100, total: None }), "{state:?}");
        assert_eq!(received(&server, LIST).await, 1, "{state:?}: one request");
    }

    let server = MockServer::start().await;
    mount_me(&server, "north").await;
    organization_listing("north")
        .and(query_param("searchCriteria.creatorId", ME))
        .respond_with(Paged { project: "Web", rows: 250 })
        .mount(&server)
        .await;
    let provider = provider(&server, &["north"], Some(TOKEN));
    let answers = load(&provider, &query(PullRequestScope::CreatedByMe)).await;
    let rows = answers[0].outcome.as_ref().expect("the role unit answers");
    assert_eq!((rows.rows.len(), rows.truncated), (250, None), "Open walks to the short page");
    assert_eq!(received(&server, LIST).await, 4, "three pages and the first again");
}

/// A list's pull requests newest first, and one more created once the walk asked past its first
/// page: the second page starts one row further back, so its first row repeats the first page's
/// last.
struct Shifting {
    walked: AtomicBool,
}

impl Respond for Shifting {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let is_later = request.url.query_pairs().any(|(key, value)| key == "$skip" && value != "0");
        if is_later {
            self.walked.store(true, Ordering::SeqCst);
        }
        let rows = if self.walked.load(Ordering::SeqCst) { 1_051 } else { 1_050 };
        Paged { project: "Web", rows }.respond(request)
    }
}

/// A walk while a pull request is created keeps each pull request once, newest created first, and
/// its cut counts the rows it shows (C17: the sort is pinned by the first and the last row).
#[tokio::test]
async fn a_walk_keeps_each_pull_request_once() {
    let server = MockServer::start().await;
    organization_listing("north")
        .respond_with(Shifting { walked: AtomicBool::new(false) })
        .expect(12)
        .mount(&server)
        .await;
    let provider = provider(&server, &["north"], None);

    let answers = load(&provider, &query(PullRequestScope::Visible)).await;
    assert_eq!(ids(&answers), ["org:north:all:open", "org:north:deep:open"]);
    let deep = answers[1].outcome.as_ref().expect("the deep unit answers");
    let unique: HashSet<u64> = deep.rows.iter().map(|row| row.number).collect();
    assert_eq!(unique.len(), deep.rows.len(), "each pull request once");
    // Ten pages of 100, the second one's first row a repeat (951), then the first page again
    // with the new one (1051): 1051 down to 52.
    assert_eq!(deep.rows.len(), 1_000);
    assert_eq!(deep.rows.first().map(|row| row.number), Some(1_051));
    assert_eq!(deep.rows.last().map(|row| row.number), Some(52));
    assert_eq!(deep.truncated, Some(Truncated { shown: 1_000, total: None }));
}

/// A host that answers oldest first: the rows are still shown newest created first.
#[tokio::test]
async fn a_page_out_of_order_is_sorted() {
    let server = MockServer::start().await;
    let rows: Vec<Value> =
        [3, 9, 1, 7].iter().map(|id| pull_request("Web", *id, "a", "b")).collect();
    organization_listing("north").respond_with(page(&rows)).mount(&server).await;
    let provider = provider(&server, &["north"], None);

    let answers = load(&provider, &query(PullRequestScope::Visible)).await;
    let rows = &answers[0].outcome.as_ref().expect("the page answers").rows;
    let numbers: Vec<u64> = rows.iter().map(|row| row.number).collect();
    assert_eq!(numbers, [9, 7, 3, 1]);
}

/// A host that ignores `$skip` answers the same page again: the walk stops after two requests
/// with its hundred rows and says it is cut, instead of asking ten pages of the same rows.
#[tokio::test]
async fn a_walk_whose_page_brings_no_new_row_stops_and_says_truncated() {
    let server = MockServer::start().await;
    let same: Vec<Value> = (1..=100).rev().map(|id| pull_request("Web", id, "a", "b")).collect();
    organization_listing("north").respond_with(page(&same)).mount(&server).await;
    let provider = provider(&server, &["north"], None);

    let deep = load_one(&provider, "org:north:deep:open").await;
    let answers = [deep];
    let rows = answers[0].outcome.as_ref().expect("the deep unit answers");
    assert_eq!(rows.rows.len(), 100);
    assert_eq!(rows.truncated, Some(Truncated { shown: 100, total: None }));
    assert_eq!(received(&server, LIST).await, 2);
}
