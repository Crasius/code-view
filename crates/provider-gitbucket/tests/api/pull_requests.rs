//! One pull request: detail, its lifecycle, labels, checks and git remote.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use review_core::listing::ErrorKind;
use review_core::{
    MergeStatus, NewPullRequest, Provider, PullRequestEdit, PullRequestState, RunStatus,
};
use serde_json::json;
use wiremock::ResponseTemplate;
use wiremock::matchers::body_json;

use crate::support::{self, REPO, TOKEN, fixture, ok_json, pull, rest, user};

const HEAD: &str = "784533f521c671b9aff196c9ab49035d459e8db5";

#[tokio::test]
async fn maps_the_detail_and_its_refs() {
    let (server, provider) = support::start().await;
    rest("GET", "/pulls/1").respond_with(ok_json(fixture("pull_request"))).mount(&server).await;
    rest("GET", "/pulls/2")
        .respond_with(ok_json(fixture("pull_request_merged")))
        .mount(&server)
        .await;

    let detail = provider.pull_request(REPO, 1).await.expect("detail");
    assert_eq!(detail.summary.state, PullRequestState::Open);
    assert_eq!(detail.head_sha, HEAD);
    assert_eq!(detail.target_sha, "077d40fba6a3ee03fcf665d31f7c2a79ae738e1a");
    assert_eq!(detail.description, "Body text");
    assert_eq!(detail.merge_status, MergeStatus::Unknown, "GitBucket never says");
    assert_eq!(detail.git_fetch_refs, ["refs/pull/1/head", "refs/heads/main"]);
    assert_eq!(detail.summary.web_url, "https://example.com/acme/app/pull/1");

    let merged = provider.pull_request(REPO, 2).await.expect("merged detail");
    assert_eq!(merged.summary.state, PullRequestState::Merged, "closed with merged");
    assert!(merged.closed_at.is_some());
}

/// GitBucket answers an unknown pull request with 200 and an empty body: it reads as not found.
#[tokio::test]
async fn an_empty_answer_is_a_missing_pull_request() {
    let (server, provider) = support::start().await;
    rest("GET", "/pulls/99").respond_with(ResponseTemplate::new(200)).mount(&server).await;
    let error = provider.pull_request(REPO, 99).await.expect_err("missing");
    assert_eq!(ErrorKind::of(&error), ErrorKind::NotFound, "{error}");
}

/// Close and reopen are one `PATCH` of `state`; create sends the draft flag; an edit sends only
/// what changed.
#[tokio::test]
async fn lifecycle_writes_send_what_gitbucket_reads() {
    let (server, provider) = support::start().await;
    for state in ["closed", "open"] {
        rest("PATCH", "/pulls/1")
            .and(body_json(json!({ "state": state })))
            .respond_with(ok_json(fixture("pull_request")))
            .expect(1)
            .mount(&server)
            .await;
    }
    rest("PATCH", "/pulls/1")
        .and(body_json(json!({ "title": "New title", "base": "develop" })))
        .respond_with(ok_json(fixture("pull_request")))
        .expect(1)
        .mount(&server)
        .await;
    rest("POST", "/pulls")
        .and(body_json(
            json!({ "title": "T", "head": "feature", "base": "main", "body": "B", "draft": true }),
        ))
        .respond_with(ok_json(pull(5, HEAD)))
        .expect(1)
        .mount(&server)
        .await;

    provider.close(REPO, 1).await.expect("closed");
    provider.reopen(REPO, 1).await.expect("reopened");
    let edit = PullRequestEdit {
        title: Some("New title".to_owned()),
        target_branch: Some("develop".to_owned()),
        ..PullRequestEdit::default()
    };
    provider.edit_pull_request(REPO, 1, &edit).await.expect("edited");
    let new = NewPullRequest {
        source_branch: "feature".to_owned(),
        target_branch: "main".to_owned(),
        title: "T".to_owned(),
        description: "B".to_owned(),
        is_draft: true,
    };
    assert_eq!(provider.create_pull_request(REPO, &new).await.expect("opened"), 5);
}

/// 4.48 ignores a bare array; only `{"labels": [...]}` replaces the labels.
#[tokio::test]
async fn labels_are_set_in_the_object_form() {
    let (server, provider) = support::start().await;
    rest("PUT", "/issues/1/labels")
        .and(body_json(json!({ "labels": ["bug", "question"] })))
        .respond_with(ok_json(json!([])))
        .expect(1)
        .mount(&server)
        .await;
    rest("GET", "/labels").respond_with(ok_json(fixture("labels"))).mount(&server).await;

    provider.set_labels(REPO, 1, &["bug".to_owned(), "question".to_owned()]).await.expect("set");
    let catalog = provider.available_labels(REPO).await.expect("catalog");
    assert_eq!((catalog[0].name.as_str(), catalog[0].color.as_deref()), ("bug", Some("fc2929")));
}

/// Each context of the head's statuses is one run without jobs, its newest status deciding.
/// A row whose head a listing named costs one request; another one asks the pull request first.
#[tokio::test]
async fn commit_statuses_are_runs_and_row_checks() {
    let (server, provider) = support::start().await;
    rest("GET", "/pulls/1").respond_with(ok_json(fixture("pull_request"))).mount(&server).await;
    rest("GET", &format!("/commits/{HEAD}/status"))
        .respond_with(ok_json(fixture("combined_status")))
        .mount(&server)
        .await;

    let runs = provider.pipeline_runs(REPO, 1).await.expect("runs");
    let named: Vec<_> = runs.iter().map(|run| (run.name.as_str(), run.status)).collect();
    assert_eq!(named, [("ci/build", RunStatus::Succeeded), ("ci/lint", RunStatus::Running)]);
    let build = &runs[0];
    assert!(build.is_head && !build.has_jobs);
    assert_eq!(build.web_url.as_deref(), Some("https://ci.example.com/3"));
    assert_eq!(runs[1].web_url, None, "an empty link is none");
    let jobs = provider.pipeline_jobs(REPO, 1, &build.id).await.expect("jobs");
    assert_eq!(jobs, [] as [review_core::PipelineJob; 0]);

    let rows = provider.row_statuses(REPO, &[1]).await.expect("rows");
    let [(1, status)] = rows.as_slice() else { panic!("{rows:?}") };
    assert_eq!(status.checks.len(), 2);
    let pull_reads = server
        .received_requests()
        .await
        .expect("recorded")
        .iter()
        .filter(|request| request.url.path().ends_with("/pulls/1"))
        .count();
    assert_eq!(pull_reads, 1, "the row used the head the detail named");
}

/// Git takes Basic `login:token`, so the remote asks the login once; the clone URL keeps the
/// host's path prefix.
#[tokio::test]
async fn the_git_remote_signs_in_with_the_login_and_the_token() {
    let (server, provider) = support::start().await;
    user(&server).await;
    let remote = provider.git_remote(REPO).await.expect("remote");
    assert_eq!(remote.clone_url, format!("{}/gitbucket/git/acme/app.git", server.uri()));
    let expected = format!("Basic {}", STANDARD.encode(format!("octo:{TOKEN}")));
    assert_eq!(remote.authorization_header.as_deref(), Some(expected.as_str()));
    let anonymous = support::provider(&server, None, &[]).git_remote(REPO).await.expect("remote");
    assert_eq!(anonymous.authorization_header, None);
}
