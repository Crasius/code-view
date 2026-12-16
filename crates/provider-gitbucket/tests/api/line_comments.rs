//! What GitBucket's API cannot do, through its web pages with the password's session: comments on
//! diff lines (read, write, reply, edit, delete), marking a draft ready and the merge state. Pages
//! and forms recorded from GitBucket 4.48.0 and master (its CSRF token), as `line_comments`,
//! `pull_requests/web` and `web/session` describe them.

use review_core::{DraftToggle, MergeStatus, NewThread, Provider, ProviderError, ThreadAnchor};
use serde_json::Value;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

use crate::support::{self, API, REPO};

const PASSWORD: &str = "s3cret pass";
/// The head commit of the recorded pull request (`web/pull_api_4.48.0`).
const HEAD: &str = "1a2eee7ef2f76a66367b7ff2dc34b7cedd9f50fb";
const SESSION: &str = "JSESSIONID=node0web.node0";
const PAGE_SESSION: &str = "JSESSIONID=node0page.node0";

fn html(body: String) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_raw(body, "text/html;charset=utf-8")
}

/// What GitBucket answers a page or form without a (valid) session.
fn refused() -> ResponseTemplate {
    ResponseTemplate::new(401).set_body_raw("", "text/html;charset=utf-8")
}

fn web(at: &str) -> String {
    format!("/gitbucket/{REPO}{at}")
}

/// `GET /user` as `login`, and `GET /users/{name}` for the page's other authors.
async fn accounts(server: &MockServer, login: &str) {
    let mut me = support::fixture("user");
    me["login"] = login.into();
    support::api("GET", "/user").respond_with(support::ok_json(me)).mount(server).await;
    for (id, name) in [(2, "root"), (3, "carol")] {
        let mut user = support::fixture("user");
        user["id"] = id.into();
        user["login"] = name.into();
        support::api("GET", &format!("/users/{name}"))
            .respond_with(support::ok_json(user))
            .mount(server)
            .await;
    }
}

/// GitBucket 4.48.0's sign-in: the page's session, signed in by the form, which answers 302.
async fn sign_in(server: &MockServer, expected: u64) {
    Mock::given(method("GET"))
        .and(path("/gitbucket/signin"))
        .respond_with(
            html(support::page("signin_4.48.0"))
                .insert_header("Set-Cookie", format!("{PAGE_SESSION}; Path=/gitbucket; HttpOnly")),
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
        .expect(expected)
        .mount(server)
        .await;
}

/// The recorded pull request's API detail and general comments (none).
async fn pull_request(server: &MockServer) {
    support::rest("GET", "/pulls/1")
        .respond_with(support::ok_json(support::fixture("web/pull_api_4.48.0")))
        .mount(server)
        .await;
    support::rest("GET", "/issues/1/comments")
        .respond_with(support::ok_json(Value::Array(Vec::new())))
        .mount(server)
        .await;
}

/// `GET` of a web page that answers `page` to the session and 401 to anyone else.
async fn private_page(server: &MockServer, at: &str, page: String) {
    Mock::given(method("GET"))
        .and(path(web(at)))
        .and(header("cookie", SESSION))
        .respond_with(html(page))
        .with_priority(1)
        .mount(server)
        .await;
    Mock::given(method("GET")).and(path(web(at))).respond_with(refused()).mount(server).await;
}

async fn requests(server: &MockServer, verb: &str, at: &str) -> Vec<Request> {
    let all = server.received_requests().await.expect("recorded");
    all.into_iter()
        .filter(|request| request.method.as_str() == verb && request.url.path() == at)
        .collect()
}

/// The url-encoded fields of a form post.
fn form(request: &Request) -> Vec<(String, String)> {
    let body = String::from_utf8_lossy(&request.body).replace('+', " ");
    body.split('&')
        .filter_map(|pair| pair.split_once('='))
        .map(|(name, value)| {
            let value = urlencoding::decode(value).expect("utf-8").into_owned();
            (name.to_owned(), value)
        })
        .collect()
}

fn field<'a>(fields: &'a [(String, String)], name: &str) -> Option<&'a str> {
    fields.iter().find(|(known, _)| known == name).map(|(_, value)| value.as_str())
}

