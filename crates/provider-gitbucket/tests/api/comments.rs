//! General comments: each a thread, edited with `PATCH`, and deleted with a `DELETE` whose answer
//! says nothing (GitBucket answers with the comment id as the status), confirmed by a read.

use std::time::{Duration, Instant};

use review_core::http::{self, Api};
use review_core::provider::CommentActions;
use review_core::{NewThread, Provider, ProviderError, ThreadAnchor};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use wiremock::matchers::{body_json, method, path};
use wiremock::{Mock, ResponseTemplate};

use crate::support::{self, REPO, TOKEN, fixture, ok_json, rest};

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
    // The page with the line comments is private, and the connection keeps no password.
    support::user(&server).await;
    rest("GET", "/pulls/1").respond_with(ok_json(support::pull(1, "abc"))).mount(&server).await;
    Mock::given(method("GET"))
        .and(path(format!("/gitbucket/{REPO}/pull/1")))
        .respond_with(ResponseTemplate::new(401))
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

/// Comments on diff lines need GitBucket's pages, and so the password: without one an anchored
/// thread is refused before any request.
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

/// The status line and headers GitBucket 4.48.0 answers the `DELETE` of comment `id` with
/// (recorded): its id as status and reason, and for an id from 100 to 199 nothing more.
fn delete_answer(id: u64) -> String {
    if (100..200).contains(&id) {
        return format!("HTTP/1.1 {id} {id}\r\n\r\n");
    }
    format!(
        "HTTP/1.1 {id:03} {id:03}\r\nDate: Wed, 16 Dec 2026 09:18:41 GMT\r\n\
         Set-Cookie: JSESSIONID=node0l1.node0; Path=/gitbucket; HttpOnly\r\n\
         Content-Type: application/json\r\nContent-Length: 0\r\n\r\n"
    )
}

/// A loopback GitBucket that answers a `DELETE` of a comment as [`delete_answer`] and leaves the
/// connection open, a refused `DELETE` (`refuses`) with a plain 401, and a `GET` of the comment
/// with 404 once deleted or the comment when refused. wiremock cannot send these status lines.
async fn raw_host(refuses: bool) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("a loopback port");
    let address = listener.local_addr().expect("bound");
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            tokio::spawn(serve(socket, refuses));
        }
    });
    format!("http://{address}/gitbucket")
}

async fn serve(mut socket: TcpStream, refuses: bool) {
    let mut buffer = Vec::new();
    loop {
        let Some(end) = buffer.windows(4).position(|window| window == b"\r\n\r\n") else {
            let mut chunk = [0; 1024];
            match socket.read(&mut chunk).await {
                Ok(0) | Err(_) => return,
                Ok(read) => buffer.extend_from_slice(&chunk[..read]),
            }
            continue;
        };
        let head = String::from_utf8_lossy(&buffer[..end]).into_owned();
        buffer.drain(..end + 4);
        let mut words = head.split_whitespace();
        let (verb, target) = (words.next().unwrap_or_default(), words.next().unwrap_or_default());
        let id: u64 = target.rsplit('/').next().and_then(|id| id.parse().ok()).unwrap_or_default();
        let answer = match (verb, refuses) {
            ("DELETE", false) => delete_answer(id),
            ("DELETE", true) => "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n".to_owned(),
            (_, false) => {
                let body = r#"{"message":"Not Found"}"#;
                format!(
                    "HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
            }
            (_, true) => {
                let body = comment(id, "Still here", "2026-12-16T08:13:16Z").to_string();
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
            }
        };
        if socket.write_all(answer.as_bytes()).await.is_err() {
            return;
        }
    }
}

/// Whatever status GitBucket's `DELETE` names (malformed below 100, informational from 100, a
/// refusal's, a rate limit's, a server error's), the read after it decides at once, and the
/// answer touches neither the request budget nor a retry.
#[tokio::test]
async fn a_delete_whatever_its_status_is_confirmed_at_once() {
    let web_root = raw_host(false).await;
    let origin = web_root.trim_end_matches("/gitbucket").to_owned();
    let provider = support::start_on(support::connection(&web_root, Some(TOKEN), None));
    for id in [2, 150, 401, 429, 503] {
        let started = Instant::now();
        let deleted =
            provider.delete_comment(REPO, 1, &format!("comment:{id}"), &id.to_string()).await;
        assert!(deleted.is_ok(), "comment {id}: {deleted:?}");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "comment {id}: {:?}",
            started.elapsed()
        );
        assert!(http::pause_of(&origin, Api::Rest).is_none(), "comment {id} paused the host");
    }
}

/// A refused `DELETE` leaves the comment, and the read says so.
#[tokio::test]
async fn a_refused_delete_is_reported_by_the_read() {
    let web_root = raw_host(true).await;
    let provider = support::start_on(support::connection(&web_root, Some(TOKEN), None));
    let kept = provider.delete_comment(REPO, 1, "comment:7", "7").await.expect_err("kept");
    assert_eq!(kept.status(), Some(403), "{kept:?}");
}
