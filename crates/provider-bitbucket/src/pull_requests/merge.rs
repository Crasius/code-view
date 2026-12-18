//! Merging a pull request, the strategies its destination branch allows, and its merge state.
//!
//! - Strategies: Bitbucket's `merge_commit`, `squash`, `rebase_fast_forward` and `rebase_merge` are
//!   [`MergeStrategy::Merge`], `Squash`, `Rebase` and `SemiLinear`. `fast_forward` (fails unless the
//!   source already sits on the destination) and `squash_fast_forward` have no strategy of their
//!   own: they stand for `Rebase` and `Squash` only where the branch allows neither
//!   `rebase_fast_forward` nor `squash`, so a branch that allows only them still merges, with the
//!   one Bitbucket takes ([`api_strategy`]). The branch names its strategies
//!   (`GET /refs/branches/{name}`, the `branch` schema's `merge_strategies` and
//!   `default_merge_strategy`), and so does the pull request's `destination.branch`.
//! - Merging: `POST …/merge?async=true` with `merge_strategy`, `close_source_branch` and, for a
//!   strategy that writes a commit, `message`. 200 merged; 202 names the task to poll in
//!   `Location` (also while the pull request waits in a merge queue), polled at once and then every
//!   [`POLL_EVERY`] up to [`POLL_LIMIT`] times (both ours): `SUCCESS` merged, `PENDING` waits, a
//!   failure answers an error status. An unknown task also reads `PENDING` (documented), so the
//!   bound ends the wait with the advice to reload.
//! - The guard: Bitbucket's merge takes no head commit, so the head is compared with the reviewed
//!   one first, in the same `GET` that reads the allowed strategies; a push between that read and
//!   the merge is not caught. A 409 ("one of the refs involved changed") is a moved head only when
//!   the head moved; otherwise the destination moved and the merge is asked again by the user.
//! - The merge state: `GET …/mergeability/checks`, read for the detail page only. Its own rate
//!   limit answers 429 with no number documented, and the shared request budget would pause every
//!   request to the host on a 429, so it is sent outside the budget ([`http::send_bare`]): a refusal
//!   leaves the state unknown and nothing else waits.

use std::time::Duration;

use reqwest::header::LOCATION;
use reqwest::{Method, StatusCode, Url};
use review_core::{
    MergeOptions, MergePolicy, MergeStatus, MergeStrategy, ProviderError, Result, Unreported, http,
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::fetch;
use crate::client::{BitbucketClient, RepoKey, encode};
use crate::dto::{BranchDto, MergeabilityDto};

/// How long a merge task is left between two polls: our own number.
const POLL_EVERY: Duration = Duration::from_millis(500);
/// Polls of a merge task at most, about two minutes: our own number.
const POLL_LIMIT: usize = 240;

/// The model strategy of a Bitbucket strategy name; `None` for the two fast-forward-only ones.
fn model_strategy(name: &str) -> Option<MergeStrategy> {
    match name {
        "merge_commit" => Some(MergeStrategy::Merge),
        "squash" => Some(MergeStrategy::Squash),
        "rebase_fast_forward" => Some(MergeStrategy::Rebase),
        "rebase_merge" => Some(MergeStrategy::SemiLinear),
        _ => None,
    }
}

/// The fast-forward-only strategy that stands for `strategy` where nothing else does (module doc).
fn stand_in(name: &str) -> Option<MergeStrategy> {
    match name {
        "fast_forward" => Some(MergeStrategy::Rebase),
        "squash_fast_forward" => Some(MergeStrategy::Squash),
        _ => None,
    }
}

/// The allowed strategies of a branch's `merge_strategies`, in Bitbucket's order, and its default.
fn allowed(names: &[String], default: Option<&str>) -> (Vec<MergeStrategy>, Option<MergeStrategy>) {
    let mut allowed: Vec<MergeStrategy> = Vec::new();
    for strategy in names.iter().filter_map(|name| model_strategy(name)) {
        if !allowed.contains(&strategy) {
            allowed.push(strategy);
        }
    }
    for strategy in names.iter().filter_map(|name| stand_in(name)) {
        if !allowed.contains(&strategy) {
            allowed.push(strategy);
        }
    }
    let default = default.and_then(|name| model_strategy(name).or_else(|| stand_in(name)));
    (allowed, default)
}

/// The Bitbucket name to merge with `strategy` into a branch that allows `names` (module doc).
fn api_strategy(strategy: MergeStrategy, names: &[String]) -> &'static str {
    let allows = |name: &str| names.iter().any(|known| known == name);
    match strategy {
        MergeStrategy::Merge => "merge_commit",
        MergeStrategy::Squash if !allows("squash") && allows("squash_fast_forward") => {
            "squash_fast_forward"
        }
        MergeStrategy::Squash => "squash",
        MergeStrategy::Rebase if !allows("rebase_fast_forward") && allows("fast_forward") => {
            "fast_forward"
        }
        MergeStrategy::Rebase => "rebase_fast_forward",
        MergeStrategy::SemiLinear => "rebase_merge",
    }
}

