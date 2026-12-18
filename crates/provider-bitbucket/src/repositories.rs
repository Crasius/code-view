//! The signed-in user, the workspaces and repositories a connection reaches, git remotes and
//! branches.
//!
//! The cross-workspace listings (`/repositories`, `/workspaces`) ended on 2026-04-14; what a token
//! reaches is `GET /user/workspaces`, then `GET /repositories/{workspace}` per workspace
//! (<https://developer.atlassian.com/cloud/bitbucket/rest/api-group-workspaces/>). A connection
//! that chose workspaces asks only those. `role=member` keeps the repositories the user may read
//! explicitly (documented on the repository listing); an anonymous connection asks without it and
//! sees the public ones.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use futures_util::future::try_join_all;
use review_core::{BRANCH_LIMIT, Branch, GitRemote, RepositoryInfo, Result, UserIdentity};

use crate::client::{BitbucketClient, RepoKey, bbql_string, encode};
use crate::dto::{BranchDto, RepositoryDto, WorkspaceAccessDto};
use crate::mapping;

/// Repositories [`list`] answers at most: the trait's bound.
pub(crate) const MAX_REPOSITORIES: usize = 100;

/// Workspaces a connection without chosen ones walks at most: our own number.
pub(crate) const MAX_WORKSPACES: usize = 100;

/// The user name Bitbucket takes with an API token over git (documented on
/// <https://support.atlassian.com/bitbucket-cloud/docs/using-api-tokens/>).
const GIT_USER: &str = "x-bitbucket-api-token-auth";

pub(crate) async fn current_user(client: &BitbucketClient) -> Result<UserIdentity> {
    client.me().await
}

/// The workspace slugs the connection reaches: its chosen ones, else `GET /user/workspaces`.
pub(crate) async fn workspaces(client: &BitbucketClient) -> Result<Vec<String>> {
    let chosen = client.chosen_workspaces();
    if !chosen.is_empty() {
        return Ok(chosen);
    }
    Ok(accessible(client).await?.into_iter().map(|(slug, _)| slug).collect())
}

/// Every workspace `GET /user/workspaces` names, by slug and name (the slug where it has none),
/// sorted by slug (the only sort it takes).
pub(crate) async fn accessible(client: &BitbucketClient) -> Result<Vec<(String, String)>> {
    client.require_token("Listing your workspaces")?;
    let query = [("sort", "slug".to_owned()), ("pagelen", "100".to_owned())];
    let pages =
        client.pages::<WorkspaceAccessDto>("/user/workspaces", &query, MAX_WORKSPACES).await?;
    let named = pages.items.into_iter().filter_map(|access| {
        let workspace = access.workspace?;
        let slug = workspace.slug.filter(|slug| !slug.is_empty())?;
        let name = workspace.name.filter(|name| !name.trim().is_empty()).unwrap_or(slug.clone());
        Some((slug, name))
    });
    Ok(named.collect())
}

/// The newest `limit` repositories of `workspace` by update, whose name contains `search` where set.
pub(crate) async fn of_workspace(
    client: &BitbucketClient,
    workspace: &str,
    search: Option<&str>,
    limit: usize,
) -> Result<Vec<RepositoryDto>> {
    let mut query =
        vec![("sort", "-updated_on".to_owned()), ("pagelen", limit.clamp(10, 100).to_string())];
    if client.has_token() {
        query.push(("role", "member".to_owned()));
    }
    if let Some(search) = search {
        query.push(("q", format!("name ~ {}", bbql_string(search))));
    }
    let path = format!("/repositories/{}", encode(workspace));
    Ok(client.pages::<RepositoryDto>(&path, &query, limit).await?.items)
}

/// The repositories the user sees whose name contains `search`, newest update first.
pub(crate) async fn list(
    client: &BitbucketClient,
    search: Option<&str>,
) -> Result<Vec<RepositoryInfo>> {
    let search = search.map(str::trim).filter(|term| !term.is_empty());
    let workspaces = workspaces(client).await?;
    let lists = try_join_all(
        workspaces
            .iter()
            .map(|workspace| of_workspace(client, workspace, search, MAX_REPOSITORIES)),
    )
    .await?;
    let mut repositories: Vec<RepositoryDto> = lists.into_iter().flatten().collect();
    repositories.sort_by_key(|repository| std::cmp::Reverse(repository.updated_on));
    repositories.truncate(MAX_REPOSITORIES);
    let web_root = client.web_root();
    Ok(repositories.into_iter().map(|dto| mapping::repository(dto, web_root)).collect())
}

/// `{web}/{workspace}/{repo}.git`, with the token as the password of [`GIT_USER`].
pub(crate) fn git_remote(client: &BitbucketClient, repo: &str) -> Result<GitRemote> {
    let key = RepoKey::parse(repo)?;
    let clone_url = format!("{}/{}/{}.git", client.web_root(), key.workspace, key.slug);
    let authorization_header = client
        .connection()
        .token()
        .map(|token| format!("Basic {}", STANDARD.encode(format!("{GIT_USER}:{token}"))));
    Ok(GitRemote { clone_url, authorization_header })
}

/// The branches of `repo` in natural name order (documented: `sort=name`), the default branch
/// first, filtered by name on the host when `search` is set. Two requests: the branches and the
/// repository for its main branch.
pub(crate) async fn branches(
    client: &BitbucketClient,
    repo: &str,
    search: Option<&str>,
) -> Result<Vec<Branch>> {
    let key = RepoKey::parse(repo)?;
    let mut query = vec![("sort", "name".to_owned()), ("pagelen", BRANCH_LIMIT.to_string())];
    if let Some(search) = search.map(str::trim).filter(|term| !term.is_empty()) {
        query.push(("q", format!("name ~ {}", bbql_string(search))));
    }
    let (path, repository_path) = (format!("{}/refs/branches", key.path()), key.path());
    let (listed, repository) = tokio::try_join!(
        client.pages::<BranchDto>(&path, &query, BRANCH_LIMIT),
        client.get_json::<RepositoryDto>(&repository_path, &[]),
    )?;
    let default = repository.mainbranch.and_then(|branch| branch.name);
    let mut branches: Vec<Branch> = listed
        .items
        .into_iter()
        .map(|branch| Branch {
            is_default: default.as_deref() == Some(branch.name.as_str()),
            committed_at: branch.target.and_then(|target| target.date),
            name: branch.name,
        })
        .collect();
    branches.sort_by_key(|branch| !branch.is_default);
    Ok(branches)
}
