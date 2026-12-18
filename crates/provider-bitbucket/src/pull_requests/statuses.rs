//! What list rows show beside their title: the checks of the head commit and the lines a pull
//! request changes. The votes come with the listing (`units.rs`, `WithVotes`), so a row status
//! leaves them alone.
//!
//! - Checks: the pipelines of the head commit and the commit statuses of the pull request
//!   (`GET …/pullrequests/{id}/statuses`) that belong to the head and to no listed pipeline
//!   (`pipelines.rs`). The head comes from the memory of the listing that named the row
//!   (`client.rs`), else from the pull request. Two requests per row, three without a kept head.
//! - Lines: `GET …/pullrequests/{id}/diffstat`, which redirects to the repository's diffstat of the
//!   two commits (documented 302); every page is summed, at most [`MAX_FILES`] files (ours). A pull
//!   request with more files reports no counts, which the app then takes from git.

use futures_util::future::join_all;
use review_core::{Check, DiffStat, ProviderError, Result, RowStatus};

use super::fetch;
use crate::client::{BitbucketClient, RepoKey};
use crate::dto::DiffStatDto;
use crate::pipelines;

/// Files of one pull request's diffstat summed at most: our own number.
pub(crate) const MAX_FILES: usize = 5_000;

pub(crate) async fn row_statuses(
    client: &BitbucketClient,
    key: &str,
    numbers: &[u64],
) -> Result<Vec<(u64, RowStatus)>> {
    let rows = join_all(numbers.iter().map(|&number| row(client, key, number))).await;
    known(rows)
}

/// The answers of the pull requests Bitbucket knows; the first other failure fails them all.
fn known<T>(answers: Vec<Result<T>>) -> Result<Vec<T>> {
    let mut known = Vec::new();
    for answer in answers {
        match answer {
            Ok(value) => known.push(value),
            Err(ProviderError::Status { status: 404, .. }) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(known)
}

async fn row(client: &BitbucketClient, key: &str, number: u64) -> Result<(u64, RowStatus)> {
    let head = match client.head(key, number) {
        Some(head) => head,
        None => super::head_of(&fetch(client, key, number).await?),
    };
    let (runs, statuses) = tokio::try_join!(
        pipelines::of_head(client, key, &head),
        pipelines::statuses(client, key, number, &head.sha),
    )?;
    let current = pipelines::current(&runs);
    let mut checks: Vec<Check> = runs
        .iter()
        .zip(current)
        .filter(|(_, is_current)| *is_current)
        .map(|(pipeline, _)| {
            Check::new(pipelines::name(pipeline), pipelines::status(&pipeline.state).into())
        })
        .collect();
    for status in pipelines::outside(statuses, &runs) {
        let name =
            status.name.clone().filter(|name| !name.is_empty()).unwrap_or(status.key.clone());
        let state = pipelines::status_state(&status.state).into();
        checks.push(Check::new(name, state).with_detail(status.description));
    }
    Ok((number, RowStatus { checks, ..RowStatus::default() }))
}

pub(crate) async fn diff_stats(
    client: &BitbucketClient,
    key: &str,
    numbers: &[u64],
) -> Result<Vec<(u64, DiffStat)>> {
    let repo = RepoKey::parse(key)?;
    let stats = join_all(numbers.iter().map(|&number| async move {
        let path = format!("{}/diffstat", repo.pull_path(number));
        let pages = client.pages::<DiffStatDto>(&path, &[], MAX_FILES).await?;
        Ok((number, pages))
    }))
    .await;
    let complete = known(stats)?.into_iter().filter(|(_, pages)| !pages.has_more);
    Ok(complete
        .map(|(number, pages)| {
            let added = pages.items.iter().map(|file| file.lines_added).sum();
            let deleted = pages.items.iter().map(|file| file.lines_removed).sum();
            (number, DiffStat::new(added, deleted, pages.items.len() as u64))
        })
        .collect())
}
