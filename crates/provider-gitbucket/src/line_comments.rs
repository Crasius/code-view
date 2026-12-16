//! Comments on a pull request's diff lines, which GitBucket's API lacks: read from the
//! conversation page ([`conversation`]) and written with the forms its diff uses (measured on
//! 4.48.0, the prefix instance and master), with the connection's web session
//! ([`crate::web::session::WebSession`]).
//!
//! - Reading: the page lists the line comments of the pull request's commits grouped as GitBucket
//!   shows them, by file and original line, and the comments on a whole commit. Each group is a
//!   thread `line:{first comment id}` anchored where its newest comment on the head commit sits
//!   now; a group with none there is outdated, anchored at its line on the older commit. A comment
//!   on a whole commit is a thread `commit:{id}` without an anchor. Read without a session where
//!   the repository is public (and the server lets visitors in); without a password on a private
//!   one, the page is not read and only the general comments show. A public page read without a
//!   session shows the same comments.
//! - Times: the server writes local times without a zone; the description's time against the API's
//!   opening gives its offset ([`conversation::server_offset`]).
//! - Bodies: the page shows them rendered; Code View shows them written back as Markdown
//!   ([`crate::web::markdown`]). The user's own comments, which they may edit, show their own
//!   Markdown from their editor (`commit_comments/_data/{id}?dataType=html`, about 48 KB), asked
//!   once per comment and rendering and kept ([`GitBucketClient::source`]).
//! - Writing: `POST /{o}/{r}/commit/{head}/comment/_data/new` with `fileName`, `oldLineNumber`,
//!   `newLineNumber`, `content`, `issueId` and `diff` (the commented line as GitBucket's diff saves
//!   it, read from the file through the API; left out when that read fails) answers the new
//!   comment's markup. GitBucket comments on single lines: a range goes on its last line. A reply
//!   is a new comment on the thread's current line, as the page's "Reply" writes one; an outdated
//!   thread takes none, as on the page. `commit_comments/edit/{id}` (`content`) and
//!   `commit_comments/delete/{id}` change the author's own; GitBucket answers 401 for anyone else's
//!   (a repository owner's excepted).

// RS-DONT-04: reads the host's pages, so indexing is checked here.
#![warn(clippy::string_slice, clippy::indexing_slicing)]

use reqwest::{Method, Url};
use review_core::http::image::may_carry_credentials;
use review_core::{
    ProviderError, Result, ReviewThread, ThreadAnchor, ThreadComment, ThreadStatus, http,
};
use serde_json::json;
use time::{OffsetDateTime, UtcOffset};
use urlencoding::encode;

use crate::client::GitBucketClient;
use crate::dto::PullRequestDto;
use crate::pull_requests::{self, web::page_path};
use crate::repo_key::RepoKey;
use crate::web::conversation::{self, PageComment, PageThread, Place};
use crate::web::session::{Ask, needs_password, require_password};

/// Thread ids: a group of line comments by its first comment, and a comment on a whole commit.
pub(crate) const LINE_PREFIX: &str = "line:";
pub(crate) const COMMIT_PREFIX: &str = "commit:";

/// Whether the connection's web pages may be asked with its session at all: over https, or on
/// this computer.
pub(crate) fn can_use_web(client: &GitBucketClient) -> bool {
    Url::parse(client.web_root()).is_ok_and(|url| may_carry_credentials(&url))
}

/// The page's threads (module doc); none where the page cannot be read without a password.
pub(crate) async fn threads(
    client: &GitBucketClient,
    key: &str,
    number: u64,
) -> Result<Vec<ReviewThread>> {
    let repo = RepoKey::parse(key)?;
    let Some(read) = read(client, &repo, number).await? else {
        return Ok(Vec::new());
    };
    let mut threads = Vec::with_capacity(read.threads.len());
    for page in read.threads {
        threads.push(thread(client, &repo, page, read.offset).await?);
    }
    Ok(threads)
}

/// What one reading of the conversation page brought.
struct Read {
    threads: Vec<PageThread>,
    offset: UtcOffset,
}

