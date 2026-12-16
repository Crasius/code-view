//! Connection setup: where a GitBucket token is made, what it can do, which owners it reaches and
//! what a refusal means.
//!
//! A GitBucket personal access token has no scopes: it acts with every right of its owner. So a
//! check proves the sign-in and reads what the platform itself lacks (votes, line comments, CI
//! jobs) as limits, never as a missing permission of the token; writes stay unverified, since only
//! a write could prove the account may write to a repository.
//!
//! GitBucket answers a wrong token with 401 `Bad credentials`, and a signed-in account that may not
//! do something with 401 `Requires authentication` too (its `Unauthorized()` for "not editable",
//! "issues not readable"), so the body tells a rejected token from a refused account.

use review_core::setup::{
    Access, AccessProblem, AccessReport, Feature, FeatureCheck, ScopeCandidate, ScopeKind,
    TokenGuide, TokenRecipe, TokenSetting, generic_denial,
};
use review_core::{ProviderError, Result};

use crate::client::GitBucketClient;
use crate::dto::GroupDto;
use crate::repositories;

/// Where to make a token on the host at `base_url`: the account's Applications page when the login
/// is known, else the host (the page's address names the login).
pub fn token_guide(base_url: &str, login: Option<&str>) -> TokenGuide {
    let base = base_url.trim_end_matches('/');
    let create_url = match login {
        Some(login) => applications_page(base, login),
        None => base.to_owned(),
    };
    TokenGuide {
        recommended: TokenRecipe {
            title: "Personal access token".to_owned(),
            create_url,
            is_prefilled: false,
            summary: "A GitBucket token acts with all of your account's rights: pull requests, \
                      comments, labels, merging, commit statuses and git."
                .to_owned(),
            settings: vec![TokenSetting::new(
                "Account settings > Applications > Generate new token",
                "GitBucket tokens have no scopes; give the token a name and copy it once shown.",
            )],
            caveats: Vec::new(),
        },
        alternative: None,
    }
}

fn applications_page(base: &str, login: &str) -> String {
    format!("{base}/{}/_application", urlencoding::encode(login))
}

/// Signs in with `GET /user` and reports what GitBucket offers; only reads.
pub(crate) async fn inspect(client: &GitBucketClient) -> Result<AccessReport> {
    let user = client.me().await?;
    let write = "Needs write access to the repository; only a write could prove it.";
    let checks = vec![
        FeatureCheck::new(Feature::ReadPullRequests, Access::Granted, "Signed in."),
        FeatureCheck::new(Feature::Vote, Access::Limited, "GitBucket has no approvals or votes."),
        FeatureCheck::new(
            Feature::Comment,
            Access::Limited,
            "General comments only: GitBucket has no comments on diff lines and no resolving.",
        ),
        FeatureCheck::new(Feature::Labels, Access::Unverified, write),
        FeatureCheck::new(Feature::Merge, Access::Unverified, write),
        FeatureCheck::new(
            Feature::Pipelines,
            Access::Limited,
            "Commit statuses only: GitBucket has no CI jobs or logs.",
        ),
        FeatureCheck::new(
            Feature::GitClone,
            Access::Granted,
            "Git takes your login and the token.",
        ),
    ];
    Ok(AccessReport {
        user,
        token_kind: "Personal access token".to_owned(),
        scopes: Vec::new(),
        expires_at: None,
        checks,
        notes: Vec::new(),
    })
}

/// The user's own account, every organization the host lists (`GET /organizations`, the groups
/// the user sees in GitBucket), then every other user whose private repositories the user reaches
/// (collaborations, found as [`repositories::everything`] finds them), each kind by name.
pub(crate) async fn discover(client: &GitBucketClient) -> Result<Vec<ScopeCandidate>> {
    let login = client.login().await?;
    let (mut groups, reached) = tokio::try_join!(
        client.get_json::<Vec<GroupDto>>("/organizations"),
        repositories::everything(client),
    )?;
    groups.sort_by_key(|group| group.login.to_lowercase());
    let mut collaborations: Vec<String> = Vec::new();
    for repository in reached.iter().filter(|repository| repository.private) {
        let owner = repository.full_name.split('/').next().unwrap_or_default();
        let is_known = owner.eq_ignore_ascii_case(&login)
            || groups.iter().any(|group| group.login.eq_ignore_ascii_case(owner))
            || collaborations.iter().any(|known| known.eq_ignore_ascii_case(owner));
        if !is_known {
            collaborations.push(owner.to_owned());
        }
    }
    collaborations.sort_by_key(|owner| owner.to_lowercase());
    let account =
        ScopeCandidate { key: login.clone(), display_name: login, kind: ScopeKind::Account };
    let organizations = groups.into_iter().map(|group| ScopeCandidate {
        display_name: group
            .description
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| group.login.clone()),
        key: group.login,
        kind: ScopeKind::Organization,
    });
    let users = collaborations.into_iter().map(|owner| ScopeCandidate {
        display_name: owner.clone(),
        key: owner,
        kind: ScopeKind::User,
    });
    Ok(std::iter::once(account).chain(organizations).chain(users).collect())
}

/// A 401 read by its body (module doc); a 403 as on every platform.
pub(crate) fn explain(client: &GitBucketClient, error: &ProviderError) -> Option<AccessProblem> {
    let ProviderError::Status { status: 401, body, .. } = error else {
        return generic_denial(error);
    };
    let page = client.known_login().map_or_else(
        || client.web_root().to_owned(),
        |login| applications_page(client.web_root(), &login),
    );
    let (title, fix) = if !client.has_token() {
        (
            "GitBucket asks to sign in for this.".to_owned(),
            format!("Create a personal access token on {page} and add it to this connection."),
        )
    } else if body.contains("Bad credentials") {
        (
            "The token was rejected. It may have been deleted.".to_owned(),
            format!("Create a new token on {page} and paste it into this connection."),
        )
    } else {
        (
            "GitBucket refused this for your account.".to_owned(),
            "Ask a repository owner for write access, or act on your own comments only.".to_owned(),
        )
    };
    Some(AccessProblem { status: 401, title, fix, actions: Vec::new() })
}
