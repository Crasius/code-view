//! One repository's pull requests, one pull request's detail, and opening, editing, closing and
//! reopening it. Merging is `merge.rs`; the merge state and the draft toggle, which only GitBucket's
//! web pages offer, are `web.rs`, and so are the assignees' changes (`assignees.rs`).
//!
//! `GET /repos/o/r/pulls` reads `state` (`open`, `closed`, `all`), `sort`, `direction`, `author`,
//! `assigned`, `mentioned`, `labels`, `milestone` and `page` (`IssueSearchCondition`); it has no
//! merged filter, so Merged and Closed ask `state=closed` and keep their part by `merged`. Rows come
//! newest activity first (`sort=updated&direction=desc`), so a list cut at its bound keeps an old
//! pull request with new activity. A pull request updated while the walk pages moves to the front
//! and may be read twice (kept once) or, rarely, skipped until the next load (not covered).

pub(crate) mod assignees;
pub(crate) mod merge;
pub(crate) mod units;
pub(crate) mod web;

use reqwest::Method;
use review_core::{
    NewPullRequest, PullRequestDetail, PullRequestEdit, PullRequestState, PullRequestSummary,
    Result, StateFilter, http,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::client::{GitBucketClient, Pages};
use crate::dto::PullRequestDto;
use crate::mapping;
use crate::repo_key::RepoKey;

/// Pages of 25 a repository unit reads at most, 100 rows: our own number, so a busy repository's
/// rows arrive after four requests at most.
pub(crate) const REPOSITORY_PAGES: usize = 4;

/// Which pull requests of a repository a listing asks for beside the state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Filter<'a> {
    All,
    /// `author={login}`: opened by the user.
    AuthoredBy(&'a str),
    /// `assigned={login}`: GitBucket has no reviewers, so a review request is an assignment.
    AssignedTo(&'a str),
}

/// The newest rows of `key` in `state` matching `filter`, at most [`REPOSITORY_PAGES`] pages.
/// The head of every row is kept for its checks (`statuses.rs`).
pub(crate) async fn list_repository(
    client: &GitBucketClient,
    key: &str,
    state: StateFilter,
    filter: Filter<'_>,
) -> Result<Pages<PullRequestSummary>> {
    let repo = RepoKey::parse(key)?;
    let (api_state, keep): (&str, fn(&PullRequestDto) -> bool) = match state {
        StateFilter::Open => ("open", |_| true),
        StateFilter::All => ("all", |_| true),
        StateFilter::Merged => ("closed", |dto| dto.merged),
        StateFilter::Closed => ("closed", |dto| !dto.merged),
    };
    let mut query = vec![
        ("state", api_state.to_owned()),
        ("sort", "updated".to_owned()),
        ("direction", "desc".to_owned()),
    ];
    match filter {
        Filter::All => {}
        Filter::AuthoredBy(login) => query.push(("author", login.to_owned())),
        Filter::AssignedTo(login) => query.push(("assigned", login.to_owned())),
    }
    let path = format!("{}/pulls", repo.api_path());
    let pages = client.pages::<PullRequestDto>(&path, &query, REPOSITORY_PAGES).await?;
    let mut seen = Vec::new();
    let mut items = Vec::new();
    for dto in pages.items {
        if seen.contains(&dto.number) {
            continue;
        }
        seen.push(dto.number);
        client.remember_head(key, dto.number, &dto.head.sha);
        if keep(&dto) {
            items.push(mapping::summary(dto, key));
        }
    }
    Ok(Pages { items, has_more: pages.has_more })
}

/// The pull request as GitBucket answers it; an unknown number is a 404.
pub(crate) async fn fetch(
    client: &GitBucketClient,
    repo: &RepoKey<'_>,
    number: u64,
) -> Result<PullRequestDto> {
    let what = format!("Pull request #{number}");
    let dto: PullRequestDto = client.get_found(&repo.pull_path(number), &what).await?;
    client.remember_head(&format!("{}/{}", repo.owner, repo.name), number, &dto.head.sha);
    Ok(dto)
}

/// The API's detail with the merge state of an open pull request from the merge guide
/// ([`web::merge_status`]), which the API never reports.
pub(crate) async fn detail(
    client: &GitBucketClient,
    key: &str,
    number: u64,
) -> Result<PullRequestDetail> {
    let repo = RepoKey::parse(key)?;
    let mut detail = mapping::detail(fetch(client, &repo, number).await?, key);
    if detail.summary.state == PullRequestState::Open {
        detail.merge_status = web::merge_status(client, &repo, number).await;
    }
    Ok(detail)
}

/// `POST /pulls` with `title, head, base, body, draft` (`CreateAPullRequest`); a head in another
/// repository would be `owner:branch`, the app opens from branches of the same repository.
pub(crate) async fn create(
    client: &GitBucketClient,
    key: &str,
    pull_request: &NewPullRequest,
) -> Result<u64> {
    client.require_token("Opening a pull request")?;
    let repo = RepoKey::parse(key)?;
    let body = json!({
        "title": pull_request.title,
        "head": pull_request.source_branch,
        "base": pull_request.target_branch,
        "body": pull_request.description,
        "draft": pull_request.is_draft,
    });
    let request = client.rest(Method::POST, &format!("{}/pulls", repo.api_path())).json(&body);
    let created: Created = http::json(request).await?;
    Ok(created.number)
}

#[derive(Deserialize)]
struct Created {
    number: u64,
}

/// `PATCH /pulls/{n}` with only what `edit` changes (`UpdateAPullRequest` reads `title`, `body`,
/// `state` and `base`); an empty edit sends nothing.
pub(crate) async fn edit(
    client: &GitBucketClient,
    key: &str,
    number: u64,
    edit: &PullRequestEdit,
) -> Result<()> {
    client.require_token("Editing the pull request")?;
    if edit.is_empty() {
        return Ok(());
    }
    let mut body = json!({});
    if let Some(title) = &edit.title {
        body["title"] = Value::from(title.as_str());
    }
    if let Some(description) = &edit.description {
        body["body"] = Value::from(description.as_str());
    }
    if let Some(target) = &edit.target_branch {
        body["base"] = Value::from(target.as_str());
    }
    patch(client, key, number, &body).await
}

pub(crate) async fn close(client: &GitBucketClient, key: &str, number: u64) -> Result<()> {
    client.require_token("Changing the pull request state")?;
    patch(client, key, number, &json!({ "state": "closed" })).await
}

pub(crate) async fn reopen(client: &GitBucketClient, key: &str, number: u64) -> Result<()> {
    client.require_token("Changing the pull request state")?;
    patch(client, key, number, &json!({ "state": "open" })).await
}

async fn patch(client: &GitBucketClient, key: &str, number: u64, body: &Value) -> Result<()> {
    let repo = RepoKey::parse(key)?;
    http::unit(client.rest(Method::PATCH, &repo.pull_path(number)).json(body)).await
}
