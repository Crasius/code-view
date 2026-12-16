//! Assignees, GitBucket's reviewers: read through the API in rows and detail, added and removed
//! through the sidebar form of its pull request page with the password's session (`assignees.rs`).
//! The pull request answer is recorded from GitBucket 4.48.0 with `dave` assigned.

use review_core::listing::{ListAsk, UnitRequest};
use review_core::{Provider, ProviderError, PullRequestScope, ReviewVote, StateFilter};
use serde_json::{Value, json};
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

use crate::support::{self, REPO};

const PASSWORD: &str = "s3cret pass";
const SESSION: &str = "JSESSIONID=node0web.node0";

fn assigned() -> Value {
    support::fixture("web/pull_api_assigned_4.48.0")
}

/// GitBucket 4.48.0's sign-in, answering with [`SESSION`].
async fn sign_in(server: &MockServer) {
    Mock::given(method("GET"))
        .and(path("/gitbucket/signin"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw(support::page("signin_4.48.0"), "text/html;charset=utf-8"),
        )
        .mount(server)
        .await;
    Mock::given(method("POST"))
        .and(path("/gitbucket/signin"))
        .respond_with(
            ResponseTemplate::new(302)
                .insert_header("Location", format!("{}/gitbucket/", server.uri()))
                .insert_header("Set-Cookie", format!("{SESSION}; Path=/gitbucket; HttpOnly")),
        )
        .mount(server)
        .await;
}

async fn account(server: &MockServer, id: u64, login: &str) {
    let mut user = support::fixture("user");
    user["id"] = id.into();
    user["login"] = login.into();
    support::api("GET", &format!("/users/{login}"))
        .respond_with(support::ok_json(user))
        .mount(server)
        .await;
}

fn form_path(action: &str) -> String {
    format!("/gitbucket/{REPO}/issues/1/assignee/{action}")
}

/// The logins posted to the sidebar form `action`.
async fn posted(server: &MockServer, action: &str) -> Vec<String> {
    let all: Vec<Request> = server.received_requests().await.expect("recorded");
    all.iter()
        .filter(|request| {
            request.method.as_str() == "POST" && request.url.path() == form_path(action)
        })
        .map(|request| {
            assert_eq!(
                request.headers.get("cookie").and_then(|value| value.to_str().ok()),
                Some(SESSION),
                "the form goes with the session"
            );
            let body = String::from_utf8_lossy(&request.body).into_owned();
            let value = body.strip_prefix("assigneeUserName=").expect("the form's one field");
            urlencoding::decode(value).expect("utf-8").into_owned()
        })
        .collect()
}

/// Rows and detail name every assignee as a reviewer without a vote, with or without a password.
#[tokio::test]
async fn assignees_are_reviewers_of_rows_and_detail() {
    let (server, provider) = support::start().await;
    support::rest("GET", "/pulls/1")
        .respond_with(support::ok_json(assigned()))
        .mount(&server)
        .await;
    support::rest("GET", "/pulls")
        .respond_with(support::ok_json(json!([assigned()])))
        .mount(&server)
        .await;
    assert!(!provider.capabilities().reviewers, "no password: read only");

    let detail = provider.pull_request(REPO, 1).await.expect("detail");
    let ask = ListAsk {
        scope: PullRequestScope::Repository,
        state: StateFilter::Open,
        repository: Some(REPO.to_owned()),
        repositories: Vec::new(),
        reviewed_by: None,
    };
    let requests: Vec<UnitRequest> =
        provider.list_units(&ask).units.into_iter().map(UnitRequest::full).collect();
    let answers = provider.load_units(&requests).await;
    let row = answers[0].outcome.as_ref().expect("the unit answers").rows[0].clone();
    for reviewers in [&detail.summary.reviewers, &row.reviewers] {
        let [dave] = reviewers.as_slice() else { panic!("one assignee: {reviewers:?}") };
        assert_eq!(dave.identity.login.as_deref(), Some("dave"));
        assert_eq!(dave.identity.id, "6");
        assert_eq!((dave.vote, dave.is_required, dave.is_group), (ReviewVote::None, false, false));
    }
}

/// With the password the sidebar's form assigns and unassigns by login: an account GitBucket does
/// not know, someone assigned already and someone not assigned send no form, since GitBucket's form
/// would store the unknown login, answer 500 to the second assignment and 200 to anything else.
#[tokio::test]
async fn assignees_are_added_and_removed_through_the_page() {
    let server = MockServer::start().await;
    support::user(&server).await;
    sign_in(&server).await;
    support::rest("GET", "/pulls/1")
        .respond_with(support::ok_json(assigned()))
        .mount(&server)
        .await;
    account(&server, 6, "dave").await;
    account(&server, 7, "carol").await;
    support::api("GET", "/users/ghost")
        .respond_with(ResponseTemplate::new(404).set_body_json(json!({"message": "Not Found"})))
        .mount(&server)
        .await;
    for action in ["new", "delete"] {
        Mock::given(method("POST"))
            .and(path(form_path(action)))
            .and(header("cookie", SESSION))
            .respond_with(ResponseTemplate::new(200).set_body_raw("", "text/html;charset=utf-8"))
            .mount(&server)
            .await;
    }
    let provider = support::with_password(&server, Some(PASSWORD));
    assert!(provider.capabilities().reviewers);

    provider.add_reviewer(REPO, 1, " @carol ").await.expect("assigned");
    provider.add_reviewer(REPO, 1, "dave").await.expect("assigned already");
    let unknown = provider.add_reviewer(REPO, 1, "ghost").await.expect_err("unknown");
    assert!(unknown.to_string().contains("no user 'ghost'"), "{unknown}");
    provider.remove_reviewer(REPO, 1, "6").await.expect("unassigned");
    provider.remove_reviewer(REPO, 1, "99").await.expect("not assigned: nothing to do");

    assert_eq!(posted(&server, "new").await, ["carol"]);
    assert_eq!(posted(&server, "delete").await, ["dave"]);
}

/// A reader's form is refused with 401 even after a fresh sign-in: that is the repository's
/// refusal, not the password's.
#[tokio::test]
async fn a_reader_is_refused_by_the_repository() {
    let server = MockServer::start().await;
    support::user(&server).await;
    sign_in(&server).await;
    support::rest("GET", "/pulls/1")
        .respond_with(support::ok_json(assigned()))
        .mount(&server)
        .await;
    account(&server, 7, "carol").await;
    Mock::given(method("POST"))
        .and(path(form_path("new")))
        .respond_with(ResponseTemplate::new(401).set_body_raw("", "text/html;charset=utf-8"))
        .mount(&server)
        .await;
    let provider = support::with_password(&server, Some(PASSWORD));

    let refused = provider.add_reviewer(REPO, 1, "carol").await.expect_err("refused");
    assert_eq!(refused.status(), Some(403), "{refused}");
    assert!(refused.to_string().contains("only those who may write"), "{refused}");
}

/// Without the password nothing is asked: the form needs a session.
#[tokio::test]
async fn without_a_password_nothing_is_sent() {
    let (server, provider) = support::start().await;
    let refused = provider.add_reviewer(REPO, 1, "carol").await.expect_err("needs the password");
    assert!(matches!(refused, ProviderError::Unsupported(_)), "{refused}");
    let removed = provider.remove_reviewer(REPO, 1, "6").await.expect_err("needs the password");
    assert!(matches!(removed, ProviderError::Unsupported(_)), "{removed}");
    assert!(server.received_requests().await.expect("recorded").is_empty());
}
