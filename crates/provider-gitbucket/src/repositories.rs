//! The signed-in user, the repositories a connection reaches, git remotes and branches.
//!
//! Which repositories a connection reaches ([`reachable`]), read in `ApiRepositoryControllerBase`
//! and measured on 4.48.0 with a second user who collaborates on another user's private
//! repository: `GET /user/repos` and `GET /user/orgs` answer 404 (fixed in 4.49, where
//! `/user/repos` still names the user's own repositories only), `GET /repositories` names public
//! repositories only (`getPublicRepositories`), and `GET /users/{owner}/repos` (the same query as
//! `/orgs/{owner}/repos`) names every repository of one owner, user or group, that the caller may
//! see: public ones, and private ones of its own, of its groups and those it collaborates on. No
//! route lists a user's collaborations across owners. So a connection with chosen owners lists
//! each owner's; one without walks every owner the host names (`GET /users` and
//! `GET /organizations`), at most [`MAX_OWNERS`], the user first, and orders what it finds by how
//! close it is: the user's own, then other private ones (groups, collaborations), then other public
//! ones. An anonymous connection lists the public repositories.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use review_core::{BRANCH_LIMIT, Branch, GitRemote, RepositoryInfo, Result, UserIdentity};

use crate::client::GitBucketClient;
use crate::dto::{BranchDto, GroupDto, RepositoryDto, UserDto};
use crate::mapping;
use crate::repo_key::RepoKey;

/// Repositories [`list`] answers at most (the trait's bound) and the reach finds at most: our
/// own number, in the hosts' order (most recent activity first, owner by owner).
pub(crate) const MAX_REPOSITORIES: usize = 100;

/// Owners a walk over every owner asks at most, one request each: our own number. The user and the
/// groups come first, so a cut leaves out other users only.
pub(crate) const MAX_OWNERS: usize = 100;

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
    let chosen: Vec<String> = chosen_owners(client).collect();
    if !chosen.is_empty() {
        return repositories_of(client, &chosen).await;
    }
    if !client.has_token() {
        return client.get_json("/repositories").await;
    }
    everything(client).await
}

/// Every repository of every owner the host names that the user sees, closest first (module doc).
pub(crate) async fn everything(client: &GitBucketClient) -> Result<Vec<RepositoryDto>> {
    let login = client.login().await?;
    let (groups, users) = tokio::try_join!(
        client.get_json::<Vec<GroupDto>>("/organizations"),
        client.get_json::<Vec<UserDto>>("/users"),
    )?;
    let mut owners = vec![login.clone()];
    for owner in
        groups.into_iter().map(|group| group.login).chain(users.into_iter().map(|user| user.login))
    {
        if !owners.iter().any(|known| known.eq_ignore_ascii_case(&owner)) {
            owners.push(owner);
        }
    }
    owners.truncate(MAX_OWNERS);
    let mut repositories = repositories_of(client, &owners).await?;
    repositories.sort_by_key(|repository| closeness(repository, &login));
    Ok(repositories)
}

/// 0 for the user's own repository, 1 for another private one, 2 for another public one.
fn closeness(repository: &RepositoryDto, login: &str) -> u8 {
    let owner = repository.full_name.split('/').next().unwrap_or_default();
    if owner.eq_ignore_ascii_case(login) {
        0
    } else if repository.private {
        1
    } else {
        2
    }
}

/// The repositories of `owners` the caller sees, in their order, each once.
async fn repositories_of(
    client: &GitBucketClient,
    owners: &[String],
) -> Result<Vec<RepositoryDto>> {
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