async fn read(client: &GitBucketClient, repo: &RepoKey<'_>, number: u64) -> Result<Option<Read>> {
    if !can_use_web(client) {
        return Ok(None);
    }
    if client.has_token() {
        // Names the signed-in user, whose comments show their own Markdown.
        client.me().await?;
    }
    let path = page_path(repo, number);
    let ask = Ask { path: &path, form: None, is_hidden_without_session: false };
    let (answer, pull) = tokio::try_join!(
        async {
            match client.session().send(client, &ask).await {
                Ok(answer) => Ok(Some(answer)),
                Err(error) if needs_password(&error) => Ok(None),
                Err(error) => Err(error),
            }
        },
        pull_requests::fetch(client, repo, number),
    )?;
    let Some(answer) = answer else {
        return Ok(None);
    };
    let page = conversation::parse(&answer.body, &origin(client))?;
    let offset = conversation::server_offset(page.opened_at, pull.created_at);
    Ok(Some(Read { threads: page.threads, offset }))
}

async fn thread(
    client: &GitBucketClient,
    repo: &RepoKey<'_>,
    page: PageThread,
    offset: UtcOffset,
) -> Result<ReviewThread> {
    let first = page.comments.first().ok_or_else(|| {
        ProviderError::Decode("GitBucket's page named a conversation without comments".to_owned())
    })?;
    let first_id = first.id;
    let current = page
        .comments
        .iter()
        .rev()
        .find_map(|comment| comment.place.as_ref().filter(|place| place.is_current));
    let shown = current.or(first.place.as_ref());
    let (id, anchor) = match shown {
        Some(place) => (format!("{LINE_PREFIX}{first_id}"), Some(anchor(place))),
        None => (format!("{COMMIT_PREFIX}{first_id}"), None),
    };
    let is_outdated = anchor.is_some() && current.is_none();
    let mut comments = Vec::with_capacity(page.comments.len());
    for comment in page.comments {
        comments.push(thread_comment(client, repo, comment, offset).await?);
    }
    Ok(ReviewThread {
        id,
        status: ThreadStatus::Active,
        // Replies are forms, which need the password; a public page reads without it.
        can_reply: anchor.is_some() && !is_outdated && client.connection().password().is_some(),
        anchor,
        is_outdated,
        origin: None,
        is_system: false,
        can_resolve: false,
        comments,
    })
}

fn anchor(place: &Place) -> ThreadAnchor {
    ThreadAnchor {
        path: place.file.clone(),
        old_path: None,
        old_line: place.old_line,
        new_line: place.new_line,
        range: None,
    }
}

async fn thread_comment(
    client: &GitBucketClient,
    repo: &RepoKey<'_>,
    comment: PageComment,
    offset: UtcOffset,
) -> Result<ThreadComment> {
    let author = client.person(&comment.author).await;
    let is_mine = client.known_login().is_some_and(|me| me.eq_ignore_ascii_case(&comment.author));
    let body = if is_mine { own_source(client, repo, &comment).await? } else { comment.body };
    Ok(ThreadComment {
        id: comment.id.to_string(),
        author,
        body,
        created_at: comment.time.assume_offset(offset).to_offset(UtcOffset::UTC),
        updated_at: None,
    })
}

/// The user's own comment's Markdown: kept, or read from its editor; the page's when the editor
/// cannot be read (no password).
async fn own_source(
    client: &GitBucketClient,
    repo: &RepoKey<'_>,
    comment: &PageComment,
) -> Result<String> {
    if let Some(source) = client.source(comment.id, &comment.body) {
        return Ok(source);
    }
    let path = format!(
        "/{}/{}/commit_comments/_data/{}?dataType=html",
        encode(repo.owner),
        encode(repo.name),
        comment.id
    );
    let ask = Ask { path: &path, form: None, is_hidden_without_session: false };
    let page = match client.session().send(client, &ask).await {
        Ok(answer) => answer.body,
        Err(error) if needs_password(&error) => return Ok(comment.body.clone()),
        Err(error) => return Err(error),
    };
    let source = conversation::parse_source(&page).ok_or_else(|| {
        ProviderError::Decode("GitBucket's comment editor has no text field".to_owned())
    })?;
    client.keep_source(comment.id, comment.body.clone(), source.clone());
    Ok(source)
}

