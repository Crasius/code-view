//! The signed-in user, the repositories a connection reaches, git remotes and branches.
//!
//! Which repositories a connection reaches, read in `ApiRepositoryControllerBase` and measured on
//! 4.48.0 with a second user who collaborates on another user's private repository:
//! `GET /user/repos` and `GET /user/orgs` answer 404 (fixed in 4.49, where `/user/repos` still
//! names the user's own repositories only), `GET /repositories` names public repositories only
//! (`getPublicRepositories`), and `GET /users/{owner}/repos` (the same query as
//! `/orgs/{owner}/repos`) names every repository of one owner, user or group, that the caller may
//! see: public ones, and private ones of its own, of its groups and those it collaborates on (an
//! administrator sees all). No route lists a user's collaborations across owners.
//!
//! So a connection with chosen owners lists each owner's. One without walks every owner the host
//! names ([`walk`]: `GET /users`, `GET /organizations`, the user's groups from
//! `GET /users/{login}/orgs`, then one listing per owner, at most [`MAX_OWNERS`], the user and the
//! groups first): about as many requests as the host has accounts, up to 103. The overview's reach
//! ([`reachable`]) keeps what the user is a member of: the user's own repositories, those of the
//! user's groups, and other private ones (collaborations); the repository search ([`list`]) also
//! keeps other public ones. Both put the closest first. An anonymous connection lists the public
//! repositories.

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

/// The repositories the user sees whose key contains `search` (without regard to case).
pub(crate) async fn list(
    client: &GitBucketClient,
    search: Option<&str>,
) -> Result<Vec<RepositoryInfo>> {
    let needle = search.map(str::trim).filter(|term| !term.is_empty()).map(str::to_lowercase);
    let repositories = match chosen(client).await {
        Some(repositories) => repositories?,
        None => walk(client).await?.repositories,
    };
    let matching = repositories.into_iter().filter(|repository| {
        needle.as_deref().is_none_or(|needle| repository.full_name.to_lowercase().contains(needle))
    });
    Ok(matching.take(MAX_REPOSITORIES).map(mapping::repository).collect())
}

/// The repositories the overview reaches (module doc), each once.
pub(crate) async fn reachable(client: &GitBucketClient) -> Result<Vec<RepositoryDto>> {
    if let Some(repositories) = chosen(client).await {
        return repositories;
    }
    let walk = walk(client).await?;
    let members =
        walk.repositories.iter().filter(|repository| walk.closeness(repository) < OTHER_PUBLIC);
    Ok(members.cloned().collect())
}

/// The repositories of the chosen owners, or the public ones without a token; `None` when the
/// connection walks every owner.
async fn chosen(client: &GitBucketClient) -> Option<Result<Vec<RepositoryDto>>> {
    let chosen: Vec<String> = chosen_owners(client).collect();
    if !chosen.is_empty() {
        return Some(repositories_of(client, &chosen).await);
    }
    if !client.has_token() {
        return Some(client.get_json("/repositories").await);
    }
    None
}

/// [`Walk::closeness`] of another owner's public repository.
const OTHER_PUBLIC: u8 = 3;

/// What a walk over every owner found.
pub(crate) struct Walk {
    /// Every repository the user sees, closest first, each once.
    pub repositories: Vec<RepositoryDto>,
    pub login: String,
    /// Every group the host names.
    pub groups: Vec<GroupDto>,
    /// The groups the user is a member of.
    member_of: Vec<String>,
}

impl Walk {
    /// 0 for the user's own repository, 1 for one of the user's groups, 2 for another private one
    /// (a collaboration), [`OTHER_PUBLIC`] for another public one.
    fn closeness(&self, repository: &RepositoryDto) -> u8 {
        let owner = owner_of(repository);
        if owner.eq_ignore_ascii_case(&self.login) {
            0
        } else if self.member_of.iter().any(|group| group.eq_ignore_ascii_case(owner)) {
            1
        } else if repository.private {
            2
        } else {
            OTHER_PUBLIC
        }
    }
}

pub(crate) fn owner_of(repository: &RepositoryDto) -> &str {
    repository.full_name.split('/').next().unwrap_or_default()
}

/// Every repository of every owner the host names that the user sees (module doc).
pub(crate) async fn walk(client: &GitBucketClient) -> Result<Walk> {
    let login = client.login().await?;
    let member_path = format!("/users/{}/orgs", urlencoding::encode(&login));
    let (groups, users, member_of) = tokio::try_join!(
        client.get_json::<Vec<GroupDto>>("/organizations"),
        client.get_json::<Vec<UserDto>>("/users"),
        client.get_json::<Vec<GroupDto>>(&member_path),
    )?;
    let member_of: Vec<String> = member_of.into_iter().map(|group| group.login).collect();
    let mut owners = vec![login.clone()];
    let names = member_of.iter().cloned().chain(groups.iter().map(|group| group.login.clone()));
    for owner in names.chain(users.into_iter().map(|user| user.login)) {
        if !owners.iter().any(|known| known.eq_ignore_ascii_case(&owner)) {
            owners.push(owner);
        }
    }
    owners.truncate(MAX_OWNERS);
    let repositories = repositories_of(client, &owners).await?;
    let mut walk = Walk { repositories: Vec::new(), login, groups, member_of };
    let mut ranked: Vec<(u8, RepositoryDto)> = repositories
        .into_iter()
        .map(|repository| (walk.closeness(&repository), repository))
        .collect();
    ranked.sort_by_key(|(closeness, _)| *closeness);
    walk.repositories = ranked.into_iter().map(|(_, repository)| repository).collect();
    Ok(walk)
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
