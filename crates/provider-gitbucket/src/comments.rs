//! The conversation of a pull request: GitBucket's general comments, the only kind its API has,
//! and the comments on its commits and diff lines, which only its web pages show and take
//! ([`crate::line_comments`]). GitBucket resolves nothing.
//!
//! Each general comment is a thread of its own, as GitHub's issue comments are in
//! `provider-github`: id `comment:{id}`, no anchor, no reply, no resolve, and its page link
//! `#comment-{id}`. The threads of both kinds come oldest first.
//! `GET /issues/{n}/comments` lists the user comments only (close, reopen and merge notes are left
//! out) and takes no paging. The user's own comments can be edited (`PATCH`) and deleted.
//!
//! Deleting: GitBucket deletes the comment but answers the `DELETE` with the comment's id as its
//! HTTP status and reason (measured on 4.48.0: `HTTP/1.1 001 001` with headers for comment 1,
//! `HTTP/1.1 157 157` and nothing else, the connection left open, for comment 157, `200 OK` for
//! comment 200). An HTTP client rejects the first as malformed, waits past the second as an
//! informational answer, and a status shared with a refusal (401, 403, 404), a rate limit (429) or a
//! server error (5xx) would read as one. So that one answer says nothing and stays out of the shared
//! status handling: the `DELETE` is sent bare ([`http::send_bare`]: no request budget, no
//! rate-limit pause, no retry), its outcome dropped, and `GET /issues/comments/{id}` decides: 404 means deleted, the comment
//! still there means it was not. The read goes out when the `DELETE` answered in any form, or
//! after [`CONFIRM_AFTER`] without an answer; a comment still there while the `DELETE` has not
//! answered is read once more after it did or after [`DELETE_WAIT`].

// RS-DONT-04: reads the host's answers, so indexing is checked here.
#![warn(clippy::string_slice, clippy::indexing_slicing)]

use std::time::Duration;

use reqwest::Method;
use review_core::provider::CommentActions;
use review_core::{
    NewThread, ProviderError, Result, ReviewThread, ThreadComment, ThreadStatus, http,
};
use serde_json::json;

use crate::client::GitBucketClient;
use crate::dto::CommentDto;
use crate::line_comments::{self, COMMIT_PREFIX, LINE_PREFIX};
use crate::mapping;
use crate::repo_key::RepoKey;

const THREAD_PREFIX: &str = "comment:";

/// How long the confirming read waits for the `DELETE`'s answer before it goes out without it: our
/// own number, far above a delete's few milliseconds on a local host.
const CONFIRM_AFTER: Duration = Duration::from_millis(500);

/// How long a `DELETE` that has not answered yet may take when the first read still found the
/// comment: our own number, and the `DELETE`'s own timeout.
const DELETE_WAIT: Duration = Duration::from_secs(10);

pub(crate) async fn threads(
    client: &GitBucketClient,
    key: &str,
    number: u64,
) -> Result<Vec<ReviewThread>> {
    let repo = RepoKey::parse(key)?;
    let path = format!("{}/comments", repo.issue_path(number));
    let (comments, lines) = tokio::try_join!(
        client.get_json::<Vec<CommentDto>>(&path),
        line_comments::threads(client, key, number),
    )?;
    let mut threads: Vec<ReviewThread> = comments.into_iter().map(thread).chain(lines).collect();
    threads.sort_by_key(|thread| thread.comments.first().map(|comment| comment.created_at));
    Ok(threads)
}

/// A general comment, or one on a diff line through the web form.
pub(crate) async fn create(
    client: &GitBucketClient,
    key: &str,
    number: u64,
    new: &NewThread,
) -> Result<ReviewThread> {
    if let Some(anchor) = &new.anchor {
        return line_comments::create(client, key, number, anchor, &new.body).await;
    }
    client.require_token("Commenting")?;
    let repo = RepoKey::parse(key)?;
    let request = client
        .rest(Method::POST, &format!("{}/comments", repo.issue_path(number)))
        .json(&json!({ "body": new.body }));
    let created: CommentDto = http::json(request).await?;
    Ok(thread(created))
}

/// A reply on a line comment's thread; general comments take none.
pub(crate) async fn reply(
    client: &GitBucketClient,
    key: &str,
    number: u64,
    thread_id: &str,
    body: &str,
) -> Result<ThreadComment> {
    if thread_id.starts_with(LINE_PREFIX) {
        return line_comments::reply(client, key, number, thread_id, body).await;
    }
    Err(ProviderError::Unsupported(
        "GitBucket's general comments take no replies; add a new comment instead.".to_owned(),
    ))
}

