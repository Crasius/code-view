//! Assignees, GitBucket's stand-in for reviewers: GitBucket has no reviews, and its API reads a
//! pull request's assignees (`mapping.rs`) but changes none (no `issues/{n}/assignees` route,
//! `PATCH /pulls/{n}` ignores `assignees`; measured on 4.48.0 and master). The sidebar of its pull
//! request page does, with the web session the connection's password opens:
//!
//! - `POST /{o}/{r}/issues/{n}/assignee/new` and `.../assignee/delete`, field `assigneeUserName`
//!   (`IssuesController`, pull requests are issues): 200 with an empty body; 401 to anyone who may
//!   not write to the repository, also to a visitor without a session.
//! - Neither checks its input: an unknown login is stored (the API then leaves it out), assigning
//!   someone twice answers 500, removing someone not assigned answers 200. So adding first looks
//!   the account up (`GET /users/{login}`) and reads the pull request's assignees, and removing
//!   takes the login from them.

use review_core::{ProviderError, Result};
use urlencoding::encode;

use crate::client::GitBucketClient;
use crate::dto::UserDto;
use crate::pull_requests;
use crate::repo_key::RepoKey;
use crate::web::session::{Ask, SIGN_IN_PATH, require_password};

/// Assigns the account `user` (a login, `@` allowed) unless it is assigned already.
pub(crate) async fn add(
    client: &GitBucketClient,
    key: &str,
    number: u64,
    user: &str,
) -> Result<()> {
    client.require_token("Adding an assignee")?;
    require_password(client)?;
    let wanted = user.trim().trim_start_matches('@');
    if wanted.is_empty() {
        return Err(ProviderError::Local("Enter a GitBucket login.".to_owned()));
    }
    let repo = RepoKey::parse(key)?;
    let (account, pull) =
        tokio::try_join!(account(client, wanted), pull_requests::fetch(client, &repo, number))?;
    let assigned = pull.assignees.unwrap_or_default();
    if assigned.iter().any(|assignee| assignee.login.eq_ignore_ascii_case(&account.login)) {
        return Ok(());
    }
    send(client, &repo, number, "new", &account.login).await
}

/// Unassigns the account whose id is `reviewer_id`; nothing to do when it is not assigned.
pub(crate) async fn remove(
    client: &GitBucketClient,
    key: &str,
    number: u64,
    reviewer_id: &str,
) -> Result<()> {
    client.require_token("Removing an assignee")?;
    require_password(client)?;
    let repo = RepoKey::parse(key)?;
    let pull = pull_requests::fetch(client, &repo, number).await?;
    let assigned = pull.assignees.unwrap_or_default();
    let Some(assignee) = assigned.iter().find(|assignee| assignee.id.to_string() == reviewer_id)
    else {
        return Ok(());
    };
    send(client, &repo, number, "delete", &assignee.login).await
}

/// The account `login` names; a login GitBucket does not know is refused before any form.
async fn account(client: &GitBucketClient, login: &str) -> Result<UserDto> {
    match client.get_json(&format!("/users/{}", encode(login))).await {
        Err(ProviderError::Status { status: 404, .. }) => {
            Err(ProviderError::Local(format!("GitBucket has no user '{login}'.")))
        }
        other => other,
    }
}

/// The sidebar's form (module doc). Its 401 after a fresh sign-in is the repository's refusal, not
/// the password's: it reads as one.
async fn send(
    client: &GitBucketClient,
    repo: &RepoKey<'_>,
    number: u64,
    action: &str,
    login: &str,
) -> Result<()> {
    let path =
        format!("/{}/{}/issues/{number}/assignee/{action}", encode(repo.owner), encode(repo.name));
    let form = [("assigneeUserName", login)];
    let ask = Ask { path: &path, form: Some(&form), is_hidden_without_session: false };
    match client.session().send(client, &ask).await {
        Ok(_) => Ok(()),
        Err(ProviderError::Status { status: 401, path, .. }) if path != SIGN_IN_PATH => {
            Err(ProviderError::Status {
                status: 403,
                path,
                body: r#"{"message":"GitBucket refused: only those who may write to the repository can change its assignees."}"#.to_owned(),
            })
        }
        Err(error) => Err(error),
    }
}
