//! Merging: the branch's strategies, the head guard before the merge, the asynchronous merge task
//! and what a 409 means.

use review_core::{MergeOptions, MergePolicy, MergeStrategy, Provider, ProviderError, Unreported};
use serde_json::json;
use wiremock::ResponseTemplate;
use wiremock::matchers::query_param;

use crate::support::{REPO, api, bodies, ok_json, pull_request, repo, serve_pull, start};

const MERGE: &str = "/repositories/acme/app/pullrequests/7/merge";
const FULL_HEAD: &str = "1a2b3c4d5e6f00112233445566778899aabbccdd";

fn options(strategy: MergeStrategy, head: &str) -> MergeOptions {
    MergeOptions {
        strategy,
        delete_source_branch: true,
        commit_message: Some("Add the parser (#7)".to_owned()),
        head_sha: head.to_owned(),
    }
}

/// The policy is the branch's `merge_strategies` and default, in Bitbucket's order.
#[tokio::test]
async fn the_policy_is_the_branchs_strategies_and_default() {
    let (server, provider) = start().await;
    let branch = json!({
        "type": "branch", "name": "main",
        "merge_strategies": ["merge_commit", "squash", "rebase_merge"],
        "default_merge_strategy": "squash",
        "target": { "hash": "0f9e8d7c6b5a" }
    });
    repo("GET", "/refs/branches/main").respond_with(ok_json(branch)).mount(&server).await;

    let policy = provider.merge_policy(REPO, "main").await.expect("a policy");

    let allowed = vec![MergeStrategy::Merge, MergeStrategy::Squash, MergeStrategy::SemiLinear];
    assert_eq!(policy, MergePolicy::reported(allowed, Some(MergeStrategy::Squash)));
}

#[tokio::test]
async fn a_refused_branch_read_reports_no_permission() {
    let (server, provider) = start().await;
    repo("GET", "/refs/branches/release%2F1.0")
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({
            "type": "error", "error": { "message": "Forbidden" }
        })))
        .mount(&server)
        .await;

    let policy = provider.merge_policy(REPO, "release/1.0").await.expect("a policy");

    let capable = provider.capabilities().merge_strategies.clone();
    assert_eq!(policy, MergePolicy::not_reported(&capable, Unreported::NoPermission));
}

/// A 202 names the task in `Location`; it is polled until `SUCCESS`. The body names Bitbucket's
/// strategy, the branch deletion and the message; the reviewed head may be the full id of the
/// short one the pull request names.
#[tokio::test]
async fn an_accepted_merge_polls_its_task_until_it_succeeds() {
    let (server, provider) = start().await;
    serve_pull(&server, pull_request()).await;
    let task = "/2.0/repositories/acme/app/pullrequests/7/merge/task-status/42";
    repo("POST", "/pullrequests/7/merge")
        .and(query_param("async", "true"))
        .respond_with(ResponseTemplate::new(202).insert_header("Location", task))
        .expect(1)
        .mount(&server)
        .await;
    api("GET", "/repositories/acme/app/pullrequests/7/merge/task-status/42")
        .respond_with(ok_json(json!({ "task_status": "PENDING" })))
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;
    api("GET", "/repositories/acme/app/pullrequests/7/merge/task-status/42")
        .respond_with(ok_json(json!({ "task_status": "SUCCESS", "merge_result": pull_request() })))
        .expect(1)
        .mount(&server)
        .await;

    provider.merge(REPO, 7, &options(MergeStrategy::Squash, FULL_HEAD)).await.expect("merged");

    assert_eq!(
        bodies(&server, "POST", MERGE).await,
        [json!({
            "merge_strategy": "squash",
            "close_source_branch": true,
            "message": "Add the parser (#7)",
        })]
    );
}

/// The branch allows only `fast_forward`: a rebase merges with it, and sends no message.
#[tokio::test]
async fn a_fast_forward_branch_merges_with_fast_forward() {
    let (server, provider) = start().await;
    let mut pull = pull_request();
    pull["destination"]["branch"]["merge_strategies"] = json!(["fast_forward"]);
    serve_pull(&server, pull).await;
    repo("POST", "/pullrequests/7/merge")
        .respond_with(ok_json(pull_request()))
        .mount(&server)
        .await;

    provider.merge(REPO, 7, &options(MergeStrategy::Rebase, "1a2b3c4d5e6f")).await.expect("merged");

    let sent = bodies(&server, "POST", MERGE).await;
    assert_eq!(sent, [json!({ "merge_strategy": "fast_forward", "close_source_branch": true })]);
}

/// Bitbucket's merge takes no head: a head that moved since the review refuses before any merge.
#[tokio::test]
async fn a_moved_head_refuses_before_merging() {
    let (server, provider) = start().await;
    serve_pull(&server, pull_request()).await;
    repo("POST", "/pullrequests/7/merge")
        .respond_with(ok_json(json!({})))
        .expect(0)
        .mount(&server)
        .await;

    let answer = provider.merge(REPO, 7, &options(MergeStrategy::Merge, "ffffffffffff")).await;

    assert!(matches!(answer, Err(ProviderError::HeadMoved)), "{answer:?}");
}

/// A 409 while the head stayed is the destination moving: the error stays, readable.
#[tokio::test]
async fn a_conflict_with_the_same_head_stays_a_conflict() {
    let (server, provider) = start().await;
    serve_pull(&server, pull_request()).await;
    repo("POST", "/pullrequests/7/merge")
        .respond_with(ResponseTemplate::new(409).set_body_json(json!({
            "type": "error",
            "error": { "message": "One of the refs involved changed" }
        })))
        .mount(&server)
        .await;

    let answer = provider.merge(REPO, 7, &options(MergeStrategy::Merge, FULL_HEAD)).await;

    match answer {
        Err(error @ ProviderError::Status { status: 409, .. }) => {
            assert!(error.to_string().contains("One of the refs involved changed"), "{error}");
        }
        other => panic!("{other:?}"),
    }
}
