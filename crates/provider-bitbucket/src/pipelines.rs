//! Pipelines and commit statuses of a pull request, a pipeline's steps, their logs and running a
//! pipeline again.
//!
//! - Runs: the Bitbucket Pipelines of the head commit, newest first, at most [`MAX_PIPELINES`]
//!   (ours). `target.commit.hash` matches only a full 40-character id, and a pull request names its
//!   head by 12 characters (both seen live on bitbucket.org, 2026-12-18), so the pipelines are asked
//!   by the source branch (`target.branch`, which also finds pull request pipelines) unless the id
//!   is full; then the pull request's commit statuses of
//!   the head (`GET …/pullrequests/{id}/statuses`, newest per `key`) as runs without jobs, the
//!   way GitBucket's statuses are. A pull request names its head by a short id, so a pipeline is
//!   kept only where its own (full) id starts with it. Pipelines report their result as a commit
//!   status of their own; a status whose `key` or `url` names a listed pipeline (its uuid, or its
//!   `results/{build_number}` page) is that pipeline and is left out (assumption to verify live:
//!   the shape of a pipeline's own status is not documented).
//! - Current runs: "Run again" (and Bitbucket's own rerun) starts a new pipeline of the same
//!   selector on the same commit (seen live: a manual run of the `default` selector beside the
//!   push's), so only the newest pipeline per selector is a current run ([`current`]): the rows'
//!   checks and the page's summary count it alone; older ones stay listed.
//! - Ids: runs are `pipeline:{uuid}` or `status:{key}`; a step's log is `{pipeline uuid}/{step uuid}`.
//! - Jobs: the steps (`GET /pipelines/{uuid}/steps`, a flat list), each a node of its own with its
//!   log; which ran after which is read from their times, as Bitbucket names no step graph.
//! - Logs: `GET …/steps/{step}/log`, raw text served as `application/octet-stream` only (a
//!   request accepting JSON gets 406, seen live); after the step ends it redirects to long-term
//!   storage (documented 307), which the HTTP client follows without the token (another host). What
//!   a running step's log answers is not documented, so `running_logs` is `WhenFinished`.
//! - Rerun: Bitbucket has no rerun endpoint (the web page's "Rerun" is not in the API). A finished
//!   pipeline of a branch offers "Run again" ([`RerunKind::RunAll`]): a new pipeline on the same
//!   branch and commit, `POST /pipelines` with a `pipeline_ref_target` (documented example).
//! - Web pages: a pipeline's page is `{web}/{workspace}/{repo}/pipelines/results/{build_number}`, as
//!   Bitbucket's own pages link it (not part of the API docs).

use reqwest::Method;
use review_core::{
    PipelineJob, PipelineRun, ProviderError, RerunAction, RerunKind, Result, RunStatus,
    infer_dependencies_from_timing,
};
use serde_json::json;
use tokio::io::AsyncWrite;

use crate::client::{BitbucketClient, Head, RepoKey, encode};

/// The length of a full commit id.
const FULL_ID: usize = 40;
use crate::dto::{CommitStatusDto, Page, PipelineDto, SelectorDto, StateDto, StepDto};
use crate::pull_requests::{self, merge::same_commit};

/// Pipelines of one commit listed at most: our own number.
pub(crate) const MAX_PIPELINES: usize = 20;
/// Commit statuses of one pull request read at most: our own number.
pub(crate) const MAX_STATUSES: usize = 200;
/// Steps of one pipeline read at most: our own number.
pub(crate) const MAX_STEPS: usize = 200;

const RUN_PREFIX: &str = "pipeline:";
const STATUS_PREFIX: &str = "status:";

/// The status of a pipeline or a step state (`pipeline_state_*`, `pipeline_step_state_*`).
pub(crate) fn status(state: &StateDto) -> RunStatus {
    match state.name.as_str() {
        "PENDING" | "READY" => RunStatus::Queued,
        "IN_PROGRESS" if state.stage.as_ref().is_some_and(|stage| stage.name == "PAUSED") => {
            RunStatus::Queued
        }
        "IN_PROGRESS" => RunStatus::Running,
        "COMPLETED" => match state.result.as_ref().map(|result| result.name.as_str()) {
            Some("SUCCESSFUL") => RunStatus::Succeeded,
            Some("FAILED" | "ERROR") => RunStatus::Failed,
            Some("STOPPED" | "EXPIRED") => RunStatus::Canceled,
            Some("NOT_RUN") => RunStatus::Skipped,
            _ => RunStatus::Neutral,
        },
        _ => RunStatus::Neutral,
    }
}

/// The status of a commit status (`SUCCESSFUL`, `FAILED`, `INPROGRESS`, `STOPPED`).
pub(crate) fn status_state(state: &str) -> RunStatus {
    match state {
        "SUCCESSFUL" => RunStatus::Succeeded,
        "FAILED" => RunStatus::Failed,
        "INPROGRESS" => RunStatus::Running,
        "STOPPED" => RunStatus::Canceled,
        _ => RunStatus::Neutral,
    }
}

