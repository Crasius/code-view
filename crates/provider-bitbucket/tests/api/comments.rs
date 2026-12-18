//! The conversation: comments grouped into threads by their parent chain, line anchors both ways,
//! replies, resolving, and editing and deleting one's own comments.

use review_core::{
    DiffSide, LineRange, NewThread, Provider, ReviewThread, ThreadAnchor, ThreadStatus,
};
use serde_json::{Value, json};
use wiremock::ResponseTemplate;

use crate::support::{ME, REPO, bodies, fixture, ok_json, page, repo, start};

const COMMENTS: &str = "/repositories/acme/app/pullrequests/7/comments";

fn created(id: u64, extra: &Value) -> ResponseTemplate {
    let mut comment = json!({
        "type": "pullrequest_comment", "id": id,
        "content": { "raw": "Rename it." },
        "user": { "type": "user", "uuid": ME, "nickname": "octo", "display_name": "Octo Cat" },
        "created_on": "2026-12-03T09:00:00.000000+00:00",
        "updated_on": "2026-12-03T09:00:00.000000+00:00",
        "deleted": false, "pending": false
    });
    if let Some(fields) = extra.as_object() {
        for (name, value) in fields {
            comment[name] = value.clone();
        }
    }
    ResponseTemplate::new(201).set_body_json(comment)
}

fn bodies_of(thread: &ReviewThread) -> Vec<&str> {
    thread.comments.iter().map(|comment| comment.body.as_str()).collect()
}

/// Replies join the thread of their topmost comment, through a deleted one; deleted comments and
/// unpublished drafts are left out, and a thread of deleted comments only is gone.
#[tokio::test]
async fn comments_group_into_threads_by_their_parents() {
    let (server, provider) = start().await;
    let first: Vec<Value> = fixture("comments").as_array().expect("a list")[..4].to_vec();
    let rest: Vec<Value> = fixture("comments").as_array().expect("a list")[4..].to_vec();
    let next = format!("{}/2.0{COMMENTS}?page=2", server.uri());
    repo("GET", "/pullrequests/7/comments")
        .and(wiremock::matchers::query_param_is_missing("page"))
        .respond_with(ok_json(page(Value::from(first), Some(next))))
        .mount(&server)
        .await;
    repo("GET", "/pullrequests/7/comments")
        .and(wiremock::matchers::query_param("page", "2"))
        .respond_with(ok_json(page(Value::from(rest), None)))
        .mount(&server)
        .await;

    let threads = provider.threads(REPO, 7).await.expect("threads");

    let ids: Vec<&str> = threads.iter().map(|thread| thread.id.as_str()).collect();
    assert_eq!(ids, ["101", "102", "106"]);
    let general = &threads[0];
    assert_eq!(general.anchor, None);
    assert_eq!(general.status, ThreadStatus::Active);
    assert_eq!(general.comments[0].author.login.as_deref(), Some("bob"));
    assert_eq!(general.comments[0].updated_at, None, "unedited");

    let range = &threads[1];
    assert_eq!(range.status, ThreadStatus::Resolved);
    assert_eq!(bodies_of(range), ["Why parse twice?", "Once for the header.", "Fair enough."]);
    assert!(range.comments[0].updated_at.is_some(), "edited");
    assert_eq!(
        range.anchor,
        Some(ThreadAnchor {
            path: "src/parse.rs".to_owned(),
            old_path: None,
            old_line: None,
            new_line: Some(42),
            range: Some(LineRange {
                start_old_line: None,
                start_new_line: Some(40),
                side: DiffSide::New,
                detail: None,
            }),
        })
    );

    let removed = threads[2].anchor.as_ref().expect("a line");
    assert_eq!(
        (removed.old_line, removed.new_line, removed.range.is_none()),
        (Some(9), None, true)
    );
    assert_eq!(provider.thread_page_suffix(&threads[1]).as_deref(), Some("#comment-102"));
    assert!(provider.comment_actions(&threads[0]).can_edit);
}