/// Recorded on 4.48.0 after a push: two comments on what is now line 6, one left on the older
/// commit (line 20), one whose body holds a forged comment box. The page is private: one sign-in
/// with the password, then the page with its session.
#[tokio::test]
async fn line_comments_read_from_the_page_with_the_session() {
    let server = MockServer::start().await;
    accounts(&server, "octo").await;
    sign_in(&server, 1).await;
    pull_request(&server).await;
    private_page(&server, "/pull/1", support::page("web/pull_4.48.0")).await;
    let provider = support::with_password(&server, Some(PASSWORD));

    let threads = provider.threads(REPO, 1).await.expect("threads");
    let ids: Vec<&str> = threads.iter().map(|thread| thread.id.as_str()).collect();
    assert_eq!(ids, ["line:5", "line:6", "line:7"]);

    let moved = &threads[0];
    let anchor = moved.anchor.as_ref().expect("anchored");
    assert_eq!(
        (anchor.path.as_str(), anchor.old_line, anchor.new_line),
        ("notes.txt", None, Some(6))
    );
    assert!(!moved.is_outdated && moved.can_reply && !moved.can_resolve);
    let authors: Vec<&str> =
        moved.comments.iter().map(|comment| comment.author.id.as_str()).collect();
    assert_eq!(authors, ["2", "3"], "root and carol, by the API's ids");
    assert_eq!(moved.comments[0].body, "Root on five");
    // The server writes UTC here: the description's time is the API's opening.
    assert_eq!(moved.comments[0].created_at, time::macros::datetime!(2026-12-16 16:01:10 UTC));

    let outdated = &threads[1];
    assert!(outdated.is_outdated && !outdated.can_reply, "left on the older commit");
    assert_eq!(outdated.anchor.as_ref().and_then(|anchor| anchor.new_line), Some(20));
    assert_eq!(threads[2].comments.len(), 1, "the forged box is text");
    assert_eq!(threads[2].comments[0].body, "Look:\n\nand `</div>` end");

    assert_eq!(provider.thread_page_suffix(moved).as_deref(), Some("#discussion_r5"));
    assert_eq!(
        provider.comment_actions(moved),
        review_core::provider::CommentActions::EDIT_AND_DELETE
    );
}

/// A public repository's page reads without a session, so its line comments show without the
/// password; replies, edits and deletes are its forms, which need it, and are not offered.
#[tokio::test]
async fn a_public_page_shows_line_comments_without_a_password() {
    let server = MockServer::start().await;
    accounts(&server, "octo").await;
    sign_in(&server, 0).await;
    pull_request(&server).await;
    Mock::given(method("GET"))
        .and(path(web("/pull/1")))
        .respond_with(html(support::page("web/pull_anonymous_4.48.0")))
        .mount(&server)
        .await;
    let provider = support::with_password(&server, None);

    let threads = provider.threads(REPO, 1).await.expect("threads");
    assert_eq!(threads.len(), 3, "{threads:?}");
    for thread in &threads {
        assert!(thread.anchor.is_some() && !thread.can_reply, "{thread:?}");
        assert_eq!(provider.comment_actions(thread), review_core::provider::CommentActions::NONE);
    }
}

