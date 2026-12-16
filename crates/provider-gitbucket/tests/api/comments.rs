//! General comments: each a thread, edited with `PATCH`, and deleted with a `DELETE` whose answer
//! says nothing (GitBucket answers with the comment id as the status), confirmed by a read.

use review_core::provider::CommentActions;
use review_core::{NewThread, Provider, ProviderError, ThreadAnchor};
use serde_json::{Value, json};
use wiremock::ResponseTemplate;
use wiremock::matchers::body_json;

use crate::support::{self, REPO, fixture, ok_json, rest};

fn comment(id: u64, body: &str, updated_at: &str) -> Value {
    let mut comment = fixture("comment");
    comment["id"] = json!(id);
    comment["body"] = json!(body);
    comment["updated_at"] = json!(updated_at);
    comment
}

#[tokio::test]
async fn each_comment_is_a_thread_that_links_to_its_anchor() {
    let (server, provider) = support::start().await;
    let later = comment(7, "Second", "2026-12-16T10:00:00Z");
    let mut later_created = later.clone();
    later_created["created_at"] = json!("2026-12-16T09:00:00Z");
    rest("GET", "/issues/1/comments")
        .respond_with(ok_json(json!([later_created, comment(2, "First", "2026-12-16T08:13:16Z")])))
        .mount(&server)
        .await;

    let threads = provider.threads(REPO, 1).await.expect("threads");
    let ids: Vec<&str> = threads.iter().map(|thread| thread.id.as_str()).collect();
    assert_eq!(ids, ["comment:2", "comment:7"], "oldest first");
    let first = &threads[0];
    assert!(first.anchor.is_none() && !first.can_reply && !first.can_resolve);
    assert_eq!(first.comments[0].updated_at, None, "an unedited comment");
    assert!(threads[1].comments[0].updated_at.is_some(), "an edited one");
    assert_eq!(first.comments[0].author.login.as_deref(), Some("octo"));
    assert_eq!(provider.thread_page_suffix(first).as_deref(), Some("#comment-2"));
    assert_eq!(provider.comment_actions(first), CommentActions::EDIT_AND_DELETE);
}

/// GitBucket has no comments on diff lines: an anchored thread is refused before any request.
#[tokio::test]
async fn an_anchored_comment_is_refused_without_a_request() {
    let (server, provider) = support::start().await;
    let anchored = NewThread {
        body: "x".to_owned(),
        anchor: Some(ThreadAnchor {
            path: "a.rs".to_owned(),
            old_path: None,
            old_line: None,
            new_line: Some(3),
            range: None,
        }),
    };
    let result = provider.create_thread(REPO, 1, &anchored).await;
    assert!(matches!(result, Err(ProviderError::Unsupported(_))), "{result:?}");
    assert!(server.received_requests().await.expect("recorded").is_empty());
}

#[tokio::test]
async fn a_comment_is_posted_and_edited() {
    let (server, provider) = support::start().await;
    rest("POST", "/issues/1/comments")
        .and(body_json(json!({ "body": "Hello" })))
        .respond_with(ok_json(comment(3, "Hello", "2026-12-16T08:13:16Z")))
        .expect(1)
        .mount(&server)
        .await;
    rest("PATCH", "/issues/comments/3")
        .and(body_json(json!({ "body": "Edited" })))
        .respond_with(ok_json(comment(3, "Edited", "2026-12-16T09:00:00Z")))
        .expect(1)
        .mount(&server)
        .await;

    let new = NewThread { body: "Hello".to_owned(), anchor: None };
    let thread = provider.create_thread(REPO, 1, &new).await.expect("posted");
    assert_eq!(thread.id, "comment:3");
    let edited = provider.edit_comment(REPO, 1, &thread.id, "3", "Edited").await.expect("edited");
    assert_eq!(edited.body, "Edited");
}

/// Whatever the `DELETE` answers (here 404, as comment 404 would), the read after it decides: gone
/// is deleted, still there is a refusal.
#[tokio::test]
async fn a_delete_is_decided_by_reading_the_comment_back() {
    let (server, provider) = support::start().await;
    rest("DELETE", "/issues/comments/404")
        .respond_with(ResponseTemplate::new(404))
        .expect(1)
        .mount(&server)
        .await;
    rest("GET", "/issues/comments/404")
        .respond_with(ResponseTemplate::new(404).set_body_json(json!({ "message": "Not Found" })))
        .mount(&server)
        .await;
    provider.delete_comment(REPO, 1, "comment:404", "404").await.expect("deleted");

    rest("DELETE", "/issues/comments/5")
        .respond_with(ResponseTemplate::new(204))
        .mount(&server)
        .await;
    rest("GET", "/issues/comments/5")
        .respond_with(ok_json(comment(5, "Still here", "2026-12-16T08:13:16Z")))
        .mount(&server)
        .await;
    let kept = provider.delete_comment(REPO, 1, "comment:5", "5").await.expect_err("kept");
    assert_eq!(kept.status(), Some(403), "{kept:?}");
}