pub(crate) async fn edit(
    client: &GitBucketClient,
    key: &str,
    number: u64,
    thread_id: &str,
    comment_id: &str,
    body: &str,
) -> Result<ThreadComment> {
    if is_web_thread(thread_id) {
        return line_comments::edit(client, key, number, thread_id, comment_id, body).await;
    }
    client.require_token("Editing comments")?;
    let path = comment_path(key, thread_id, comment_id)?;
    let request = client.rest(Method::PATCH, &path).json(&json!({ "body": body }));
    let edited: CommentDto = http::json(request).await?;
    Ok(comment(edited))
}

/// Deletes, then reads the comment back (module doc).
pub(crate) async fn delete(
    client: &GitBucketClient,
    key: &str,
    thread_id: &str,
    comment_id: &str,
) -> Result<()> {
    if is_web_thread(thread_id) {
        return line_comments::delete(client, key, thread_id, comment_id).await;
    }
    client.require_token("Deleting comments")?;
    let path = comment_path(key, thread_id, comment_id)?;
    let sent = http::send_bare(client.rest(Method::DELETE, &path).timeout(DELETE_WAIT));
    tokio::pin!(sent);
    let answered = tokio::time::timeout(CONFIRM_AFTER, &mut sent).await.is_ok();
    if is_gone(client, &path).await? {
        return Ok(());
    }
    if !answered {
        drop(sent.await);
        if is_gone(client, &path).await? {
            return Ok(());
        }
    }
    Err(ProviderError::Status {
        status: 403,
        path,
        body: r#"{"message":"GitBucket kept the comment: only its author or a repository owner can delete it."}"#.to_owned(),
    })
}

/// Whether `GET path` answers 404: the comment is gone.
async fn is_gone(client: &GitBucketClient, path: &str) -> Result<bool> {
    match http::unit(client.rest(Method::GET, path)).await {
        Ok(()) => Ok(false),
        Err(ProviderError::Status { status: 404, .. }) => Ok(true),
        Err(error) => Err(error),
    }
}

/// The REST path of `comment_id` in `thread_id`, which must be a thread of this provider.
fn comment_path(key: &str, thread_id: &str, comment_id: &str) -> Result<String> {
    let repo = RepoKey::parse(key)?;
    let id = thread_id
        .strip_prefix(THREAD_PREFIX)
        .filter(|id| *id == comment_id)
        .and_then(|id| id.parse::<u64>().ok())
        .ok_or_else(|| {
            ProviderError::Local(format!("'{thread_id}' is not a GitBucket comment."))
        })?;
    Ok(format!("{}/issues/comments/{id}", repo.api_path()))
}

/// Whether `thread_id` is a thread of comments on commits or lines, which the web pages change.
fn is_web_thread(thread_id: &str) -> bool {
    thread_id.starts_with(LINE_PREFIX) || thread_id.starts_with(COMMIT_PREFIX)
}

/// Edit and delete for the comments this provider listed (line comments only with the password
/// their forms need, `has_web_session`); nothing for threads the app made up while a post is on
/// its way.
pub(crate) fn actions(thread: &ReviewThread, has_web_session: bool) -> CommentActions {
    if thread.id.starts_with(THREAD_PREFIX) || (has_web_session && is_web_thread(&thread.id)) {
        CommentActions::EDIT_AND_DELETE
    } else {
        CommentActions::NONE
    }
}

/// The anchor GitBucket's pull request page gives a comment: `#comment-{id}` for a general one,
/// `#discussion_r{id}` for a line comment's group; a comment on a whole commit has none.
pub(crate) fn page_suffix(thread: &ReviewThread) -> Option<String> {
    if let Some(id) = thread.id.strip_prefix(THREAD_PREFIX) {
        return Some(format!("#comment-{id}"));
    }
    let id = thread.id.strip_prefix(LINE_PREFIX)?;
    Some(format!("#discussion_r{id}"))
}

fn thread(dto: CommentDto) -> ReviewThread {
    ReviewThread {
        id: format!("{THREAD_PREFIX}{}", dto.id),
        status: ThreadStatus::Active,
        anchor: None,
        is_outdated: false,
        origin: None,
        is_system: false,
        can_reply: false,
        can_resolve: false,
        comments: vec![comment(dto)],
    }
}

/// An unedited comment names its creation as its update; only a later one is an edit.
fn comment(dto: CommentDto) -> ThreadComment {
    ThreadComment {
        id: dto.id.to_string(),
        author: mapping::user(dto.user),
        body: dto.body,
        created_at: dto.created_at,
        updated_at: dto.updated_at.filter(|updated| *updated != dto.created_at),
    }
}
