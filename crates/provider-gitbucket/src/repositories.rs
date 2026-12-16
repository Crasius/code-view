//! The signed-in user, the repositories a connection reaches, git remotes and branches.
//!
//! Which repositories a connection reaches ([`reachable`]): GitBucket 4.48.0 answers
//! `GET /user/repos` and `GET /user/orgs` with 404 (fixed in 4.49), and `GET /repositories` lists
//! public repositories only (`getPublicRepositories`). `GET /users/{owner}/repos` lists the
//! repositories of one owner, user or group alike, that the caller may see (the same query as
//! `/orgs/{owner}/repos`). So a connection with chosen owners lists each owner's; one without lists
//! the user's own and those of each group `GET /users/{login}/orgs` names; an anonymous one lists
//! the public repositories. Not reached that way: another user's private repository the user
//! collaborates on, which no API listing names; it is still opened by its key.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use review_core::{BRANCH_LIMIT, Branch, GitRemote, RepositoryInfo, Result, UserIdentity};

use crate::client::GitBucketClient;
use crate::dto::{BranchDto, GroupDto, RepositoryDto};
use crate::mapping;
use crate::repo_key::RepoKey;

/// Repositories [`list`] answers at most (the trait's bound) and the reach finds at most: our
/// own number, in the hosts' order (most recent activity first, owner by owner).
pub(crate) const MAX_REPOSITORIES: usize = 100;

pub(crate) async fn current_user(client: &GitBucketClient) -> Result<UserIdentity> {
    client.me().await
}

/// The reachable repositories whose key contains `search` (without regard to case).
pub(crate) async fn list(
    client: &GitBucketClient,
    search: Option<&str>,
) -> Result<Vec<RepositoryInfo>> {
    let needle = search.map(str::trim).filter(|term| !term.is_empty()).map(str::to_lowercase);
    let repositories = reachable(client).await?;
    let matching = repositories.into_iter().filter(|repository| {
        needle.as_deref().is_none_or(|needle| repository.full_name.to_lowercase().contains(needle))
    });
    Ok(matching.take(MAX_REPOSITORIES).map(mapping::repository).collect())
}

/// Every repository the connection reaches (module doc), each once.
pub(crate) async fn reachable(client: &GitBucketClient) -> Result<Vec<RepositoryDto>> {
    let mut owners: Vec<String> = chosen_owners(client).collect();
    if owners.is_empty() {
        if !client.has_token() {
            return client.get_json("/repositories").await;
        }
        let login = client.login().await?;
        let groups: Vec<GroupDto> =
            client.get_json(&format!("/users/{}/orgs", urlencoding::encode(&login))).await?;
        owners =
            std::iter::once(login).chain(groups.into_iter().map(|group| group.login)).collect();
    }
    let paths: Vec<String> =
        owners.iter().map(|owner| format!("/users/{}/repos", urlencoding::encode(owner))).collect();
    let lists = futures_util::future::join_all(
        paths.iter().map(|path| client.get_json::<Vec<RepositoryDto>>(path)),
    )
    .await;
    let mut repositories: Vec<RepositoryDto> = Vec::new();
    for list in lists {
        for repository in list? {
            let is_new = !repositories
                .iter()
                .any(|seen| seen.full_name.eq_ignore_ascii_case(&repository.full_name));
            if is_new {
                repositories.push(repository);
            }
        }
    }
    Ok(repositories)
}

/// The owners the connection chose ("everything this token can see" chooses none).
pub(crate) fn chosen_owners(client: &GitBucketClient) -> impl Iterator<Item = String> + '_ {
    let chosen = client.connection().organizations.iter().map(|owner| owner.trim());
    chosen.filter(|owner| !owner.is_empty()).map(str::to_owned)
}

/// `{base}/git/{owner}/{repository}.git`. Git over HTTP takes Basic `login:token` and only with
/// the token owner's login (`GitAuthenticationFilter.authenticateByHeader`), so the login is
/// looked up once and kept.
pub(crate) async fn git_remote(client: &GitBucketClient, repo: &str) -> Result<GitRemote> {
    let key = RepoKey::parse(repo)?;
    let clone_url = format!("{}/git/{}/{}.git", client.web_root(), key.owner, key.name);
    let authorization_header = match client.connection().token() {
        Some(token) => {
            let login = client.login().await?;
            Some(format!("Basic {}", STANDARD.encode(format!("{login}:{token}"))))
        }
        None => None,
    };
    Ok(GitRemote { clone_url, authorization_header })
}

/// The branches of `repo`, by name with the default branch first, filtered by name when `search`
/// is set: the listing takes no parameters and names no commit dates, so filter and order are
/// ours. Two requests: the branches and the repository for its default branch.
pub(crate) async fn branches(
    client: &GitBucketClient,
    repo: &str,
    search: Option<&str>,
) -> Result<Vec<Branch>> {
    let key = RepoKey::parse(repo)?;
    let needle = search.map(str::trim).filter(|term| !term.is_empty()).map(str::to_lowercase);
    let (branches_path, repository_path) = (format!("{}/branches", key.api_path()), key.api_path());
    let (listed, repository) = tokio::try_join!(
        client.get_json::<Vec<BranchDto>>(&branches_path),
        client.get_json::<RepositoryDto>(&repository_path),
    )?;
    let default = repository.default_branch;
    let mut branches: Vec<Branch> = listed
        .into_iter()
        .filter(|branch| {
            needle.as_deref().is_none_or(|needle| branch.name.to_lowercase().contains(needle))
        })
        .map(|branch| Branch {
            is_default: default.as_deref() == Some(branch.name.as_str()),
            committed_at: None,
            name: branch.name,
        })
        .collect();
    branches.sort_by(|one, other| {
        other.is_default.cmp(&one.is_default).then(one.name.cmp(&other.name))
    });
    branches.truncate(BRANCH_LIMIT);
    Ok(branches)
}
