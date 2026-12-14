//! The branches a branch picker offers: one GraphQL query for the default branch and the refs.

use review_core::{BRANCH_LIMIT, Branch, Result, Timestamp};
use serde::Deserialize;
use serde_json::json;

use crate::client::GitHubClient;
use crate::graphql;
use crate::repo_key::RepoKey;

/// `Repository.refs` takes `query` ("Filters refs with query on name") and `orderBy`
/// (<https://docs.github.com/en/graphql/reference/repos>). `RefOrderField` documents
/// `TAG_COMMIT_DATE` as the commit date order "if the ref prefix is refs/tags/", so for branches
/// the order is asked for and the answer is sorted by `committedDate` again here.
const BRANCHES: &str = "query($owner: String!, $name: String!, $first: Int!, $query: String) { repository(owner: $owner, name: $name) { defaultBranchRef { name } refs(refPrefix: \"refs/heads/\", first: $first, query: $query, orderBy: { field: TAG_COMMIT_DATE, direction: DESC }) { nodes { name target { ... on Commit { committedDate } } } } } }";

#[derive(Deserialize)]
struct Data {
    repository: Repository,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Repository {
    default_branch_ref: Option<RefName>,
    refs: graphql::Connection<Ref>,
}

#[derive(Deserialize)]
struct RefName {
    name: String,
}

#[derive(Deserialize)]
struct Ref {
    name: String,
    target: Option<Target>,
}

/// The ref's commit; a branch always points at one, so other targets read as no date.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Target {
    #[serde(default, with = "time::serde::rfc3339::option")]
    committed_date: Option<Timestamp>,
}

/// At most [`BRANCH_LIMIT`] branches of `key`, the most recently committed first, filtered by name
/// on GitHub when `search` is set. GraphQL needs a token on GitHub.
pub(crate) async fn list(
    client: &GitHubClient,
    key: &str,
    search: Option<&str>,
) -> Result<Vec<Branch>> {
    let repo = RepoKey::parse(key)?;
    let search = search.map(str::trim).filter(|search| !search.is_empty());
    let variables =
        json!({ "owner": repo.owner, "name": repo.name, "first": BRANCH_LIMIT, "query": search });
    let data: Data = graphql::execute(client, "Listing branches", BRANCHES, variables).await?;
    Ok(to_branches(data.repository))
}

fn to_branches(repository: Repository) -> Vec<Branch> {
    let default = repository.default_branch_ref.map(|branch| branch.name);
    let (_, refs) = repository.refs.into_nodes();
    let mut branches: Vec<Branch> = refs
        .into_iter()
        .map(|branch| Branch {
            is_default: default.as_deref() == Some(branch.name.as_str()),
            committed_at: branch.target.and_then(|target| target.committed_date),
            name: branch.name,
        })
        .collect();
    branches.sort_by_key(|branch| std::cmp::Reverse(branch.committed_at));
    branches.truncate(BRANCH_LIMIT);
    branches
}
