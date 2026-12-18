//! The conversation of a pull request: Bitbucket's comments, general or on a diff line, with their
//! replies.
//!
//! - `GET …/comments` lists every comment, oldest first (documented "in chronological order"),
//!   paged, at most [`MAX_COMMENTS`] (ours). A comment without `parent` opens a thread; a reply
//!   names its parent, which may be a reply itself, so each comment joins the thread of its topmost
//!   ancestor. The thread's id is that top comment's id, which `…/resolve` takes ("403 if the
//!   comment is not a top-level comment").
//! - Left out: deleted comments (`deleted`), whose thread stays while a reply lives, and pending
//!   ones (`pending`, the author's unpublished drafts).
//! - Anchors: `inline.from` counts in the old file and `inline.to` in the new one; a range starts
//!   at `start_from`/`start_to`. They map as they are: an added line has `to` only, a removed line
//!   `from` only. A comment whose `inline` names no line (a comment on a whole file) shows as a
//!   general comment.
//! - A new line comment sends `to` for a line of the new file (an added or unchanged line) and
//!   `from` for a removed one, and the range's start on the same side. Which lines take a comment
//!   and what Bitbucket answers for others is not documented (assumption to verify live: an
//!   unchanged line by its new number).
//! - Resolved: the top comment's `resolution`; `POST …/resolve` resolves (409 when it already is,
//!   taken as done), `DELETE …/resolve` reopens. The user's own comments are edited (`PUT`) and
//!   deleted (`DELETE`); their page anchor is `#comment-{id}`.

use std::collections::HashMap;

use reqwest::Method;
use review_core::provider::CommentActions;
use review_core::{
    DiffSide, LineRange, NewThread, ProviderError, Result, ReviewThread, ThreadAnchor,
    ThreadComment, ThreadStatus,
};
use serde_json::{Value, json};

use crate::client::{BitbucketClient, RepoKey};
use crate::dto::{CommentDto, InlineDto};
use crate::mapping;

/// Comments of one pull request read at most: our own number.
pub(crate) const MAX_COMMENTS: usize = 2_000;

/// Every comment of the pull request as Bitbucket lists it.
pub(crate) async fn list(
    client: &BitbucketClient,
    key: &str,
    number: u64,
) -> Result<Vec<CommentDto>> {
    let repo = RepoKey::parse(key)?;
    let path = format!("{}/comments", repo.pull_path(number));
    let query = [("pagelen", "100".to_owned())];
    Ok(client.pages::<CommentDto>(&path, &query, MAX_COMMENTS).await?.items)
}

pub(crate) async fn threads(
    client: &BitbucketClient,
    key: &str,
    number: u64,
) -> Result<Vec<ReviewThread>> {
    Ok(group(list(client, key, number).await?))
}

/// The threads of `comments` (module doc), oldest first, comments inside oldest first.
pub(crate) fn group(comments: Vec<CommentDto>) -> Vec<ReviewThread> {
    let comments: Vec<CommentDto> =
        comments.into_iter().filter(|comment| !comment.pending).collect();
    let parents: HashMap<u64, Option<u64>> = comments
        .iter()
        .map(|comment| (comment.id, comment.parent.as_ref().map(|parent| parent.id)))
        .collect();
    let root_of = |mut id: u64| {
        // A parent chain is at most as long as the list; a cycle stops there.
        for _ in 0..parents.len() {
            match parents.get(&id) {
                Some(Some(parent)) if parents.contains_key(parent) => id = *parent,
                _ => break,
            }
        }
        id
    };
    let mut threads: Vec<(u64, Option<CommentDto>, Vec<CommentDto>)> = Vec::new();
    for comment in comments {
        let root = root_of(comment.id);
        if !threads.iter().any(|(id, _, _)| *id == root) {
            threads.push((root, None, Vec::new()));
        }
        let Some((_, top, replies)) = threads.iter_mut().find(|(id, _, _)| *id == root) else {
            continue;
        };
        if comment.id == root {
            *top = Some(comment);
        } else {
            replies.push(comment);
        }
    }
    threads.into_iter().filter_map(|(id, top, replies)| thread(id, top, replies)).collect()
}

/// One thread from its top comment (when listed) and its replies; `None` when nothing in it lives.
fn thread(id: u64, top: Option<CommentDto>, replies: Vec<CommentDto>) -> Option<ReviewThread> {
    let status = match top.as_ref().and_then(|top| top.resolution.as_ref()) {
        Some(_) => ThreadStatus::Resolved,
        None => ThreadStatus::Active,
    };
    let anchor = top.as_ref().and_then(|top| top.inline.as_ref()).and_then(anchor);
    let mut comments: Vec<ThreadComment> =
        top.into_iter().chain(replies).filter(|comment| !comment.deleted).map(comment).collect();
    if comments.is_empty() {
        return None;
    }
    comments.sort_by_key(|comment| comment.created_at);
    Some(ReviewThread {
        id: id.to_string(),
        status,
        anchor,
        is_outdated: false,
        origin: None,
        is_system: false,
        can_reply: true,
        can_resolve: true,
        comments,
    })
}

