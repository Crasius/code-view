//! The conversation of a pull request: GitBucket's general comments, the only kind its API has
//! (no comments on diff lines, no replies, no resolving).
//!
//! Each comment is a thread of its own, as GitHub's issue comments are in `provider-github`: id
//! `comment:{id}`, no anchor, no reply, no resolve, and its page link `#comment-{id}`.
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
    let comments: Vec<CommentDto> =
        client.get_json(&format!("{}/comments", repo.issue_path(number))).await?;
    let mut threads: Vec<ReviewThread> = comments.into_iter().map(thread).collect();
    threads.sort_by_key(|thread| thread.comments.first().map(|comment| comment.created_at));
    Ok(threads)
}

/// A general comment; an anchored one is refused before any request.
pub(crate) async fn create(
    client: &GitBucketClient,
    key: &str,
    number: u64,
    new: &NewThread,
) -> Result<ReviewThread> {
    if new.anchor.is_some() {
        return Err(ProviderError::Unsupported(
            "GitBucket takes general comments only; it has no comments on diff lines.".to_owned(),
        ));
    }
    client.require_token("Commenting")?;
    let repo = RepoKey::parse(key)?;
    let request = client
        .rest(Method::POST, &format!("{}/comments", repo.issue_path(number)))
        .json(&json!({ "body": new.body }));
    let created: CommentDto = http::json(request).await?;
    Ok(thread(created))
}

pub(crate) fn refuse_reply() -> ProviderError {
    ProviderError::Unsupported(
        "GitBucket comments take no replies; add a new comment instead.".to_owned(),
    )
}

pub(crate) async fn edit(
    client: &GitBucketClient,
    key: &str,
    thread_id: &str,
    comment_id: &str,
    body: &str,
) -> Result<ThreadComment> {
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

/// Edit and delete for the comments this provider listed; nothing for threads the app made up
/// while a post is on its way.
pub(crate) fn actions(thread: &ReviewThread) -> CommentActions {
    if thread.id.starts_with(THREAD_PREFIX) {
        CommentActions::EDIT_AND_DELETE
    } else {
        CommentActions::NONE
    }
}

/// `#comment-{id}`, the anchor GitBucket's pull request page gives each comment.
pub(crate) fn page_suffix(thread: &ReviewThread) -> Option<String> {
    let id = thread.id.strip_prefix(THREAD_PREFIX)?;
    Some(format!("#comment-{id}"))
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
