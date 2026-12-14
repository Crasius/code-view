//! The branches a branch picker offers: `Stats - List` for names and commit dates, and the
//! repository for which one is the default.

use review_core::{BRANCH_LIMIT, Branch, Result, Timestamp};
use serde::Deserialize;

use crate::client::{Client, RepoKey};
use crate::dto::repository::Repository;
use crate::dto::{ValueList, branch_name, date};

/// `GitBranchStats`: the plain branch name and its head commit.
#[derive(Deserialize)]
struct BranchStats {
    name: String,
    commit: Option<CommitRef>,
}

#[derive(Deserialize)]
struct CommitRef {
    committer: Option<UserDate>,
}

#[derive(Deserialize)]
struct UserDate {
    #[serde(default, deserialize_with = "date::optional")]
    date: Option<Timestamp>,
}

/// At most [`BRANCH_LIMIT`] branches of `repo`, the most recently committed first, filtered by a
/// case-insensitive name match. `Stats - List` is the documented call that names each branch with
/// its commit; it takes no `$top`, filter or order
/// (<https://learn.microsoft.com/rest/api/azure/devops/git/stats/list>), so it answers every branch
/// in one request and the order, the filter and the limit (our own budget) are applied here.
/// `isBaseVersion` is true for every branch at the base commit (two in the documented sample), so
/// the default branch comes from the repository's `defaultBranch`, read in parallel.
pub(crate) async fn list(client: &Client, repo: &str, search: Option<&str>) -> Result<Vec<Branch>> {
    let key = RepoKey::parse(repo)?;
    let (stats_url, repository_url) =
        (client.repository_api(key, "stats/branches"), client.repository_resource_api(key));
    let stats = client.get::<ValueList<BranchStats>>(&stats_url, &[]);
    let repository = client.get::<Repository>(&repository_url, &[]);
    let (stats, repository) = tokio::try_join!(stats, repository)?;
    let default = repository.default_branch.as_deref().map(branch_name);
    Ok(to_branches(stats.value, default.as_deref(), search))
}

fn to_branches(
    stats: Vec<BranchStats>,
    default: Option<&str>,
    search: Option<&str>,
) -> Vec<Branch> {
    let needle = search.map(str::trim).filter(|search| !search.is_empty()).map(str::to_lowercase);
    let mut branches: Vec<Branch> = stats
        .into_iter()
        .filter(|branch| {
            needle.as_deref().is_none_or(|needle| branch.name.to_lowercase().contains(needle))
        })
        .map(|branch| Branch {
            is_default: default == Some(branch.name.as_str()),
            committed_at: branch
                .commit
                .and_then(|commit| commit.committer)
                .and_then(|user| user.date),
            name: branch.name,
        })
        .collect();
    branches.sort_by_key(|branch| std::cmp::Reverse(branch.committed_at));
    branches.truncate(BRANCH_LIMIT);
    branches
}
