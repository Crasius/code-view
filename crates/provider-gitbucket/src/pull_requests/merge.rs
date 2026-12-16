//! Merging a pull request.
//!
//! `PUT /repos/o/r/pulls/{n}/merge` reads `sha`, `merge_method` (`merge`, `squash`, `rebase`) and
//! `commit_message` (`MergeAPullRequest`; `commit_title` is not used), and fails on an empty body,
//! so a body is always sent. GitBucket 4.48.0 answers every merge with HTTP 200 and an envelope
//! `{"status": <the real status>, "body": "<JSON as a string>", "headers": {}}`: 200 inside for a
//! merge, 405 for a closed pull request or a failed merge, 409 for a conflict or (later versions)
//! a moved head. A later version may answer the real status directly, so [`outcome`] reads both
//! with one mapping.
//!
//! The guard: 4.48.0 does not honour `sha` (a wrong one still merged, measured), so the head is
//! compared with the reviewed one first, one `GET`, and `sha` goes along for versions that check
//! it. A 409 is a moved head only when the head moved; otherwise it is a conflict.

// RS-DONT-04: reads the host's answers, so indexing is checked here.
#![warn(clippy::string_slice, clippy::indexing_slicing)]

use reqwest::Method;
use review_core::{MergeOptions, MergeStrategy, ProviderError, Result, http};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::client::GitBucketClient;
use crate::mapping::head_is_in_base_repository;
use crate::pull_requests;
use crate::repo_key::{RepoKey, encode_branch};

/// What a conflict reads as: GitBucket's own 409 text names a moved head for both causes.
const CONFLICT: &str = r#"{"message":"The source branch conflicts with the target branch. Resolve the conflicts, then merge again."}"#;

pub(crate) async fn merge(
    client: &GitBucketClient,
    key: &str,
    number: u64,
    options: &MergeOptions,
) -> Result<()> {
    client.require_token("Merging")?;
    let repo = RepoKey::parse(key)?;
    let method = merge_method(options.strategy)?;
    let pull = pull_requests::fetch(client, &repo, number).await?;
    if pull.head.sha != options.head_sha {
        return Err(ProviderError::HeadMoved);
    }
    let path = format!("{}/merge", repo.pull_path(number));
    let request = client.rest(Method::PUT, &path).json(&body(options, method));
    let answer = match http::fetch(request).await {
        Ok(fetched) => {
            let text = String::from_utf8_lossy(&fetched.bytes).into_owned();
            unwrap_envelope(200, text)
        }
        Err(ProviderError::Status { status, body, .. }) => (status, body),
        Err(error) => return Err(error),
    };
    match outcome(answer, &path) {
        Err(ProviderError::Status { status: 409, .. }) => {
            let head = pull_requests::fetch(client, &repo, number).await?.head.sha;
            let conflict = ProviderError::Status { status: 409, path, body: CONFLICT.to_owned() };
            return Err(if head == options.head_sha { conflict } else { ProviderError::HeadMoved });
        }
        result => result?,
    }
    if options.delete_source_branch && head_is_in_base_repository(&pull) {
        delete_branch(client, &repo, &pull.head.name).await?;
    }
    Ok(())
}

fn merge_method(strategy: MergeStrategy) -> Result<&'static str> {
    match strategy {
        MergeStrategy::Merge => Ok("merge"),
        MergeStrategy::Squash => Ok("squash"),
        MergeStrategy::Rebase => Ok("rebase"),
        MergeStrategy::SemiLinear => Err(ProviderError::Unsupported(
            "GitBucket has no semi-linear merge; pick a merge commit, squash or rebase.".to_owned(),
        )),
    }
}

/// `sha`, `merge_method` and, for a strategy that writes a commit, the whole message.
fn body(options: &MergeOptions, method: &str) -> Value {
    let message = options.commit_message.as_deref().map(str::trim).filter(|text| !text.is_empty());
    match message.filter(|_| options.strategy.takes_message()) {
        Some(message) => {
            json!({ "sha": options.head_sha, "merge_method": method, "commit_message": message })
        }
        None => json!({ "sha": options.head_sha, "merge_method": method }),
    }
}

/// The envelope's status and inner body when `text` is one, else `status` and `text` as they are.
fn unwrap_envelope(status: u16, text: String) -> (u16, String) {
    #[derive(Deserialize)]
    struct Envelope {
        status: u16,
        body: String,
    }
    match serde_json::from_str::<Envelope>(&text) {
        Ok(envelope) => (envelope.status, envelope.body),
        Err(_) => (status, text),
    }
}

/// A 2xx merged; anything else is the host's refusal with its own message, a 405 ("Pull Request
/// is not mergeable, Closed") and a 409 included.
fn outcome((status, body): (u16, String), path: &str) -> Result<()> {
    if (200..300).contains(&status) {
        return Ok(());
    }
    Err(ProviderError::Status { status, path: path.to_owned(), body })
}

/// `DELETE /git/refs/heads/{branch}`: 204, or 422 when the ref is gone or the delete failed; a
/// failed delete counts only while `GET /git/ref/heads/{branch}` still finds it (404 once gone).
async fn delete_branch(client: &GitBucketClient, repo: &RepoKey<'_>, branch: &str) -> Result<()> {
    let encoded = encode_branch(branch);
    let path = format!("{}/git/refs/heads/{encoded}", repo.api_path());
    let Err(error) = http::unit(client.rest(Method::DELETE, &path)).await else {
        return Ok(());
    };
    let lookup = format!("{}/git/ref/heads/{encoded}", repo.api_path());
    match http::unit(client.rest(Method::GET, &lookup)).await {
        Err(ProviderError::Status { status: 404, .. }) => Ok(()),
        _ => Err(error),
    }
}
