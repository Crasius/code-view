//! Merging: GitBucket 4.48's always-200 envelope, its refusals, and the reviewed-head guard it does
//! not keep itself.

use review_core::{MergeOptions, MergeStrategy, Provider, ProviderError};
use serde_json::{Value, json};
use wiremock::ResponseTemplate;
use wiremock::matchers::body_json;

use crate::support::{self, REPO, ok_json, pull, rest};

const REVIEWED: &str = "784533f521c671b9aff196c9ab49035d459e8db5";

fn options(strategy: MergeStrategy, message: Option<&str>) -> MergeOptions {
    MergeOptions {
        strategy,
        delete_source_branch: false,
        commit_message: message.map(str::to_owned),
        head_sha: REVIEWED.to_owned(),
    }
}

/// The 4.48 envelope: the real status and the body as a JSON string.
fn envelope(status: u16, body: &Value) -> ResponseTemplate {
    ok_json(json!({ "status": status, "body": body.to_string(), "headers": {} }))
}

#[tokio::test]
async fn a_merge_sends_the_guard_and_reads_the_envelope() {
    let (server, provider) = support::start().await;
    rest("GET", "/pulls/1").respond_with(ok_json(pull(1, REVIEWED))).mount(&server).await;
    rest("PUT", "/pulls/1/merge")
        .and(body_json(
            json!({ "sha": REVIEWED, "merge_method": "squash", "commit_message": "Squash it" }),
        ))
        .respond_with(envelope(
            200,
            &json!({ "merged": true, "message": "Pull Request successfully merged" }),
        ))
        .expect(1)
        .mount(&server)
        .await;
    provider
        .merge(REPO, 1, &options(MergeStrategy::Squash, Some(" Squash it ")))
        .await
        .expect("merged");
}

/// A refusal inside the envelope keeps GitBucket's status and message; a later version's plain
/// status reads the same.
#[tokio::test]
async fn a_refusal_in_the_envelope_or_plain_keeps_its_message() {
    let (server, provider) = support::start().await;
    rest("GET", "/pulls/1").respond_with(ok_json(pull(1, REVIEWED))).mount(&server).await;
    rest("GET", "/pulls/2").respond_with(ok_json(pull(2, REVIEWED))).mount(&server).await;
    let closed = json!({ "message": "Pull Request is not mergeable, Closed" });
    rest("PUT", "/pulls/1/merge").respond_with(envelope(405, &closed)).mount(&server).await;
    rest("PUT", "/pulls/2/merge")
        .respond_with(ResponseTemplate::new(405).set_body_json(&closed))
        .mount(&server)
        .await;
    for number in [1, 2] {
        let error = provider
            .merge(REPO, number, &options(MergeStrategy::Merge, None))
            .await
            .expect_err("refused");
        assert_eq!(error.status(), Some(405), "{number}: {error:?}");
        assert!(error.to_string().starts_with("Pull Request is not mergeable, Closed"), "{error}");
    }
}

/// A 409 is a moved head only when the head moved; with the reviewed head still in place it is a
/// conflict.
#[tokio::test]
async fn a_409_is_a_moved_head_or_a_conflict_by_the_head() {
    let (server, provider) = support::start().await;
    let refused = json!({ "message": "Head branch was modified. Review and try the merge again." });
    rest("GET", "/pulls/1").respond_with(ok_json(pull(1, REVIEWED))).mount(&server).await;
    rest("PUT", "/pulls/1/merge").respond_with(envelope(409, &refused)).mount(&server).await;
    let conflict =
        provider.merge(REPO, 1, &options(MergeStrategy::Merge, None)).await.expect_err("conflict");
    assert_eq!(conflict.status(), Some(409));
    assert!(conflict.to_string().contains("conflicts"), "{conflict}");

    // The head moves between the check before the merge and the refusal.
    rest("GET", "/pulls/2")
        .respond_with(ok_json(pull(2, REVIEWED)))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    rest("GET", "/pulls/2").respond_with(ok_json(pull(2, "pushed"))).mount(&server).await;
    rest("PUT", "/pulls/2/merge").respond_with(envelope(409, &refused)).mount(&server).await;
    let moved = provider.merge(REPO, 2, &options(MergeStrategy::Merge, None)).await;
    assert!(matches!(moved, Err(ProviderError::HeadMoved)), "{moved:?}");
}

/// 4.48 merges whatever `sha` says, so a head that moved since the review stops the merge before
/// it is sent.
#[tokio::test]
async fn a_moved_head_stops_the_merge_before_the_put() {
    let (server, provider) = support::start().await;
    rest("GET", "/pulls/1").respond_with(ok_json(pull(1, "pushed"))).mount(&server).await;
    rest("PUT", "/pulls/1/merge")
        .respond_with(envelope(200, &json!({})))
        .expect(0)
        .mount(&server)
        .await;
    let result = provider.merge(REPO, 1, &options(MergeStrategy::Rebase, None)).await;
    assert!(matches!(result, Err(ProviderError::HeadMoved)), "{result:?}");
}
