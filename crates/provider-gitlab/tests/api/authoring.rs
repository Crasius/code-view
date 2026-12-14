//! Opening and editing merge requests and the branch listing against a mock GitLab REST API v4,
//! matched on the attributes docs.gitlab.com documents (Branches API, Merge requests API).

use review_core::{NewPullRequest, Provider, ProviderError, PullRequestEdit};
use serde_json::{Value, json};
use wiremock::matchers::{body_json, header, method, path, query_param, query_param_is_missing};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::support::{self, PROJECT, REPO, TOKEN};

const MR: &str = "/api/v4/projects/group%2Fsub%2Fproject/merge_requests/7";

fn fixture(text: &str) -> Value {
    serde_json::from_str(text).expect("fixture")
}

fn new_merge_request(is_draft: bool) -> NewPullRequest {
    NewPullRequest {
        source_branch: "feature".to_owned(),
        target_branch: "main".to_owned(),
        title: "Add the parser".to_owned(),
        description: "Parses *everything*.".to_owned(),
        is_draft,
    }
}

#[tokio::test]
async fn branches_ask_gitlab_to_sort_and_search_and_map_the_default() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(format!("{PROJECT}/repository/branches")))
        .and(query_param("per_page", "100"))
        .and(query_param("sort", "updated_desc"))
        .and(query_param("search", "par"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(fixture(include_str!("../fixtures/branches.json"))),
        )
        .expect(1)
        .mount(&server)
        .await;

    let branches =
        support::provider(&server, None).branches(REPO, Some(" par ")).await.expect("branches");
    let names: Vec<&str> = branches.iter().map(|branch| branch.name.as_str()).collect();
    assert_eq!(names, ["feature/parser", "main"]);
    assert!(!branches[0].is_default && branches[1].is_default);
    assert_eq!(branches[0].committed_at, Some(time::macros::datetime!(2026-12-10 14:30:00 UTC)));
}

#[tokio::test]
async fn branches_without_search_send_no_search() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(format!("{PROJECT}/repository/branches")))
        .and(query_param_is_missing("search"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(fixture(include_str!("../fixtures/branches.json"))),
        )
        .expect(1)
        .mount(&server)
        .await;

    let branches = support::provider(&server, None).branches(REPO, None).await.expect("branches");
    assert_eq!(branches.len(), 2);
}

#[tokio::test]
async fn create_posts_the_documented_body_with_a_draft_title_and_returns_the_iid() {
    let server = MockServer::start().await;
    for title in ["Add the parser", "Draft: Add the parser"] {
        Mock::given(method("POST"))
            .and(path(format!("{PROJECT}/merge_requests")))
            .and(header("PRIVATE-TOKEN", TOKEN))
            .and(body_json(json!({
                "source_branch": "feature", "target_branch": "main", "title": title,
                "description": "Parses *everything*."
            })))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({ "id": 901, "iid": 12 })))
            .expect(1)
            .mount(&server)
            .await;
    }

    let provider = support::provider(&server, Some(TOKEN));
    for is_draft in [false, true] {
        let iid = provider
            .create_pull_request(REPO, &new_merge_request(is_draft))
            .await
            .expect("created");
        assert_eq!(iid, 12);
    }
}

#[tokio::test]
async fn create_says_when_a_merge_request_already_exists() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(format!("{PROJECT}/merge_requests")))
        .respond_with(
            ResponseTemplate::new(409)
                .set_body_json(fixture(include_str!("../fixtures/merge_request_exists.json"))),
        )
        .expect(1)
        .mount(&server)
        .await;

    let error = support::provider(&server, Some(TOKEN))
        .create_pull_request(REPO, &new_merge_request(false))
        .await
        .unwrap_err();
    let ProviderError::Local(message) = error else { panic!("a local message: {error:?}") };
    assert_eq!(
        message,
        "GitLab did not open the merge request: Another open merge request already exists for this source branch: !7."
    );
}

/// The app shows a draft's title without `Draft:`; an edit of it keeps the merge request a draft.
#[tokio::test]
async fn editing_a_draft_title_keeps_the_draft_prefix() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(MR))
        .and(header("PRIVATE-TOKEN", TOKEN))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(fixture(include_str!("../fixtures/merge_request_draft.json"))),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("PUT"))
        .and(path(MR))
        .and(header("PRIVATE-TOKEN", TOKEN))
        .and(body_json(json!({ "title": "Draft: New title" })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .expect(1)
        .mount(&server)
        .await;

    let edit =
        PullRequestEdit { title: Some("New title".to_owned()), ..PullRequestEdit::default() };
    support::provider(&server, Some(TOKEN)).edit_pull_request(REPO, 7, &edit).await.expect("edit");
}

#[tokio::test]
async fn edit_without_a_title_puts_only_the_changed_parts() {
    let server = MockServer::start().await;
    Mock::given(method("PUT"))
        .and(path(MR))
        .and(header("PRIVATE-TOKEN", TOKEN))
        .and(body_json(json!({ "description": "New *body*", "target_branch": "release" })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .expect(1)
        .mount(&server)
        .await;

    let edit = PullRequestEdit {
        description: Some("New *body*".to_owned()),
        target_branch: Some("release".to_owned()),
        ..PullRequestEdit::default()
    };
    support::provider(&server, Some(TOKEN)).edit_pull_request(REPO, 7, &edit).await.expect("edit");
    let requests = server.received_requests().await.expect("recorded");
    assert_eq!(requests.len(), 1, "no read without a title change");
}

#[tokio::test]
async fn an_empty_edit_sends_nothing() {
    let server = MockServer::start().await;
    support::provider(&server, Some(TOKEN))
        .edit_pull_request(REPO, 7, &PullRequestEdit::default())
        .await
        .expect("nothing");
    assert!(server.received_requests().await.expect("recorded").is_empty());
}