pub(crate) async fn merge_policy(
    client: &BitbucketClient,
    capable: &[MergeStrategy],
    key: &str,
    branch: &str,
) -> Result<MergePolicy> {
    let repo = RepoKey::parse(key)?;
    let path = format!("{}/refs/branches/{}", repo.path(), encode(branch));
    let answer = client.get_json::<BranchDto>(&path, &[]).await;
    let reason = match answer {
        Ok(branch) => {
            let (allowed, default) =
                allowed(&branch.merge_strategies, branch.default_merge_strategy.as_deref());
            if !allowed.is_empty() {
                return Ok(MergePolicy::reported(allowed, default));
            }
            Unreported::Failed("Bitbucket named no merge strategy for this branch.".to_owned())
        }
        Err(ProviderError::Status { status: 401 | 403, .. }) => Unreported::NoPermission,
        Err(error) => Unreported::Failed(error.to_string()),
    };
    Ok(MergePolicy::not_reported(capable, reason))
}

/// Whether two commit ids name the same commit: Bitbucket's pull requests name short ones.
pub(crate) fn same_commit(one: &str, other: &str) -> bool {
    let (one, other) = (one.trim(), other.trim());
    !one.is_empty() && !other.is_empty() && (one.starts_with(other) || other.starts_with(one))
}

pub(crate) async fn merge(
    client: &BitbucketClient,
    key: &str,
    number: u64,
    options: &MergeOptions,
) -> Result<()> {
    client.require_token("Merging")?;
    let repo = RepoKey::parse(key)?;
    let pull_request = fetch(client, key, number).await?;
    if !same_commit(&pull_request.source.hash(), &options.head_sha) {
        return Err(ProviderError::HeadMoved);
    }
    let names = pull_request
        .destination
        .branch
        .as_ref()
        .map(|branch| branch.merge_strategies.clone())
        .unwrap_or_default();
    let mut body = json!({
        "merge_strategy": api_strategy(options.strategy, &names),
        "close_source_branch": options.delete_source_branch,
    });
    let message = options.commit_message.as_deref().map(str::trim).filter(|text| !text.is_empty());
    if let Some(message) = message.filter(|_| options.strategy.takes_message()) {
        body["message"] = Value::from(message);
    }
    let path = format!("{}/merge", repo.pull_path(number));
    let request = client.request(Method::POST, &path).query(&[("async", "true")]).json(&body);
    let answer = match client.send(request).await {
        Ok(response) => response,
        Err(ProviderError::Status { status: 409, path, body }) => {
            let head = fetch(client, key, number).await?.source.hash();
            if same_commit(&head, &options.head_sha) {
                return Err(ProviderError::Status { status: 409, path, body });
            }
            return Err(ProviderError::HeadMoved);
        }
        Err(error) => return Err(error),
    };
    if answer.status() != StatusCode::ACCEPTED {
        return Ok(());
    }
    let task = task_url(client, answer.headers().get(LOCATION))?;
    wait_for(client, &task).await
}

/// The task address of a 202's `Location`, absolute or below the API root's origin.
fn task_url(
    client: &BitbucketClient,
    location: Option<&reqwest::header::HeaderValue>,
) -> Result<String> {
    let location = location.and_then(|value| value.to_str().ok()).ok_or_else(|| {
        ProviderError::Decode("Bitbucket accepted the merge without naming its task".to_owned())
    })?;
    let root = Url::parse(client.api_root())
        .map_err(|error| ProviderError::Local(format!("The API address: {error}")))?;
    let url = root.join(location).map_err(|error| {
        ProviderError::Decode(format!("'{location}' is no task address: {error}"))
    })?;
    Ok(url.into())
}