/// The user's own comments show their own Markdown, read once from their editor and kept while
/// the page shows them unchanged.
#[tokio::test]
async fn own_comments_show_their_markdown_read_once() {
    let server = MockServer::start().await;
    accounts(&server, "root").await;
    sign_in(&server, 1).await;
    pull_request(&server).await;
    private_page(&server, "/pull/1", support::page("web/pull_4.48.0")).await;
    for id in [5, 6, 7] {
        Mock::given(method("GET"))
            .and(path(web(&format!("/commit_comments/_data/{id}"))))
            .and(header("cookie", SESSION))
            .respond_with(html(
                support::page("web/comment_editor_4.48.0")
                    .replace("Root on five</textarea>", &format!("Source of **{id}**</textarea>")),
            ))
            .expect(1)
            .mount(&server)
            .await;
    }
    let provider = support::with_password(&server, Some(PASSWORD));
    for _ in 0..2 {
        let threads = provider.threads(REPO, 1).await.expect("threads");
        let bodies: Vec<&str> = threads
            .iter()
            .flat_map(|thread| &thread.comments)
            .map(|comment| comment.body.as_str())
            .collect();
        assert_eq!(
            bodies,
            ["Source of **5**", "Carol reply", "Source of **6**", "Source of **7**"],
            "carol's comment is not the user's"
        );
    }
}

/// Without a password a private page is not read: the general comments show, no sign-in is tried,
/// the merge state stays unknown, and the capabilities point to the password.
#[tokio::test]
async fn without_a_password_only_the_general_comments_show() {
    let server = MockServer::start().await;
    accounts(&server, "octo").await;
    sign_in(&server, 0).await;
    support::rest("GET", "/pulls/1")
        .respond_with(support::ok_json(support::fixture("web/pull_api_4.48.0")))
        .mount(&server)
        .await;
    support::rest("GET", "/issues/1/comments")
        .respond_with(support::ok_json(Value::Array(vec![support::fixture("comment")])))
        .mount(&server)
        .await;
    private_page(&server, "/pull/1", support::page("web/pull_4.48.0")).await;
    private_page(&server, "/pull/1/mergeguide", support::page("web/mergeguide_conflict_4.48.0"))
        .await;
    let provider = support::with_password(&server, None);

    let threads = provider.threads(REPO, 1).await.expect("threads");
    assert!(threads.iter().all(|thread| thread.id.starts_with("comment:")), "{threads:?}");
    assert_eq!(threads.len(), 1);
    let detail = provider.pull_request(REPO, 1).await.expect("detail");
    assert_eq!(detail.merge_status, MergeStatus::Unknown);

    let capabilities = provider.capabilities();
    assert!(!capabilities.line_comments && capabilities.needs_password);
    assert_eq!(capabilities.draft_toggle, DraftToggle::None);
    let anchored = NewThread { body: "x".to_owned(), anchor: Some(anchor(Some(5))) };
    let error = provider.create_thread(REPO, 1, &anchored).await.expect_err("refused");
    assert!(error.to_string().contains("needs your GitBucket password"), "{error}");
}

fn anchor(new_line: Option<u32>) -> ThreadAnchor {
    ThreadAnchor {
        path: "notes.txt".to_owned(),
        old_path: None,
        old_line: None,
        new_line,
        range: None,
    }
}

