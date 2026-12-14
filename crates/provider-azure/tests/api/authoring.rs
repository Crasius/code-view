//! Opening and editing pull requests and the branch listing against a mocked Azure DevOps REST
//! API (7.1): `Pull Requests - Create`/`Update`, `Stats - List` and `Repositories - Get`.

use review_core::{NewPullRequest, Provider, ProviderError, PullRequestEdit};
use serde_json::{Value, json};
use wiremock::matchers::{body_json, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::support::{COLLECTION, PR, REPO, TOKEN, api, ok, pr_path, provider, pull_request};

const REPOSITORY: &str = "/coll/My%20Project/_apis/git/repositories/web";

fn fixture(text: &str) -> Value {
    serde_json::from_str(text).expect("fixture")
}

fn new_pull_request(is_draft: bool) -> NewPullRequest {
    NewPullRequest {
        source_branch: "feature".to_owned(),
        target_branch: "main".to_owned(),
        title: "Add the parser".to_owned(),
        description: "Parses *everything*.".to_owned(),
        is_draft,
    }
}

/// `Stats - List` and the repository's `defaultBranch`, without a token: public projects read.
async fn mount_branches(server: &MockServer) {
    Mock::given(method("GET"))
        .and(path(format!("{REPOSITORY}/stats/branches")))
        .and(query_param("api-version", "7.1"))
        .respond_with(ok(fixture(include_str!("../fixtures/branch_stats.json"))))
        .expect(1)
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path(REPOSITORY))
        .and(query_param("api-version", "7.1"))
        .respond_with(ok(json!({
            "id": "278d5cd2", "name": "web", "project": { "id": "p1", "name": "My Project" },
            "defaultBranch": "refs/heads/main"
        })))
        .expect(1)
        .mount(server)
        .await;
}

#[tokio::test]
async fn branches_sort_by_commit_date_and_mark_the_default() {
    let server = MockServer::start().await;
    mount_branches(&server).await;

    let branches = provider(&server, &[COLLECTION], None).branches(REPO, None).await.unwrap();
    let names: Vec<&str> = branches.iter().map(|branch| branch.name.as_str()).collect();
    assert_eq!(names, ["npaulk/parser", "main", "develop"]);
    let defaults: Vec<bool> = branches.iter().map(|branch| branch.is_default).collect();
    assert_eq!(defaults, [false, true, false]);
    assert_eq!(branches[1].committed_at, Some(time::macros::datetime!(2026-12-01 18:10:55 UTC)));
}

#[tokio::test]
async fn branches_filter_by_name_ignoring_case() {
    let server = MockServer::start().await;
    mount_branches(&server).await;

    let branches =
        provider(&server, &[COLLECTION], None).branches(REPO, Some(" PARS ")).await.unwrap();
    let names: Vec<&str> = branches.iter().map(|branch| branch.name.as_str()).collect();
    assert_eq!(names, ["npaulk/parser"]);
}

#[tokio::test]
async fn create_posts_refs_and_the_draft_flag_and_returns_the_id() {
    let server = MockServer::start().await;
    for is_draft in [false, true] {
        api("POST", &format!("{REPOSITORY}/pullrequests"))
            .and(body_json(json!({
                "sourceRefName": "refs/heads/feature", "targetRefName": "refs/heads/main",
                "title": "Add the parser", "description": "Parses *everything*.", "isDraft": is_draft
            })))
            .respond_with(
                ResponseTemplate::new(201)
                    .set_body_json(pull_request(&json!({ "pullRequestId": 22 }))),
            )
            .expect(1)
            .mount(&server)
            .await;
    }

    let provider = provider(&server, &[COLLECTION], Some(TOKEN));
    for is_draft in [false, true] {
        let id = provider.create_pull_request(REPO, &new_pull_request(is_draft)).await.unwrap();
        assert_eq!(id, 22);
    }
}

#[tokio::test]
async fn create_says_when_the_pull_request_already_exists() {
    let server = MockServer::start().await;
    api("POST", &format!("{REPOSITORY}/pullrequests"))
        .respond_with(
            ResponseTemplate::new(409)
                .set_body_json(fixture(include_str!("../fixtures/pull_request_exists.json"))),
        )
        .expect(1)
        .mount(&server)
        .await;

    let error = provider(&server, &[COLLECTION], Some(TOKEN))
        .create_pull_request(REPO, &new_pull_request(false))
        .await
        .unwrap_err();
    let ProviderError::Local(message) = error else { panic!("a local message: {error:?}") };
    assert_eq!(
        message,
        "Azure DevOps did not open the pull request: TF401179: An active pull request for the source and target branch already exists."
    );
}

#[tokio::test]
async fn edit_patches_only_the_changed_parts() {
    let server = MockServer::start().await;
    let bodies = [
        json!({ "title": "New title" }),
        json!({ "description": "New body", "targetRefName": "refs/heads/release" }),
    ];
    for body in bodies {
        api("PATCH", &pr_path(""))
            .and(body_json(body))
            .respond_with(ok(pull_request(&json!({}))))
            .expect(1)
            .mount(&server)
            .await;
    }

    let provider = provider(&server, &[COLLECTION], Some(TOKEN));
    let title =
        PullRequestEdit { title: Some("New title".to_owned()), ..PullRequestEdit::default() };
    provider.edit_pull_request(REPO, PR, &title).await.unwrap();
    let retarget = PullRequestEdit {
        description: Some("New body".to_owned()),
        target_branch: Some("release".to_owned()),
        ..PullRequestEdit::default()
    };
    provider.edit_pull_request(REPO, PR, &retarget).await.unwrap();
}

#[tokio::test]
async fn an_empty_edit_sends_nothing() {
    let server = MockServer::start().await;
    provider(&server, &[COLLECTION], Some(TOKEN))
        .edit_pull_request(REPO, PR, &PullRequestEdit::default())
        .await
        .unwrap();
    assert!(server.received_requests().await.unwrap_or_default().is_empty());
}