/// A comment on the line `anchor` names (its last line for a range), on the head commit, and the
/// thread it is in: GitBucket groups it with the comments already on that line, so the page is
/// read again for the thread as it shows it.
pub(crate) async fn create(
    client: &GitBucketClient,
    key: &str,
    number: u64,
    anchor: &ThreadAnchor,
    body: &str,
) -> Result<ReviewThread> {
    client.require_token("Commenting on lines")?;
    require_password(client)?;
    let repo = RepoKey::parse(key)?;
    let pull = pull_requests::fetch(client, &repo, number).await?;
    let place = Place {
        file: anchor.path.clone(),
        old_line: anchor.old_line,
        new_line: anchor.new_line,
        is_current: true,
    };
    let comment = post(client, &repo, &pull, &place, body).await?;
    let id = format!("{LINE_PREFIX}{}", comment.id);
    let read = read(client, &repo, number).await?.ok_or_else(|| gone(&id))?;
    let page = read
        .threads
        .into_iter()
        .find(|thread| thread.comments.iter().any(|shown| shown.id.to_string() == comment.id))
        .ok_or_else(|| gone(&id))?;
    thread(client, &repo, page, read.offset).await
}

/// A new comment on the current line of thread `thread_id` (module doc), found by any of its
/// comments: a thread whose first comment was deleted keeps its place.
pub(crate) async fn reply(
    client: &GitBucketClient,
    key: &str,
    number: u64,
    thread_id: &str,
    body: &str,
) -> Result<ThreadComment> {
    client.require_token("Replying")?;
    require_password(client)?;
    let named = id_in(thread_id, LINE_PREFIX)?;
    let repo = RepoKey::parse(key)?;
    let read = read(client, &repo, number).await?.ok_or_else(|| {
        ProviderError::Unsupported(
            "Replies on GitBucket need your GitBucket password: add it in the connection's sign-in step."
                .to_owned(),
        )
    })?;
    let thread = read
        .threads
        .into_iter()
        .find(|thread| thread.comments.iter().any(|comment| comment.id == named))
        .ok_or_else(|| gone(thread_id))?;
    let place = thread
        .comments
        .into_iter()
        .rev()
        .find_map(|comment| comment.place.filter(|place| place.is_current))
        .ok_or_else(|| {
            ProviderError::Unsupported(
                "GitBucket takes replies only on comments of the pull request's latest commit."
                    .to_owned(),
            )
        })?;
    let pull = pull_requests::fetch(client, &repo, number).await?;
    post(client, &repo, &pull, &place, body).await
}

/// Posts `body` on `place` of the head commit and returns the comment GitBucket made.
async fn post(
    client: &GitBucketClient,
    repo: &RepoKey<'_>,
    pull: &PullRequestDto,
    place: &Place,
    body: &str,
) -> Result<ThreadComment> {
    let number = pull.number.to_string();
    let old_line = place.old_line.map(|line| line.to_string());
    let new_line = place.new_line.map(|line| line.to_string());
    let saved = saved_line(client, repo, pull, place).await;
    let mut form: Vec<(&str, &str)> =
        vec![("fileName", &place.file), ("content", body), ("issueId", &number)];
    if let Some(line) = &old_line {
        form.push(("oldLineNumber", line));
    }
    if let Some(line) = &new_line {
        form.push(("newLineNumber", line));
    }
    if let Some(saved) = &saved {
        form.push(("diff", saved));
    }
    let path = format!(
        "/{}/{}/commit/{}/comment/_data/new",
        encode(repo.owner),
        encode(repo.name),
        encode(&pull.head.sha)
    );
    let ask = Ask { path: &path, form: Some(&form), is_hidden_without_session: false };
    let answer = client.session().send(client, &ask).await?;
    let created = conversation::parse_created(&answer.body, &origin(client))?;
    client.keep_source(created.id, created.body.clone(), body.to_owned());
    Ok(ThreadComment {
        id: created.id.to_string(),
        author: client.me().await?,
        body: body.to_owned(),
        // GitBucket stamps the comment as it answers; the page's time names no zone.
        created_at: OffsetDateTime::now_utc(),
        updated_at: None,
    })
}