/// A new comment, a reply, an edit and a delete through GitBucket's forms, each with the session
/// (4.48.0 has no CSRF token); the new comment carries its line as GitBucket's diff saves it.
/// The page as GitBucket shows it after the new comment 4: in the thread already on its line.
fn page_with_new_comment() -> String {
    let page = support::page("web/pull_4.48.0");
    let created_box = support::page("web/comment_created_4.48.0");
    let at = page
        .find(r#"      <div class="commit-comment-box inline-comment" id="discussion_r8""#)
        .expect("comment 8 on the page");
    let (before, after) = page.split_at(at);
    format!("{before}{created_box}{after}")
}

#[tokio::test]
async fn line_comments_are_written_with_the_forms() {
    let server = MockServer::start().await;
    accounts(&server, "root").await;
    sign_in(&server, 1).await;
    pull_request(&server).await;
    private_page(&server, "/pull/1", page_with_new_comment()).await;
    // Root's own comment 5 in that thread shows its Markdown.
    private_page(&server, "/commit_comments/_data/5", support::page("web/comment_editor_4.48.0"))
        .await;
    let lines: Vec<String> = (1..=30).map(|line| format!("line {line}")).collect();
    let file = format!("{}\n", lines.join("\n"));
    Mock::given(method("GET"))
        .and(path(format!("{API}/repos/{REPO}/raw/{HEAD}/notes.txt")))
        .respond_with(ResponseTemplate::new(200).set_body_raw(file, "text/plain"))
        .mount(&server)
        .await;
    let created = format!("/commit/{HEAD}/comment/_data/new");
    Mock::given(method("POST"))
        .and(path(web(&created)))
        .and(header("cookie", SESSION))
        .respond_with(html(support::page("web/comment_created_4.48.0")))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(web("/commit_comments/edit/5")))
        .and(header("cookie", SESSION))
        .respond_with(ResponseTemplate::new(302).insert_header(
            "Location",
            format!("{}{}", server.uri(), web("/commit_comments/_data/5")),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(web("/commit_comments/delete/8")))
        .and(header("cookie", SESSION))
        .respond_with(ResponseTemplate::new(200).set_body_raw("1", "text/html;charset=utf-8"))
        .expect(1)
        .mount(&server)
        .await;
    let provider = support::with_password(&server, Some(PASSWORD));

    let new = NewThread { body: "Why **six**?".to_owned(), anchor: Some(anchor(Some(6))) };
    let thread = provider.create_thread(REPO, 1, &new).await.expect("created");
    assert_eq!(thread.id, "line:5", "the thread GitBucket put it in");
    let ids: Vec<&str> = thread.comments.iter().map(|comment| comment.id.as_str()).collect();
    assert_eq!(ids, ["5", "4", "8"], "the new comment among those on its line");
    assert_eq!(thread.comments[1].body, "Why **six**?", "the Markdown as written");
    assert_eq!(thread.anchor.as_ref().and_then(|anchor| anchor.new_line), Some(6));

    let reply = provider.reply(REPO, 1, "line:5", "Agreed").await.expect("replied");
    assert_eq!(reply.id, "4");

    let posts = requests(&server, "POST", &web(&created)).await;
    let first = form(&posts[0]);
    assert_eq!(field(&first, "fileName"), Some("notes.txt"));
    assert_eq!(field(&first, "content"), Some("Why **six**?"));
    assert_eq!(field(&first, "issueId"), Some("1"));
    assert_eq!(field(&first, "newLineNumber"), Some("6"));
    assert_eq!(field(&first, "oldLineNumber"), None, "an added line");
    let saved: Value =
        serde_json::from_str(field(&first, "diff").expect("the saved line")).unwrap();
    assert_eq!(
        saved,
        serde_json::json!([{"oldLine": null, "newLine": "6", "type": "insert", "text": "line 6"}])
    );
    let second = form(&posts[1]);
    assert_eq!(
        (field(&second, "content"), field(&second, "newLineNumber")),
        (Some("Agreed"), Some("6")),
        "a reply goes on the thread's current line"
    );

    let edited =
        provider.edit_comment(REPO, 1, "line:5", "5", "Root on *five*").await.expect("edited");
    assert_eq!(edited.body, "Root on *five*", "the Markdown as written");
    assert_eq!(edited.author.login.as_deref(), Some("root"));
    let edit = requests(&server, "POST", &web("/commit_comments/edit/5")).await;
    assert_eq!(form(&edit[0]), vec![("content".to_owned(), "Root on *five*".to_owned())]);

    provider.delete_comment(REPO, 1, "line:5", "8").await.expect("deleted");
}

/// Replies go only where the page offers them: on a thread with a comment on the head commit.
#[tokio::test]
async fn an_outdated_thread_takes_no_reply() {
    let server = MockServer::start().await;
    accounts(&server, "octo").await;
    sign_in(&server, 1).await;
    pull_request(&server).await;
    private_page(&server, "/pull/1", support::page("web/pull_4.48.0")).await;
    let provider = support::with_password(&server, Some(PASSWORD));
    let error = provider.reply(REPO, 1, "line:6", "Late").await.expect_err("refused");
    assert!(error.to_string().contains("latest commit"), "{error}");
    let general = provider.reply(REPO, 1, "comment:3", "x").await.expect_err("refused");
    assert!(matches!(general, ProviderError::Unsupported(_)));
}

/// Master asks a form for the session's CSRF token: the token the sign-in set goes along as its
/// header; without it master would answer 403.
#[tokio::test]
async fn forms_carry_the_csrf_token_on_master() {
    let server = MockServer::start().await;
    accounts(&server, "root").await;
    Mock::given(method("GET"))
        .and(path("/gitbucket/signin"))
        .respond_with(
            html(support::page("signin_master"))
                .append_header(
                    "Set-Cookie",
                    "JSESSIONID=node0page.node0; Path=/gitbucket; HttpOnly",
                )
                .append_header("Set-Cookie", "XSRF-TOKEN=page-csrf; Path=/gitbucket"),
        )
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/gitbucket/signin"))
        .and(header("x-xsrf-token", "page-csrf"))
        .respond_with(
            ResponseTemplate::new(302)
                .insert_header("Location", format!("{}/gitbucket/", server.uri()))
                .append_header(
                    "Set-Cookie",
                    "JSESSIONID=node0session.node0; Path=/gitbucket; HttpOnly",
                )
                .append_header("Set-Cookie", "XSRF-TOKEN=session-csrf; Path=/gitbucket"),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(web("/commit_comments/delete/8")))
        .and(header("x-xsrf-token", "session-csrf"))
        .respond_with(ResponseTemplate::new(200).set_body_raw("1", "text/html;charset=utf-8"))
        .with_priority(1)
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(web("/commit_comments/delete/8")))
        .respond_with(ResponseTemplate::new(403).set_body_raw(
            "The request has no valid CSRF token. Reload the page and try again.",
            "text/html;charset=utf-8",
        ))
        .mount(&server)
        .await;
    let provider = support::with_password(&server, Some(PASSWORD));
    provider.delete_comment(REPO, 1, "line:5", "8").await.expect("deleted");
    let posts = requests(&server, "POST", &web("/commit_comments/delete/8")).await;
    let cookie = posts[0].headers.get("cookie").and_then(|value| value.to_str().ok());
    assert_eq!(cookie, Some("JSESSIONID=node0session.node0; XSRF-TOKEN=session-csrf"));
}

