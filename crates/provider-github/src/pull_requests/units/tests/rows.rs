//! What a row carries and what it costs: a repository unit asks no status, a slim row names no
//! reviewer and forgets the statuses a full search kept, the reach says when it cannot list the
//! organizations, and the cases of the old overview tests, restored as loads.

use review_core::listing::{ListAsk, UnitRequest};
use review_core::{CheckState, Provider, PullRequestScope, ReviewVote};
use serde_json::{Value, json};
use wiremock::matchers::{body_string_contains, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::{
    CLI_TOKEN, TOKEN, answer, fixture, graphql, graphql_as, in_repository, list,
    mount_organization, mount_user, node, numbers, ok_json, provider, provider_with_token, query,
    results, unit,
};

/// Regression (entries 10 and 22 of the second review): every load of a repository unit asked its
/// rows' statuses, also off screen and when every page answered 304. A starred repository's unit
/// answers its REST rows alone, twice, the second time from 304s.
#[tokio::test]
async fn a_favorite_repository_unit_asks_no_status_also_on_a_304() {
    let server = MockServer::start().await;
    let rows: Vec<Value> = (1..=30)
        .map(|number| {
            let mut row = fixture("pull_request");
            row["number"] = json!(number);
            row
        })
        .collect();
    let pulls = || Mock::given(method("GET")).and(path("/api/v3/repos/contoso/app/pulls"));
    pulls()
        .and(header("if-none-match", "\"p1\""))
        .respond_with(ResponseTemplate::new(304).insert_header("etag", "\"p1\""))
        .with_priority(1)
        .expect(1)
        .mount(&server)
        .await;
    pulls()
        .respond_with(ok_json(Value::Array(rows)).insert_header("etag", "\"p1\""))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/graphql"))
        .respond_with(ok_json(json!({ "data": { "repository": {} } })))
        .expect(0)
        .mount(&server)
        .await;
    let provider = provider_with_token(&server);
    let starred = ListAsk {
        repositories: vec!["contoso/app".to_owned()],
        ..query(PullRequestScope::Visible)
    };

    for load in 0..2 {
        let rows = list(&provider, &starred).await.expect("the starred repository");
        assert_eq!(rows.len(), 30, "load {load}");
    }
}

/// Regression (entry 16 of the second review): a slim owner row named the requested reviewers
/// only, and replaced the votes a full row of the same pull request brought. It names none, which
/// the list store reads as "not reported".
#[tokio::test]
async fn a_slim_owner_row_names_no_reviewer() {
    let server = MockServer::start().await;
    mount_organization(&server, "acme").await;
    let mut asked = node("acme/app", 7, "2026-10-01T10:00:00Z", None);
    asked["reviewRequests"] = json!({ "nodes": [{ "requestedReviewer": {
        "__typename": "User", "login": "bob", "databaseId": 2 } }] });
    graphql(r#""q":"is:pr is:open org:acme sort:updated""#)
        .respond_with(results(&[asked]))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &["acme"], Some(TOKEN));
    let acme = unit(&provider, &query(PullRequestScope::Visible), "owner:acme:open");

    let rows = answer(&provider, UnitRequest::full(acme)).await.expect("acme").rows;
    assert_eq!(numbers(&rows), [7]);
    assert!(rows[0].reviewers.is_empty(), "{:?}", rows[0].reviewers);
}

/// Regression (entry 17 of the second review): a row that left a full-node search but stayed in a
/// slim owner search kept answering its checks from what the full search saw. Once the full search
/// no longer lists it, the slim search drops it, and the row's statuses are asked again. While a
/// full search lists it, its kept status stays, whichever search answered last.
#[tokio::test]
async fn a_slim_search_forgets_what_no_full_search_lists_any_more() {
    let server = MockServer::start().await;
    mount_organization(&server, "acme").await;
    let mut pending = node("acme/app", 9, "2026-10-01T10:00:00Z", Some("PENDING"));
    pending["reviewDecision"] = json!("REVIEW_REQUIRED");
    let review = r#""q":"is:pr is:open review-requested:@me org:acme sort:updated""#;
    graphql(review)
        .respond_with(results(&[pending.clone()]))
        .up_to_n_times(1)
        .with_priority(1)
        .expect(1)
        .mount(&server)
        .await;
    graphql(review).respond_with(results(&[])).expect(1).mount(&server).await;
    graphql(r#""q":"is:pr is:open org:acme sort:updated""#)
        .respond_with(results(&[pending]))
        .expect(2)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/graphql"))
        .and(body_string_contains("pr9: pullRequest(number: 9)"))
        .respond_with(ok_json(json!({ "data": { "repository": { "pr9": {
            "number": 9, "reviewDecision": "APPROVED",
            "commits": { "nodes": [{ "commit": { "statusCheckRollup": { "state": "SUCCESS" } } }] }
        } } } })))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &["acme"], Some(TOKEN));
    let review =
        unit(&provider, &query(PullRequestScope::ReviewRequested), "mine:review:acme:open");
    let acme = unit(&provider, &query(PullRequestScope::Visible), "owner:acme:open");
    let status =
        async || provider.row_statuses("acme/app", &[9]).await.expect("a status")[0].1.reported;

    answer(&provider, UnitRequest::full(review.clone())).await.expect("the full search");
    answer(&provider, UnitRequest::full(acme.clone())).await.expect("the slim search");
    assert_eq!(status().await, Some(CheckState::Pending), "kept: the full search lists it");
    answer(&provider, UnitRequest::full(review)).await.expect("the request is gone");
    answer(&provider, UnitRequest::full(acme)).await.expect("the slim search");
    assert_eq!(status().await, Some(CheckState::Passed), "asked again");
}

/// Regression (entry 1 of the second review): a token that may not list its organizations (403)
/// made the reach list the own account alone and say nothing. It says why, with the token page.
#[tokio::test]
async fn a_token_without_read_org_says_why_its_organizations_are_missing() {
    let server = MockServer::start().await;
    mount_user(&server).await;
    Mock::given(method("GET"))
        .and(path("/api/v3/user/orgs"))
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({ "message": "Forbidden" })))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider_with_token(&server);
    let reach = unit(&provider, &query(PullRequestScope::Visible), "reach:open");

    let found = answer(&provider, UnitRequest::full(reach)).await.expect("the reach");
    assert_eq!(super::ids(&found.found), ["owner:mona:open"]);
    let problem = found.access.expect("the organizations are unknown");
    assert!(problem.title.contains("read:org"), "{}", problem.title);
    assert_eq!(problem.actions[0].url, format!("{}/settings/tokens", server.uri()));
}

