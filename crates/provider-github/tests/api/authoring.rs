//! Opening and editing pull requests and the branch listing, against the documented REST
//! (`POST`/`PATCH /pulls`) and GraphQL (`Repository.refs`) contracts.

use review_core::{NewPullRequest, Provider, ProviderError, PullRequestEdit};
use serde_json::json;
use wiremock::ResponseTemplate;
use wiremock::matchers::{body_json, body_partial_json, body_string_contains};

use crate::support::{self, REPO, fixture, graphql, ok_json, rest};

fn new_pull_request(is_draft: bool) -> NewPullRequest {
    NewPullRequest {
        source_branch: "feature".to_owned(),
        target_branch: "main".to_owned(),
        title: "Add the parser".to_owned(),
        description: "Parses *everything*.".to_owned(),
        is_draft,
    }
}

#[tokio::test]
async fn branches_map_the_default_and_sort_by_commit_date() {
    let (server, provider) = support::start().await;
    graphql()
        .and(body_string_contains("refPrefix: \\\"refs/heads/\\\""))
        .and(body_string_contains("orderBy: { field: TAG_COMMIT_DATE, direction: DESC }"))
        .and(body_partial_json(json!({ "variables": {
            "owner": "contoso", "name": "app", "first": 100, "query": "par"
        } })))
        .respond_with(ok_json(fixture("branches")))
        .expect(1)
        .mount(&server)
        .await;

    let branches = provider.branches(REPO, Some(" par ")).await.expect("branches");
    let names: Vec<&str> = branches.iter().map(|branch| branch.name.as_str()).collect();
    assert_eq!(names, ["feature/parser", "main", "docs"]);
    let defaults: Vec<bool> = branches.iter().map(|branch| branch.is_default).collect();
    assert_eq!(defaults, [false, true, false]);
    assert_eq!(branches[0].committed_at, Some(time::macros::datetime!(2026-12-10 15:30:00 UTC)));
}

#[tokio::test]
async fn branches_without_search_send_no_query() {
    let (server, provider) = support::start().await;
    graphql()
        .and(body_partial_json(json!({ "variables": { "query": null } })))
        .respond_with(ok_json(fixture("branches")))
        .expect(1)
        .mount(&server)
        .await;

    assert_eq!(provider.branches(REPO, None).await.expect("branches").len(), 3);
}

#[tokio::test]
async fn create_posts_the_documented_body_and_returns_the_number() {
    let (server, provider) = support::start().await;
    for is_draft in [false, true] {
        rest("POST", "/pulls")
            .and(body_json(json!({
                "title": "Add the parser", "head": "feature", "base": "main",
                "body": "Parses *everything*.", "draft": is_draft
            })))
            .respond_with(ResponseTemplate::new(201).set_body_json(fixture("pull_request")))
            .expect(1)
            .mount(&server)
            .await;
    }

    for is_draft in [false, true] {
        let number =
            provider.create_pull_request(REPO, &new_pull_request(is_draft)).await.expect("created");
        assert_eq!(number, 1234);
    }
}

#[tokio::test]
async fn create_says_when_the_pull_request_already_exists() {
    let (server, provider) = support::start().await;
    rest("POST", "/pulls")
        .respond_with(ResponseTemplate::new(422).set_body_json(fixture("pull_request_exists")))
        .expect(1)
        .mount(&server)
        .await;

    let error = provider.create_pull_request(REPO, &new_pull_request(false)).await.unwrap_err();
    let ProviderError::Local(message) = error else { panic!("a local message: {error:?}") };
    assert_eq!(
        message,
        "GitHub did not open the pull request: A pull request already exists for contoso:feature."
    );
}

#[tokio::test]
async fn edit_patches_only_the_changed_parts() {
    let (server, provider) = support::start().await;
    let bodies =
        [json!({ "title": "New title" }), json!({ "body": "New body", "base": "release" })];
    for body in bodies {
        rest("PATCH", "/pulls/7")
            .and(body_json(body))
            .respond_with(ok_json(fixture("pull_request")))
            .expect(1)
            .mount(&server)
            .await;
    }

    let title =
        PullRequestEdit { title: Some("New title".to_owned()), ..PullRequestEdit::default() };
    provider.edit_pull_request(REPO, 7, &title).await.expect("title");
    let retarget = PullRequestEdit {
        description: Some("New body".to_owned()),
        target_branch: Some("release".to_owned()),
        ..PullRequestEdit::default()
    };
    provider.edit_pull_request(REPO, 7, &retarget).await.expect("retarget");
}

#[tokio::test]
async fn an_empty_edit_sends_nothing() {
    let (server, provider) = support::start().await;
    provider.edit_pull_request(REPO, 7, &PullRequestEdit::default()).await.expect("nothing");
    assert!(server.received_requests().await.expect("recorded").is_empty());
}