/// For each of `pipelines` (newest first), whether it is the newest of its selector (module doc).
pub(crate) fn current(pipelines: &[PipelineDto]) -> Vec<bool> {
    let mut seen: Vec<Option<&SelectorDto>> = Vec::new();
    pipelines
        .iter()
        .map(|pipeline| {
            let selector = pipeline.target.as_ref().and_then(|target| target.selector.as_ref());
            let is_new = !seen.contains(&selector);
            seen.push(selector);
            is_new
        })
        .collect()
}

pub(crate) fn name(pipeline: &PipelineDto) -> String {
    match pipeline.build_number {
        Some(number) => format!("Pipeline #{number}"),
        None => "Pipeline".to_owned(),
    }
}

fn hash_of(pipeline: &PipelineDto) -> Option<&str> {
    pipeline.target.as_ref()?.commit.as_ref()?.hash.as_deref()
}

/// The pipelines of the pull request's head in `key`, newest first (module doc).
pub(crate) async fn of_head(
    client: &BitbucketClient,
    key: &str,
    head: &Head,
) -> Result<Vec<PipelineDto>> {
    let repo = RepoKey::parse(key)?;
    let filter = if head.sha.len() == FULL_ID || head.branch.is_empty() {
        ("target.commit.hash", head.sha.clone())
    } else {
        ("target.branch", head.branch.clone())
    };
    let head = head.sha.as_str();
    let query =
        [filter, ("sort", "-created_on".to_owned()), ("pagelen", MAX_PIPELINES.to_string())];
    let page: Page<PipelineDto> =
        client.get_json(&format!("{}/pipelines", repo.path()), &query).await?;
    let ran_on_head =
        |pipeline: &PipelineDto| hash_of(pipeline).is_some_and(|hash| same_commit(hash, head));
    Ok(page.values.into_iter().filter(ran_on_head).collect())
}

/// The newest status per key of the pull request's commit `head` (module doc).
pub(crate) async fn statuses(
    client: &BitbucketClient,
    key: &str,
    number: u64,
    head: &str,
) -> Result<Vec<CommitStatusDto>> {
    let repo = RepoKey::parse(key)?;
    let path = format!("{}/statuses", repo.pull_path(number));
    let query = [("sort", "-created_on".to_owned()), ("pagelen", "100".to_owned())];
    let listed = client.pages::<CommitStatusDto>(&path, &query, MAX_STATUSES).await?.items;
    let mut kept: Vec<CommitStatusDto> = Vec::new();
    for status in listed {
        let commit = status.links.commit.as_ref().and_then(|link| link.href.as_deref());
        let of_head = commit
            .and_then(|href| href.rsplit('/').next())
            .is_none_or(|hash| same_commit(hash, head));
        if of_head && !kept.iter().any(|known| known.key == status.key) {
            kept.push(status);
        }
    }
    Ok(kept)
}

/// The statuses that belong to none of `pipelines` (module doc).
pub(crate) fn outside(
    statuses: Vec<CommitStatusDto>,
    pipelines: &[PipelineDto],
) -> Vec<CommitStatusDto> {
    let belongs = |status: &CommitStatusDto, pipeline: &PipelineDto| {
        let uuid = pipeline.uuid.trim_matches(['{', '}']).to_ascii_lowercase();
        let key = status.key.to_ascii_lowercase();
        let url = status.url.as_deref().unwrap_or_default().to_ascii_lowercase();
        let names_uuid = !uuid.is_empty() && (key.contains(&uuid) || url.contains(&uuid));
        let names_page = pipeline.build_number.is_some_and(|number| {
            let page = format!("results/{number}");
            url.match_indices(&page).any(|(at, _)| {
                !url.get(at + page.len()..)
                    .unwrap_or_default()
                    .starts_with(|c: char| c.is_ascii_digit())
            })
        });
        names_uuid || names_page
    };
    statuses
        .into_iter()
        .filter(|status| !pipelines.iter().any(|pipeline| belongs(status, pipeline)))
        .collect()
}

pub(crate) async fn runs(
    client: &BitbucketClient,
    key: &str,
    number: u64,
) -> Result<Vec<PipelineRun>> {
    let head = pull_requests::head_of(&pull_requests::fetch(client, key, number).await?);
    let (pipelines, statuses) =
        tokio::try_join!(of_head(client, key, &head), statuses(client, key, number, &head.sha))?;
    let mut runs: Vec<PipelineRun> = Vec::new();
    for status in outside(statuses, &pipelines) {
        runs.push(status_run(status));
    }
    let web = format!("{}/{key}", client.web_root());
    let current = current(&pipelines);
    let mut pipeline_runs: Vec<PipelineRun> = pipelines
        .iter()
        .zip(current)
        .map(|(pipeline, is_current)| PipelineRun {
            is_head: is_current,
            ..pipeline_run(pipeline, &web)
        })
        .collect();
    pipeline_runs.append(&mut runs);
    Ok(pipeline_runs)
}