/// A comment on new lines sends `to` and `start_to`; on a removed line `from`.
#[tokio::test]
async fn a_line_comment_sends_its_side_and_range() {
    let (server, provider) = start().await;
    repo("POST", "/pullrequests/7/comments")
        .respond_with(created(
            130,
            &json!({ "inline": { "path": "src/parse.rs", "to": 42, "start_to": 40 } }),
        ))
        .mount(&server)
        .await;
    let on_new = NewThread {
        body: "Rename it.".to_owned(),
        anchor: Some(ThreadAnchor {
            path: "src/parse.rs".to_owned(),
            old_path: None,
            old_line: Some(38),
            new_line: Some(42),
            range: Some(LineRange {
                start_old_line: Some(36),
                start_new_line: Some(40),
                side: DiffSide::New,
                detail: None,
            }),
        }),
    };
    let on_old = NewThread {
        body: "Rename it.".to_owned(),
        anchor: Some(ThreadAnchor {
            path: "src/old.rs".to_owned(),
            old_path: None,
            old_line: Some(9),
            new_line: None,
            range: None,
        }),
    };

    let thread = provider.create_thread(REPO, 7, &on_new).await.expect("created");
    provider.create_thread(REPO, 7, &on_old).await.expect("created");

    assert_eq!(thread.id, "130");
    assert_eq!(thread.anchor.as_ref().and_then(|anchor| anchor.new_line), Some(42));
    assert_eq!(
        bodies(&server, "POST", COMMENTS).await,
        [
            json!({ "content": { "raw": "Rename it." }, "inline": { "path": "src/parse.rs", "to": 42, "start_to": 40 } }),
            json!({ "content": { "raw": "Rename it." }, "inline": { "path": "src/old.rs", "from": 9 } }),
        ]
    );
}

#[tokio::test]
async fn a_reply_names_its_parent() {
    let (server, provider) = start().await;
    repo("POST", "/pullrequests/7/comments")
        .respond_with(created(131, &json!({ "parent": { "id": 102 } })))
        .mount(&server)
        .await;

    let reply = provider.reply(REPO, 7, "102", "Done.").await.expect("replied");

    assert_eq!(reply.id, "131");
    assert_eq!(
        bodies(&server, "POST", COMMENTS).await,
        [json!({ "content": { "raw": "Done." }, "parent": { "id": 102 } })]
    );
}

/// Resolving one already resolved (409) is done; reopening deletes the resolution.
#[tokio::test]
async fn resolving_and_reopening_go_through_the_top_comment() {
    let (server, provider) = start().await;
    repo("POST", "/pullrequests/7/comments/102/resolve")
        .respond_with(ResponseTemplate::new(409).set_body_json(json!({
            "type": "error", "error": { "message": "Comment is already resolved" }
        })))
        .expect(1)
        .mount(&server)
        .await;
    repo("DELETE", "/pullrequests/7/comments/102/resolve")
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;

    provider.set_thread_status(REPO, 7, "102", ThreadStatus::Resolved).await.expect("resolved");
    provider.set_thread_status(REPO, 7, "102", ThreadStatus::Active).await.expect("reopened");
}

#[tokio::test]
async fn own_comments_are_edited_and_deleted() {
    let (server, provider) = start().await;
    repo("PUT", "/pullrequests/7/comments/103")
        .respond_with(ok_json(json!({
            "type": "pullrequest_comment", "id": 103,
            "content": { "raw": "Once, for the header." },
            "created_on": "2026-12-02T09:30:00.000000+00:00",
            "updated_on": "2026-12-03T09:30:00.000000+00:00",
            "deleted": false, "pending": false
        })))
        .mount(&server)
        .await;
    repo("DELETE", "/pullrequests/7/comments/105")
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;

    let edited = provider
        .edit_comment(REPO, 7, "102", "103", "Once, for the header.")
        .await
        .expect("edited");
    provider.delete_comment(REPO, 7, "102", "105").await.expect("deleted");

    assert_eq!(edited.body, "Once, for the header.");
    assert!(edited.updated_at.is_some());
    assert_eq!(
        bodies(&server, "PUT", &format!("{COMMENTS}/103")).await,
        [json!({ "content": { "raw": "Once, for the header." } })]
    );
}