/// The anchor of a line comment (module doc); `None` for one on a whole file.
fn anchor(inline: &InlineDto) -> Option<ThreadAnchor> {
    if inline.path.is_empty() || (inline.from.is_none() && inline.to.is_none()) {
        return None;
    }
    let has_range = inline.start_from.is_some() || inline.start_to.is_some();
    let range = has_range.then(|| LineRange {
        start_old_line: inline.start_from,
        start_new_line: inline.start_to,
        side: if inline.start_to.is_some() { DiffSide::New } else { DiffSide::Old },
        detail: None,
    });
    Some(ThreadAnchor {
        path: inline.path.clone(),
        old_path: None,
        old_line: inline.from,
        new_line: inline.to,
        range,
    })
}

/// An unedited comment names its creation as its update; only a later one is an edit.
pub(crate) fn comment(dto: CommentDto) -> ThreadComment {
    ThreadComment {
        id: dto.id.to_string(),
        author: dto.user.map(mapping::user).unwrap_or_default(),
        body: dto.content.and_then(|content| content.raw).unwrap_or_default(),
        created_at: dto.created_on,
        updated_at: dto.updated_on.filter(|updated| *updated != dto.created_on),
    }
}

/// The `inline` of a new comment on `anchor` (module doc).
fn inline(anchor: &ThreadAnchor) -> Result<Value> {
    let side = match (&anchor.range, anchor.new_line) {
        (Some(range), _) => range.side,
        (None, Some(_)) => DiffSide::New,
        (None, None) => DiffSide::Old,
    };
    let line = anchor.line_in(side).or(anchor.new_line).or(anchor.old_line).ok_or_else(|| {
        ProviderError::Local(format!("A comment on {} needs a line.", anchor.path))
    })?;
    let start = anchor
        .range
        .as_ref()
        .and_then(|range| range.start_line_in(side))
        .filter(|start| *start != line);
    let (line_field, start_field) = match side {
        DiffSide::New => ("to", "start_to"),
        DiffSide::Old => ("from", "start_from"),
    };
    let mut inline = json!({ "path": anchor.path, line_field: line });
    if let Some(start) = start {
        inline[start_field] = Value::from(start);
    }
    Ok(inline)
}

pub(crate) async fn create(
    client: &BitbucketClient,
    key: &str,
    number: u64,
    new: &NewThread,
) -> Result<ReviewThread> {
    client.require_token("Commenting")?;
    let mut body = json!({ "content": { "raw": new.body } });
    if let Some(anchor) = &new.anchor {
        body["inline"] = inline(anchor)?;
    }
    let created = post(client, key, number, &body).await?;
    let id = created.id;
    thread(id, Some(created), Vec::new()).ok_or_else(|| {
        ProviderError::Decode("Bitbucket answered the comment as deleted".to_owned())
    })
}

pub(crate) async fn reply(
    client: &BitbucketClient,
    key: &str,
    number: u64,
    thread_id: &str,
    body: &str,
) -> Result<ThreadComment> {
    client.require_token("Replying")?;
    let parent = comment_id(thread_id)?;
    let body = json!({ "content": { "raw": body }, "parent": { "id": parent } });
    Ok(comment(post(client, key, number, &body).await?))
}

async fn post(
    client: &BitbucketClient,
    key: &str,
    number: u64,
    body: &Value,
) -> Result<CommentDto> {
    let repo = RepoKey::parse(key)?;
    let path = format!("{}/comments", repo.pull_path(number));
    client.json(client.request(Method::POST, &path).json(body)).await
}

pub(crate) async fn set_status(
    client: &BitbucketClient,
    key: &str,
    number: u64,
    thread_id: &str,
    status: ThreadStatus,
) -> Result<()> {
    client.require_token("Resolving threads")?;
    let path = format!("{}/resolve", comment_path(key, number, thread_id)?);
    match status {
        ThreadStatus::Resolved => match client.unit(client.request(Method::POST, &path)).await {
            Err(ProviderError::Status { status: 409, .. }) => Ok(()),
            done => done,
        },
        ThreadStatus::Active => client.unit(client.request(Method::DELETE, &path)).await,
    }
}

pub(crate) async fn edit(
    client: &BitbucketClient,
    key: &str,
    number: u64,
    comment_id: &str,
    body: &str,
) -> Result<ThreadComment> {
    client.require_token("Editing comments")?;
    let path = comment_path(key, number, comment_id)?;
    let request = client.request(Method::PUT, &path).json(&json!({ "content": { "raw": body } }));
    Ok(comment(client.json(request).await?))
}

pub(crate) async fn delete(
    client: &BitbucketClient,
    key: &str,
    number: u64,
    comment_id: &str,
) -> Result<()> {
    client.require_token("Deleting comments")?;
    let path = comment_path(key, number, comment_id)?;
    client.unit(client.request(Method::DELETE, &path)).await
}

fn comment_id(id: &str) -> Result<u64> {
    id.parse().map_err(|_| ProviderError::Local(format!("'{id}' is not a Bitbucket comment.")))
}

fn comment_path(key: &str, number: u64, id: &str) -> Result<String> {
    let repo = RepoKey::parse(key)?;
    Ok(format!("{}/comments/{}", repo.pull_path(number), comment_id(id)?))
}

/// Edit and delete for the comments this provider listed; nothing for threads the app made up
/// while a post is on its way.
pub(crate) fn actions(thread: &ReviewThread) -> CommentActions {
    if comment_id(&thread.id).is_ok() {
        CommentActions::EDIT_AND_DELETE
    } else {
        CommentActions::NONE
    }
}

pub(crate) fn page_suffix(thread: &ReviewThread) -> Option<String> {
    comment_id(&thread.id).ok().map(|id| format!("#comment-{id}"))
}
