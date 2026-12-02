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

use review_core::{
    DiffStat, MergeOptions, PullRequestDetail, PullRequestSummary, Result, StateFilter,
};

use crate::client::{GitHubClient, PER_PAGE, Paging, pages_for, per_page};
use crate::dto::pull_request::PullRequestDto;
use crate::mapping::pull_request;
use crate::repo_key::RepoKey;

/// Extra pages scanned when merged/closed rows are filtered out of `state=closed`.
const MAX_FILTER_PAGES: usize = 10;

/// One repository's pull requests in `state` through REST, the most recently updated first
/// (`sort=updated&direction=desc`, documented on "List pull requests"), at most `top`. Every page
/// goes through the conditional cache: a page answered 304 contributes its cached body, so the
/// answer is always the whole list.
pub(crate) async fn list_repository(
    client: &GitHubClient,
    key: &str,
    state: StateFilter,
    top: usize,
) -> Result<Vec<PullRequestSummary>> {
    let repo = RepoKey::parse(key)?;
    let (api_state, keep): (&str, fn(&PullRequestDto) -> bool) = match state {
        StateFilter::Open => ("open", |_| true),
        StateFilter::All => ("all", |_| true),
        StateFilter::Merged => ("closed", |dto| dto.merged_at.is_some()),
        StateFilter::Closed => ("closed", |dto| dto.merged_at.is_none()),
    };
    let is_filtered = matches!(state, StateFilter::Merged | StateFilter::Closed);
    let max_pages = pages_for(top) + if is_filtered { MAX_FILTER_PAGES } else { 0 };
    let parameters = [
        ("state", api_state.to_owned()),
        ("sort", "updated".to_owned()),
        ("direction", "desc".to_owned()),
        ("per_page", per_page(top)),
    ];
    let paging = Paging { limit: top, max_pages };
    let mut rows = client
        .collect_pages(
            &format!("{}/pulls", repo.api_path()),
            &parameters,
            paging,
            |page: Vec<PullRequestDto>| {
                page.into_iter()
                    .filter(keep)
                    .map(|dto| pull_request::summary(dto, &[], key))
                    .collect()
            },
        )
        .await?;
    client.forget_statuses(rows.iter().map(|row| (row.repository_key.as_str(), row.number)));
    // Only the first page, the most recently updated rows a card shows first: the later rows'
    // checks and reviewers come from `row_statuses` once they are on screen.
    let first_page = rows.len().min(PER_PAGE);
    statuses::attach(client, &mut rows[..first_page]).await;
    Ok(rows)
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
