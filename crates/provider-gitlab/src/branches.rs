//! The branches a branch picker offers: one page of `GET /projects/:id/repository/branches`.

use review_core::{BRANCH_LIMIT, Branch, Result, Timestamp};
use serde::Deserialize;

use crate::client::{ApiClient, project_path};

#[derive(Deserialize)]
struct BranchDto {
    name: String,
    #[serde(default)]
    default: bool,
    commit: Option<CommitDto>,
}

#[derive(Deserialize)]
struct CommitDto {
    #[serde(default, with = "time::serde::rfc3339::option")]
    committed_date: Option<Timestamp>,
}

/// At most [`BRANCH_LIMIT`] branches of `repo`, sorted by GitLab with `sort=updated_desc` (the
/// most recently committed first) and filtered with `search` (names containing the term)
/// (documented: <https://docs.gitlab.com/api/branches/>). Public projects answer without a token.
pub(crate) async fn list(
    client: &ApiClient,
    repo: &str,
    search: Option<&str>,
) -> Result<Vec<Branch>> {
    let mut query =
        vec![("per_page", BRANCH_LIMIT.to_string()), ("sort", "updated_desc".to_owned())];
    if let Some(search) = search.map(str::trim).filter(|search| !search.is_empty()) {
        query.push(("search", search.to_owned()));
    }
    let path = format!("{}/repository/branches", project_path(repo));
    let page: Vec<BranchDto> = client.get(&path, &query).await?;
    Ok(page
        .into_iter()
        .take(BRANCH_LIMIT)
        .map(|branch| Branch {
            name: branch.name,
            committed_at: branch.commit.and_then(|commit| commit.committed_date),
            is_default: branch.default,
        })
        .collect())
}