/// A fine-grained token gets an empty list of organizations whatever it can see: the reach says
/// so and names the way out, the connection's owners.
#[tokio::test]
async fn a_fine_grained_token_says_it_cannot_list_organizations() {
    let server = MockServer::start().await;
    let token = "github_pat_test";
    Mock::given(method("GET"))
        .and(path("/api/v3/user"))
        .respond_with(ok_json(json!({ "id": 1, "login": "mona" })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v3/user/orgs"))
        .respond_with(ok_json(json!([])))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &[], Some(token));
    let reach = unit(&provider, &query(PullRequestScope::Visible), "reach:open");

    let found = answer(&provider, UnitRequest::full(reach)).await.expect("the reach");
    let problem = found.access.expect("the organizations are unknown");
    assert!(problem.title.contains("fine-grained"), "{}", problem.title);
    assert!(problem.fix.contains("owners"), "{}", problem.fix);
}

/// Restored (entry 23 of the second review): "Created by me" before the login is known asks
/// `author:@me`, across the host and inside a repository.
#[tokio::test]
async fn created_by_me_before_the_login_is_known_searches_author_me() {
    let server = MockServer::start().await;
    graphql(r#""q":"is:pr is:open author:@me sort:updated""#)
        .respond_with(results(&[node("acme/app", 5, "2026-10-01T10:00:00Z", None)]))
        .expect(1)
        .mount(&server)
        .await;
    graphql(r#""q":"is:pr is:open author:@me repo:contoso/app sort:updated""#)
        .respond_with(results(&[node("contoso/app", 6, "2026-10-01T10:00:00Z", None)]))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider_with_token(&server);
    let created = unit(&provider, &query(PullRequestScope::CreatedByMe), "mine:created:open");
    let rows = answer(&provider, UnitRequest::full(created)).await.expect("across the host");
    assert_eq!(numbers(&rows.rows), [5]);
    let role = PullRequestScope::CreatedByMe.name();
    let in_app = in_repository("contoso/app", PullRequestScope::CreatedByMe);
    let inside = unit(&provider, &in_app, &format!("repo:contoso/app:{role}:open"));
    let rows = answer(&provider, UnitRequest::full(inside)).await.expect("inside the repository");
    assert_eq!(numbers(&rows.rows), [6]);
}

/// Restored (entry 23 of the second review): a role search keeps its rows beside a node single
/// sign-on hid, says what hid it once, and maps a colleague's draft with its author.
#[tokio::test]
async fn a_role_search_keeps_its_rows_beside_an_sso_hidden_node() {
    let server = MockServer::start().await;
    let mut draft = node("acme/app", 31, "2026-10-01T10:00:00Z", None);
    draft["isDraft"] = json!(true);
    draft["author"] = json!({ "login": "colleague", "databaseId": 4 });
    graphql_as(CLI_TOKEN, super::INVOLVED)
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("x-github-sso", "partial-results; organizations=4242")
                .set_body_json(json!({
                    "data": { "search": { "pageInfo": { "hasNextPage": false, "endCursor": null },
                        "nodes": [draft, null] } },
                    "errors": [{ "type": "FORBIDDEN", "path": ["search", "nodes", 1],
                        "message": "Resource protected by organization SAML enforcement. You must grant your OAuth token access to this organization." }]
                })),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v3/organizations/4242"))
        .respond_with(ok_json(json!({ "login": "secure-corp", "id": 4242 })))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &[], Some(CLI_TOKEN));
    let involved = unit(&provider, &query(PullRequestScope::Visible), "mine:involved:open");

    let rows = answer(&provider, UnitRequest::full(involved)).await.expect("the rows");
    assert_eq!(numbers(&rows.rows), [31]);
    assert!(rows.rows[0].is_draft);
    assert_eq!(rows.rows[0].author.login.as_deref(), Some("colleague"));
    assert_eq!(rows.access.expect("what hid the null node").actions.len(), 1);
    let votes: Vec<ReviewVote> =
        rows.rows[0].reviewers.iter().map(|reviewer| reviewer.vote).collect();
    assert!(votes.is_empty(), "nobody was asked");
}