/// A session that expired answers like none (401): one more sign-in, the page asked once more.
#[tokio::test]
async fn an_expired_session_signs_in_once_more() {
    let server = MockServer::start().await;
    accounts(&server, "octo").await;
    pull_request(&server).await;
    Mock::given(method("GET"))
        .and(path("/gitbucket/signin"))
        .respond_with(html(support::page("signin_4.48.0")))
        .mount(&server)
        .await;
    for (id, times) in [("node0a.node0", Some(1)), ("node0b.node0", None)] {
        let mut mock = Mock::given(method("POST")).and(path("/gitbucket/signin")).respond_with(
            ResponseTemplate::new(302)
                .insert_header("Location", format!("{}/gitbucket/", server.uri()))
                .insert_header("Set-Cookie", format!("JSESSIONID={id}; Path=/gitbucket")),
        );
        if let Some(times) = times {
            mock = mock.up_to_n_times(times).with_priority(1);
        }
        mock.mount(&server).await;
    }
    let page = support::page("web/pull_4.48.0");
    Mock::given(method("GET"))
        .and(path(web("/pull/1")))
        .and(header("cookie", "JSESSIONID=node0a.node0"))
        .respond_with(html(page.clone()))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(web("/pull/1")))
        .and(header("cookie", "JSESSIONID=node0b.node0"))
        .respond_with(html(page))
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(web("/pull/1")))
        .respond_with(refused())
        .mount(&server)
        .await;
    let provider = support::with_password(&server, Some(PASSWORD));

    assert_eq!(provider.threads(REPO, 1).await.expect("first").len(), 3);
    assert_eq!(provider.threads(REPO, 1).await.expect("after the expiry").len(), 3);
    assert_eq!(requests(&server, "POST", "/gitbucket/signin").await.len(), 2);
}