/// The commented line as GitBucket's own diff saves it with a comment (`[{newLine, oldLine, type,
/// text}]`, numbers as text), read from the file at the head (a new or unchanged line) or the base
/// commit (a deleted line) through the API; `None` when the file cannot be read.
async fn saved_line(
    client: &GitBucketClient,
    repo: &RepoKey<'_>,
    pull: &PullRequestDto,
    place: &Place,
) -> Option<String> {
    let (commit, line) = match (place.old_line, place.new_line) {
        (_, Some(new)) => (&pull.head.sha, new),
        (Some(old), None) => (&pull.base.sha, old),
        (None, None) => return None,
    };
    let file = place
        .file
        .split('/')
        .map(|segment| encode(segment).into_owned())
        .collect::<Vec<_>>()
        .join("/");
    let path = format!("{}/raw/{}/{file}", repo.api_path(), encode(commit));
    let fetched = http::fetch(client.rest(Method::GET, &path)).await.ok()?;
    let text = String::from_utf8_lossy(&fetched.bytes);
    let index = usize::try_from(line).ok()?.checked_sub(1)?;
    let text = text.lines().nth(index)?.trim_end_matches('\r');
    let kind = match (place.old_line, place.new_line) {
        (Some(_), Some(_)) => "equal",
        (None, Some(_)) => "insert",
        _ => "delete",
    };
    let line = json!({
        "oldLine": place.old_line.map(|line| line.to_string()),
        "newLine": place.new_line.map(|line| line.to_string()),
        "type": kind,
        "text": text,
    });
    Some(json!([line]).to_string())
}

/// Replaces the body of the user's comment `comment_id` and returns it as the page now shows it.
pub(crate) async fn edit(
    client: &GitBucketClient,
    key: &str,
    number: u64,
    thread_id: &str,
    comment_id: &str,
    body: &str,
) -> Result<ThreadComment> {
    client.require_token("Editing comments")?;
    require_password(client)?;
    let id = comment_in(thread_id, comment_id)?;
    let repo = RepoKey::parse(key)?;
    let path = format!("/{}/{}/commit_comments/edit/{id}", encode(repo.owner), encode(repo.name));
    let form = [("content", body)];
    let ask = Ask { path: &path, form: Some(&form), is_hidden_without_session: false };
    client.session().send(client, &ask).await?;
    let read = read(client, &repo, number).await?.ok_or_else(|| gone(thread_id))?;
    let comment = read
        .threads
        .into_iter()
        .flat_map(|thread| thread.comments)
        .find(|comment| comment.id == id)
        .ok_or_else(|| gone(thread_id))?;
    client.keep_source(id, comment.body.clone(), body.to_owned());
    thread_comment(client, &repo, comment, read.offset).await
}

/// Deletes the user's comment `comment_id`.
pub(crate) async fn delete(
    client: &GitBucketClient,
    key: &str,
    thread_id: &str,
    comment_id: &str,
) -> Result<()> {
    client.require_token("Deleting comments")?;
    require_password(client)?;
    let id = comment_in(thread_id, comment_id)?;
    let repo = RepoKey::parse(key)?;
    let path = format!("/{}/{}/commit_comments/delete/{id}", encode(repo.owner), encode(repo.name));
    let ask = Ask { path: &path, form: Some(&[]), is_hidden_without_session: false };
    client.session().send(client, &ask).await.map(drop)
}

/// The number after `prefix` in `thread_id`.
fn id_in(thread_id: &str, prefix: &str) -> Result<u64> {
    thread_id.strip_prefix(prefix).and_then(|id| id.parse().ok()).ok_or_else(|| {
        ProviderError::Local(format!("'{thread_id}' is not a GitBucket line comment."))
    })
}

/// `comment_id` as a number, in a thread of line or commit comments.
fn comment_in(thread_id: &str, comment_id: &str) -> Result<u64> {
    let is_ours = thread_id.starts_with(LINE_PREFIX) || thread_id.starts_with(COMMIT_PREFIX);
    comment_id.parse().ok().filter(|_| is_ours).ok_or_else(|| {
        ProviderError::Local(format!("'{comment_id}' is not a GitBucket line comment."))
    })
}

fn gone(thread_id: &str) -> ProviderError {
    ProviderError::Status {
        status: 404,
        path: thread_id.to_owned(),
        body: r#"{"message":"The comment is no longer on GitBucket's pull request page."}"#
            .to_owned(),
    }
}

/// `scheme://host[:port]` of the web root, which resolves the page's `/…` addresses.
fn origin(client: &GitBucketClient) -> String {
    Url::parse(client.web_root())
        .map_or_else(|_| client.web_root().to_owned(), |url| url.origin().ascii_serialization())
}
