//! One pull request: its detail, its change fingerprint, opening, editing, declining and the draft
//! state. The lists are `units.rs`, votes and reviewers `review.rs`, merging `merge.rs`, the rows'
//! checks and line counts `statuses.rs`.
//!
//! Changing an open pull request is one `PUT` of the pull request (documented: "Mutates the
//! specified pull request ... Only open pull requests can be mutated"). Which fields a `PUT` keeps
//! when it leaves them out is not documented; reviewers left out are dropped (reported by users,
//! not by Atlassian). So every change reads the pull request first and sends back its title,
//! description, destination and reviewers with the change ([`put`]). The description is written as
//! `summary.raw`, the field the schema names for it.

pub(crate) mod merge;
pub(crate) mod review;
pub(crate) mod statuses;
pub(crate) mod units;

use reqwest::Method;
use review_core::{
    Fingerprint, NewPullRequest, PullRequestDetail, PullRequestEdit, PullRequestRevision,
    PullRequestState, Result,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::client::{BitbucketClient, Head, RepoKey};
use crate::comments;
use crate::dto::PullRequestDto;
use crate::mapping;

/// The head of `dto` (`client::Head`).
pub(crate) fn head_of(dto: &PullRequestDto) -> Head {
    Head { sha: dto.source.hash(), branch: dto.source.branch_name() }
}

/// The pull request as Bitbucket answers it; its head is kept for the row checks.
pub(crate) async fn fetch(
    client: &BitbucketClient,
    key: &str,
    number: u64,
) -> Result<PullRequestDto> {
    let repo = RepoKey::parse(key)?;
    let dto: PullRequestDto = client.get_json(&repo.pull_path(number), &[]).await?;
    client.remember_head(key, number, head_of(&dto));
    Ok(dto)
}

/// The detail, with the merge state of an open pull request (`merge.rs`).
pub(crate) async fn detail(
    client: &BitbucketClient,
    key: &str,
    number: u64,
) -> Result<PullRequestDetail> {
    let mut detail = mapping::detail(fetch(client, key, number).await?, key, client.web_root());
    if detail.summary.state == PullRequestState::Open {
        detail.merge_status = merge::merge_status(client, key, number).await;
    }
    Ok(detail)
}

/// The fingerprint the open page polls: the pull request and its comments, never the mergeability
/// checks, whose own rate limit a poll would spend (`merge.rs`).
pub(crate) async fn revision(
    client: &BitbucketClient,
    key: &str,
    number: u64,
) -> Result<PullRequestRevision> {
    let (dto, comments) =
        tokio::try_join!(fetch(client, key, number), comments::list(client, key, number))?;
    let mut fingerprint = Fingerprint::default();
    fingerprint
        .add(&dto.title)
        .add(dto.summary.as_ref().and_then(|text| text.raw.as_deref()))
        .add(&dto.state)
        .add(dto.draft)
        .add(dto.updated_on)
        .add(dto.comment_count)
        .add(dto.destination.hash());
    for account in &dto.reviewers {
        fingerprint.add(&account.uuid);
    }
    for participant in &dto.participants {
        let uuid = participant.user.as_ref().and_then(|user| user.uuid.as_deref());
        fingerprint.add(uuid).add(mapping::vote(participant));
    }
    for comment in &comments {
        fingerprint
            .add(comment.id)
            .add(comment.updated_on)
            .add(comment.deleted)
            .add(comment.resolution.is_some());
    }
    Ok(PullRequestRevision { head_sha: dto.source.hash(), marker: fingerprint.finish() })
}

/// `POST /pullrequests` with the branches of `key`, title, description and draft (documented
/// fields of `pullrequest`).
pub(crate) async fn create(
    client: &BitbucketClient,
    key: &str,
    pull_request: &NewPullRequest,
) -> Result<u64> {
    #[derive(Deserialize)]
    struct Created {
        id: u64,
    }
    client.require_token("Opening a pull request")?;
    let repo = RepoKey::parse(key)?;
    let body = json!({
        "title": pull_request.title,
        "source": { "branch": { "name": pull_request.source_branch } },
        "destination": { "branch": { "name": pull_request.target_branch } },
        "summary": { "raw": pull_request.description },
        "draft": pull_request.is_draft,
    });
    let path = format!("{}/pullrequests", repo.path());
    let created: Created = client.json(client.request(Method::POST, &path).json(&body)).await?;
    Ok(created.id)
}

/// What a [`put`] changes; `None` keeps the part as the pull request has it.
#[derive(Debug, Default)]
pub(crate) struct Change<'a> {
    pub title: Option<&'a str>,
    pub description: Option<&'a str>,
    pub target_branch: Option<&'a str>,
    /// The reviewers' uuids, the whole list.
    pub reviewers: Option<Vec<String>>,
    pub draft: Option<bool>,
}

/// Reads the pull request and writes it back with `change` (module doc).
pub(crate) async fn put(
    client: &BitbucketClient,
    key: &str,
    number: u64,
    change: Change<'_>,
) -> Result<()> {
    let current = fetch(client, key, number).await?;
    let repo = RepoKey::parse(key)?;
    let request =
        client.request(Method::PUT, &repo.pull_path(number)).json(&body(&current, change));
    client.unit(request).await
}

/// The `PUT` body: the pull request's title, description, destination and reviewers, with `change`.
fn body(current: &PullRequestDto, change: Change<'_>) -> Value {
    let description = current.summary.as_ref().and_then(|text| text.raw.as_deref());
    let reviewers = change.reviewers.unwrap_or_else(|| {
        current.reviewers.iter().filter_map(|account| account.uuid.clone()).collect()
    });
    let destination = current.destination.branch_name();
    let mut body = json!({
        "title": change.title.unwrap_or(&current.title),
        "summary": { "raw": change.description.or(description).unwrap_or_default() },
        "destination": { "branch": { "name": change.target_branch.unwrap_or(&destination) } },
        "reviewers": reviewers.iter().map(|uuid| json!({ "uuid": uuid })).collect::<Vec<_>>(),
    });
    if let Some(draft) = change.draft {
        body["draft"] = Value::from(draft);
    }
    body
}

pub(crate) async fn edit(
    client: &BitbucketClient,
    key: &str,
    number: u64,
    edit: &PullRequestEdit,
) -> Result<()> {
    client.require_token("Editing the pull request")?;
    if edit.is_empty() {
        return Ok(());
    }
    let change = Change {
        title: edit.title.as_deref(),
        description: edit.description.as_deref(),
        target_branch: edit.target_branch.as_deref(),
        ..Change::default()
    };
    put(client, key, number, change).await
}

/// Marks the pull request a draft or ready: `draft` in the `PUT` body. The schema names `draft` on
/// the pull request and the web page toggles it both ways; that a `PUT` changes it is not
/// documented (assumption to verify live).
pub(crate) async fn set_draft(
    client: &BitbucketClient,
    key: &str,
    number: u64,
    is_draft: bool,
) -> Result<()> {
    client.require_token("Changing the draft state")?;
    put(client, key, number, Change { draft: Some(is_draft), ..Change::default() }).await
}

/// `POST /decline`: Bitbucket's close.
pub(crate) async fn decline(client: &BitbucketClient, key: &str, number: u64) -> Result<()> {
    client.require_token("Declining the pull request")?;
    let repo = RepoKey::parse(key)?;
    let path = format!("{}/decline", repo.pull_path(number));
    client.unit(client.request(Method::POST, &path)).await
}
