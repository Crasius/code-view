//! Pull request listing (the list units of `units.rs`, REST per repository) and detail. The
//! other submodules act on one pull request: its lifecycle, reviews, labels, merge policy and
//! change detection.

pub(crate) mod auto_merge;
pub(crate) mod labels;
pub(crate) mod lifecycle;
pub(crate) mod merge_policy;
pub(crate) mod reviews;
pub(crate) mod revision;
pub(crate) mod statuses;
pub(crate) mod units;

use std::collections::HashSet;

use review_core::{
    DiffStat, MergeOptions, PullRequestDetail, PullRequestSummary, Result, StateFilter,
};

use crate::client::{GitHubClient, Paging, Walk, per_page};
use crate::dto::pull_request::PullRequestDto;
use crate::mapping::pull_request;
use crate::repo_key::RepoKey;

/// One repository's pull requests in `state` through REST, the most recently updated first
/// (`sort=updated&direction=desc`, \[docs\] "List pull requests"): the newest
/// [`units::REPOSITORY_ROWS`] in every state. Open and All read one page. REST has no merged
/// filter, so Merged and Closed page `state=closed` and keep their part, scanning at most
/// [`units::SETTLED_SCAN_PAGES`] pages. `has_more`: the host named a further page when the walk
/// stopped. Every page goes through the conditional cache: a page answered 304 contributes its
/// cached body.
///
/// The rows carry neither checks nor every reviewer: the listing forgets what an earlier search
/// kept for them, so `row_statuses` asks for the rows on screen. A pull request updated while the
/// scan pages moves to the front and can slip past the pages still to read: a scan of more than
/// one page reads the first page once more and adds the rows it had not seen (a 304 when nothing
/// moved), a row read twice is kept once, and the oldest rows past the limit leave. Not covered: a pull request that leaves the state
/// during the scan moves the later ones up, so one of them can be skipped until the next load.
pub(crate) async fn list_repository(
    client: &GitHubClient,
    key: &str,
    state: StateFilter,
) -> Result<Walk<PullRequestSummary>> {
    let repo = RepoKey::parse(key)?;
    let (api_state, keep): (&str, fn(&PullRequestDto) -> bool) = match state {
        StateFilter::Open => ("open", |_| true),
        StateFilter::All => ("all", |_| true),
        StateFilter::Merged => ("closed", |dto| dto.merged_at.is_some()),
        StateFilter::Closed => ("closed", |dto| dto.merged_at.is_none()),
    };
    let limit = units::REPOSITORY_ROWS;
    let max_pages = match state {
        // One page whatever the row limit: a busy repository's first rows show after one round
        // trip.
        StateFilter::Open | StateFilter::All => 1,
        StateFilter::Merged | StateFilter::Closed => units::SETTLED_SCAN_PAGES,
    };
    let parameters = [
        ("state", api_state.to_owned()),
        ("sort", "updated".to_owned()),
        ("direction", "desc".to_owned()),
        ("per_page", per_page(limit)),
    ];
    let path = format!("{}/pulls", repo.api_path());
    let rows = |page: Vec<PullRequestDto>| -> Vec<PullRequestSummary> {
        page.into_iter().filter(keep).map(|dto| pull_request::summary(dto, &[], key)).collect()
    };
    let mut walk =
        client.collect_walk(&path, &parameters, Paging { limit, max_pages }, rows).await?;
    if walk.pages > 1 {
        let again = client.collect_pages(&path, &parameters, Paging::pages(1), rows).await?;
        let moved: Vec<PullRequestSummary> = again
            .into_iter()
            .filter(|row| !walk.items.iter().any(|seen| seen.number == row.number))
            .collect();
        walk.items = moved.into_iter().chain(walk.items).collect();
    }
    let mut seen = HashSet::new();
    walk.items.retain(|row| seen.insert(row.number));
    // The moved rows come before a walk the limit already cut: the oldest leave again.
    walk.has_more |= walk.items.len() > limit;
    walk.items.truncate(limit);
    client.forget_statuses(walk.items.iter().map(|row| (row.repository_key.as_str(), row.number)));
    Ok(walk)
}

pub(crate) async fn fetch(
    client: &GitHubClient,
    repo: &RepoKey<'_>,
    number: u64,
) -> Result<PullRequestDto> {
    client.get_json(&repo.pull_path(number)).await
}

/// The commit title and body of a merge or an auto-merge: the first line of the message is the
/// title, the rest its body. Rebasing writes no commit of its own, and a blank message lets
/// GitHub choose.
pub(super) fn commit_message(options: &MergeOptions) -> Option<(&str, &str)> {
    let message =
        options.commit_message.as_deref().map(str::trim).filter(|message| !message.is_empty())?;
    if !options.strategy.takes_message() {
        return None;
    }
    let (title, body) = message.split_once('\n').unwrap_or((message, ""));
    Some((title.trim(), body.trim()))
}

/// Line and file counts of rows the REST listing brought, which leaves them out: one
/// `GET /repos/{o}/{r}/pulls/{n}` each. Search rows carry them already.
pub(crate) async fn diff_stats(
    client: &GitHubClient,
    key: &str,
    numbers: &[u64],
) -> Result<Vec<(u64, DiffStat)>> {
    let repo = RepoKey::parse(key)?;
    let mut stats = Vec::new();
    for &number in numbers {
        let dto = fetch(client, &repo, number).await?;
        stats.push((number, pull_request::summary(dto, &[], key).diff_stat));
    }
    Ok(stats)
}

pub(crate) async fn detail(
    client: &GitHubClient,
    key: &str,
    number: u64,
) -> Result<PullRequestDetail> {
    let repo = RepoKey::parse(key)?;
    let (dto, reviews) =
        tokio::try_join!(fetch(client, &repo, number), reviews::list(client, &repo, number))?;
    Ok(pull_request::detail(dto, &reviews, key))
}

#[cfg(test)]
mod tests {
    use review_core::{MergeOptions, MergeStrategy};

    use super::commit_message;

    fn options(strategy: MergeStrategy, message: &str) -> MergeOptions {
        MergeOptions {
            strategy,
            delete_source_branch: false,
            commit_message: Some(message.to_owned()),
            head_sha: "abc".to_owned(),
        }
    }

    #[test]
    fn the_message_splits_into_title_and_body_except_for_rebase() {
        assert_eq!(
            commit_message(&options(MergeStrategy::Squash, "Title\n\nBody")),
            Some(("Title", "Body"))
        );
        assert_eq!(commit_message(&options(MergeStrategy::Merge, "  ")), None);
        assert_eq!(commit_message(&options(MergeStrategy::Rebase, "Title")), None);
    }
}