fn pipeline_run(pipeline: &PipelineDto, web: &str) -> PipelineRun {
    let status = status(&pipeline.state);
    let target = pipeline.target.as_ref();
    let branch = target
        .filter(|target| target.ref_type.as_deref() == Some("branch"))
        .and_then(|target| target.ref_name.as_deref());
    let rerun = match (branch, hash_of(pipeline)) {
        (Some(branch), Some(hash)) if status.is_finished() => {
            vec![RerunAction::new(RerunKind::RunAll, format!("{branch}@{hash}"))]
        }
        _ => Vec::new(),
    };
    PipelineRun {
        id: format!("{RUN_PREFIX}{}", pipeline.uuid),
        name: name(pipeline),
        status,
        description: None,
        web_url: pipeline.build_number.map(|number| format!("{web}/pipelines/results/{number}")),
        started_at: pipeline.created_on,
        finished_at: pipeline.completed_on.filter(|_| status.is_finished()),
        has_jobs: true,
        is_head: true,
        reruns: rerun,
    }
}

fn status_run(status: CommitStatusDto) -> PipelineRun {
    let state = status_state(&status.state);
    PipelineRun {
        id: format!("{STATUS_PREFIX}{}", status.key),
        name: status.name.filter(|name| !name.is_empty()).unwrap_or_else(|| status.key.clone()),
        status: state,
        description: status.description.filter(|text| !text.trim().is_empty()),
        web_url: status.url.filter(|url| !url.is_empty()),
        started_at: status.created_on,
        finished_at: status.updated_on.filter(|_| state.is_finished()),
        has_jobs: false,
        is_head: true,
        reruns: Vec::new(),
    }
}

pub(crate) async fn jobs(
    client: &BitbucketClient,
    key: &str,
    run_id: &str,
) -> Result<Vec<PipelineJob>> {
    if run_id.starts_with(STATUS_PREFIX) {
        return Ok(Vec::new());
    }
    let pipeline = run_id
        .strip_prefix(RUN_PREFIX)
        .filter(|uuid| !uuid.is_empty())
        .ok_or_else(|| ProviderError::Local(format!("'{run_id}' is not a Bitbucket pipeline.")))?;
    let repo = RepoKey::parse(key)?;
    let path = format!("{}/pipelines/{}/steps", repo.path(), encode(pipeline));
    let query = [("pagelen", "100".to_owned())];
    let steps = client.pages::<StepDto>(&path, &query, MAX_STEPS).await?.items;
    let mut jobs: Vec<PipelineJob> = steps
        .into_iter()
        .enumerate()
        .map(|(index, step)| {
            let status = status(&step.state);
            PipelineJob {
                name: step
                    .name
                    .filter(|name| !name.trim().is_empty())
                    .unwrap_or_else(|| format!("Step {}", index + 1)),
                status,
                started_at: step.started_on,
                finished_at: step.completed_on.filter(|_| status.is_finished()),
                log_id: Some(format!("{pipeline}/{}", step.uuid)),
                id: step.uuid,
                ..PipelineJob::default()
            }
        })
        .collect();
    infer_dependencies_from_timing(&mut jobs);
    Ok(jobs)
}

/// Streams the step log `log_id` into `sink` (module doc).
pub(crate) async fn download_log(
    client: &BitbucketClient,
    key: &str,
    log_id: &str,
    sink: &mut (dyn AsyncWrite + Unpin + Send),
) -> Result<()> {
    let (pipeline, step) = log_id
        .split_once('/')
        .filter(|(pipeline, step)| !pipeline.is_empty() && !step.is_empty())
        .ok_or_else(|| ProviderError::Local(format!("'{log_id}' is not a Bitbucket step log.")))?;
    let repo = RepoKey::parse(key)?;
    let path = format!("{}/pipelines/{}/steps/{}/log", repo.path(), encode(pipeline), encode(step));
    let response = client.send(client.get_bytes(&path)).await?;
    review_core::http::copy_body(response, sink).await
}

/// "Run again": a new pipeline on the branch and commit of the run (module doc).
pub(crate) async fn rerun(client: &BitbucketClient, key: &str, action: &RerunAction) -> Result<()> {
    client.require_token("Running a pipeline")?;
    if action.kind != RerunKind::RunAll {
        return Err(ProviderError::Unsupported(
            "Bitbucket runs a whole pipeline again, never part of one.".to_owned(),
        ));
    }
    let (branch, hash) = action
        .target
        .rsplit_once('@')
        .filter(|(branch, hash)| !branch.is_empty() && !hash.is_empty())
        .ok_or_else(|| {
            ProviderError::Local(format!("'{}' names no branch and commit.", action.target))
        })?;
    let repo = RepoKey::parse(key)?;
    let body = json!({
        "target": {
            "type": "pipeline_ref_target",
            "ref_type": "branch",
            "ref_name": branch,
            "commit": { "type": "commit", "hash": hash },
        }
    });
    let path = format!("{}/pipelines", repo.path());
    client.unit(client.request(Method::POST, &path).json(&body)).await
}
