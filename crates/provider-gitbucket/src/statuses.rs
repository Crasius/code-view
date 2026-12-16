//! Checks: GitBucket's commit statuses are the only ones it has (no CI runs, jobs, logs or
//! reruns), so each status of the head commit is a run without jobs that links to its
//! `target_url`, in the shape `provider-github` gives GitHub's commit statuses.
//!
//! `GET /commits/{sha}/status` answers every status of the commit, newest first; a context
//! reported twice keeps its newest. A list row's head comes from the memory of the listing that
//! named it (`client.rs`), so its checks cost one request, else two (the pull request, then its
//! head's statuses).

use futures_util::future::join_all;
use review_core::{Check, PipelineRun, ProviderError, Result, RowStatus, RunStatus};

use crate::client::GitBucketClient;
use crate::dto::{CombinedStatusDto, CommitStatusDto};
use crate::pull_requests;
use crate::repo_key::RepoKey;

const RUN_PREFIX: &str = "status:";

/// The statuses of the pull request's current head, every one a head run.
pub(crate) async fn runs(
    client: &GitBucketClient,
    key: &str,
    number: u64,
) -> Result<Vec<PipelineRun>> {
    let repo = RepoKey::parse(key)?;
    let head = pull_requests::fetch(client, &repo, number).await?.head.sha;
    Ok(latest(client, &repo, &head).await?.into_iter().map(run).collect())
}

/// The checks of the rows `numbers`, side by side; a number GitBucket does not know is left out.
pub(crate) async fn row_statuses(
    client: &GitBucketClient,
    key: &str,
    numbers: &[u64],
) -> Result<Vec<(u64, RowStatus)>> {
    let repo = RepoKey::parse(key)?;
    let rows = join_all(numbers.iter().map(|&number| row(client, key, &repo, number))).await;
    let mut statuses = Vec::new();
    for row in rows {
        match row {
            Ok(status) => statuses.push(status),
            Err(ProviderError::Status { status: 404, .. }) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(statuses)
}

async fn row(
    client: &GitBucketClient,
    key: &str,
    repo: &RepoKey<'_>,
    number: u64,
) -> Result<(u64, RowStatus)> {
    let head = match client.head(key, number) {
        Some(head) => head,
        None => pull_requests::fetch(client, repo, number).await?.head.sha,
    };
    let checks = latest(client, repo, &head).await?.into_iter().map(check).collect();
    Ok((number, RowStatus { checks, ..RowStatus::default() }))
}

/// The newest status of each context of commit `sha`, in the host's order (newest first).
async fn latest(
    client: &GitBucketClient,
    repo: &RepoKey<'_>,
    sha: &str,
) -> Result<Vec<CommitStatusDto>> {
    let path = format!("{}/commits/{}/status", repo.api_path(), urlencoding::encode(sha));
    let combined: CombinedStatusDto = client.get_json(&path).await?;
    let mut kept: Vec<CommitStatusDto> = Vec::new();
    for status in combined.statuses {
        if !kept.iter().any(|seen| seen.context == status.context) {
            kept.push(status);
        }
    }
    Ok(kept)
}

/// `pending`, `success`, `failure`, `error` (GitBucket's `CommitState`).
fn run_status(state: &str) -> RunStatus {
    match state {
        "success" => RunStatus::Succeeded,
        "failure" | "error" => RunStatus::Failed,
        "pending" => RunStatus::Running,
        _ => RunStatus::Neutral,
    }
}

fn run(dto: CommitStatusDto) -> PipelineRun {
    let status = run_status(&dto.state);
    PipelineRun {
        id: format!("{RUN_PREFIX}{}", dto.id),
        name: dto.context,
        status,
        description: dto.description.filter(|description| !description.is_empty()),
        web_url: dto.target_url.filter(|url| !url.is_empty()),
        started_at: dto.created_at,
        finished_at: if status.is_finished() { dto.updated_at } else { None },
        has_jobs: false,
        is_head: true,
        reruns: Vec::new(),
    }
}

fn check(dto: CommitStatusDto) -> Check {
    Check::new(dto.context, run_status(&dto.state).into()).with_detail(dto.description)
}