/// Polls the merge task at `url` until it succeeds, fails or the bound runs out (module doc).
async fn wait_for(client: &BitbucketClient, url: &str) -> Result<()> {
    #[derive(Deserialize)]
    struct Task {
        task_status: Option<String>,
    }
    for poll in 0..POLL_LIMIT {
        if poll > 0 {
            tokio::time::sleep(POLL_EVERY).await;
        }
        let task: Task = client.get_named(url).await?;
        match task.task_status.as_deref() {
            Some("SUCCESS") => return Ok(()),
            Some("PENDING") | None => {}
            Some(other) => {
                return Err(ProviderError::Decode(format!(
                    "Bitbucket's merge task said '{other}'"
                )));
            }
        }
    }
    Err(ProviderError::Local(
        "Bitbucket is still merging this pull request. Reload it in a moment to see whether it merged."
            .to_owned(),
    ))
}

/// The merge state of an open pull request from its mergeability checks; unknown when they cannot
/// be read (module doc).
pub(crate) async fn merge_status(client: &BitbucketClient, key: &str, number: u64) -> MergeStatus {
    let Ok(repo) = RepoKey::parse(key) else {
        return MergeStatus::Unknown;
    };
    let path = format!("{}/mergeability/checks", repo.pull_path(number));
    let Ok(response) = http::send_bare(client.request(Method::GET, &path)).await else {
        return MergeStatus::Unknown;
    };
    if !response.status().is_success() {
        return MergeStatus::Unknown;
    }
    match response.json::<MergeabilityDto>().await {
        Ok(checks) => status_of(&checks),
        Err(_) => MergeStatus::Unknown,
    }
}

/// A failed git check is a conflict; a blocking check that has not passed blocks; all passed (or
/// skipped) merges; anything else is unknown. Whether `blocking` marks a check that blocks now or
/// one that would block when it fails is not documented, so a passed blocking check blocks nothing.
fn status_of(checks: &MergeabilityDto) -> MergeStatus {
    let passed = |status: &str| matches!(status, "PASSED" | "SKIPPED");
    let conflicts = checks
        .values
        .iter()
        .any(|check| check.kind == "git_mergeability_check" && check.status == "FAILED");
    if conflicts {
        return MergeStatus::Conflicts;
    }
    if checks.values.iter().any(|check| check.blocking && !passed(&check.status)) {
        return MergeStatus::Blocked;
    }
    let passed = checks.values.iter().all(|check| passed(&check.status));
    if passed && !checks.values.is_empty() { MergeStatus::Mergeable } else { MergeStatus::Unknown }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn fast_forward_only_strategies_stand_in_only_where_nothing_else_does() {
        use MergeStrategy::{Merge, Rebase, SemiLinear, Squash};
        let all = names(&[
            "merge_commit",
            "squash",
            "fast_forward",
            "rebase_fast_forward",
            "rebase_merge",
        ]);
        assert_eq!(
            allowed(&all, Some("squash")),
            (vec![Merge, Squash, Rebase, SemiLinear], Some(Squash))
        );
        assert_eq!(api_strategy(Rebase, &all), "rebase_fast_forward");
        let only_ff = names(&["fast_forward", "squash_fast_forward"]);
        assert_eq!(allowed(&only_ff, Some("fast_forward")), (vec![Rebase, Squash], Some(Rebase)));
        assert_eq!(api_strategy(Rebase, &only_ff), "fast_forward");
        assert_eq!(api_strategy(Squash, &only_ff), "squash_fast_forward");
        assert_eq!(api_strategy(Squash, &[]), "squash", "unknown branch: the primary name");
    }

    #[test]
    fn short_and_full_commit_ids_compare_by_prefix() {
        assert!(same_commit("1a2b3c4d5e6f", "1a2b3c4d5e6f7a8b9c0d"));
        assert!(!same_commit("1a2b3c4d5e6f", "ffffffffffff"));
        assert!(!same_commit("", "1a2b"), "an empty id names nothing");
    }
}