/// "Ready for review" through `update_draft`; GitBucket offers no way back to a draft, and its 404
/// (no right to push, after one more sign-in) reads as a refusal.
#[tokio::test]
async fn a_draft_is_marked_ready_through_the_page() {
    let server = MockServer::start().await;
    accounts(&server, "octo").await;
    sign_in(&server, 2).await;
    Mock::given(method("POST"))
        .and(path(web("/pull/1/update_draft")))
        .and(header("cookie", SESSION))
        .respond_with(ResponseTemplate::new(200).set_body_raw("", "text/html;charset=utf-8"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(web("/pull/2/update_draft")))
        .respond_with(
            ResponseTemplate::new(404).set_body_raw("Not Found", "text/html;charset=utf-8"),
        )
        .mount(&server)
        .await;
    let provider = support::with_password(&server, Some(PASSWORD));
    assert_eq!(provider.capabilities().draft_toggle, DraftToggle::PublishOnly);

    provider.set_draft(REPO, 1, false).await.expect("ready");
    let back = provider.set_draft(REPO, 1, true).await.expect_err("no way back");
    assert!(matches!(back, ProviderError::Unsupported(_)));
    let refused = provider.set_draft(REPO, 2, false).await.expect_err("refused");
    assert_eq!(refused.status(), Some(403));
    assert!(refused.to_string().contains("only those who may push"), "{refused}");
}

/// The merge guide names a conflict before any merge; a pull request that is not open asks none.
#[tokio::test]
async fn the_merge_guide_tells_the_merge_state() {
    let server = MockServer::start().await;
    accounts(&server, "octo").await;
    sign_in(&server, 1).await;
    support::rest("GET", "/pulls/1")
        .respond_with(support::ok_json(support::fixture("web/pull_api_4.48.0")))
        .mount(&server)
        .await;
    let mut merged = support::fixture("web/pull_api_4.48.0");
    merged["number"] = 2.into();
    merged["state"] = "closed".into();
    merged["merged"] = true.into();
    support::rest("GET", "/pulls/2").respond_with(support::ok_json(merged)).mount(&server).await;
    private_page(&server, "/pull/1/mergeguide", support::page("web/mergeguide_conflict_4.48.0"))
        .await;
    Mock::given(method("GET"))
        .and(path(web("/pull/2/mergeguide")))
        .respond_with(refused())
        .expect(0)
        .mount(&server)
        .await;
    let provider = support::with_password(&server, Some(PASSWORD));

    assert_eq!(
        provider.pull_request(REPO, 1).await.expect("open").merge_status,
        MergeStatus::Conflicts
    );
    assert_eq!(
        provider.pull_request(REPO, 2).await.expect("merged").merge_status,
        MergeStatus::Unknown
    );
}

/// A server reached over plain http on another machine never gets the password: no line comments,
/// and no pointer to a password that could not be used.
#[test]
fn plain_http_elsewhere_gets_no_web_features() {
    let connection = support::connection("http://git.example.com/", Some("token"), Some(PASSWORD));
    let provider = support::start_on(connection);
    let capabilities = provider.capabilities();
    assert!(!capabilities.line_comments && !capabilities.needs_password);
    assert_eq!(capabilities.draft_toggle, DraftToggle::None);
}
