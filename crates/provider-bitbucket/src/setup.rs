//! Signing in to Bitbucket Cloud: an API token with scopes, made on the Atlassian account's
//! security page and sent as a bearer token, so no email is needed
//! (<https://support.atlassian.com/bitbucket-cloud/docs/using-api-tokens/>). App passwords no
//! longer work (disabled 2026-06-09).
//!
//! Bitbucket names a token's scopes nowhere (no header, no endpoint), and its scopes imply nothing
//! (a write scope does not grant the read one). So the access check proves each read scope by one
//! read of its own ([`inspect`]): `GET /user`, `GET /user/workspaces`, one workspace's
//! repositories, one repository's pull requests and its pipelines. A refused probe names its scope:
//! the one a 403 body names (`error.detail.required`, the shape Bitbucket's OAuth scope refusals
//! take; for API tokens an assumption to verify live), else the scope the endpoint's docs require.
//! Write scopes stay unverified, since only a write could prove them.

use review_core::setup::{
    Access, AccessProblem, AccessReport, Credential, Feature, FeatureCheck, ProblemAction,
    ScopeCandidate, ScopeKind, TokenRecipe, TokenSetting, generic_denial,
};
use review_core::{ProviderError, Result, TokenGuide};
use serde_json::Value;

use crate::client::{BitbucketClient, RepoKey};
use crate::dto::Page;
use crate::repositories;

/// Where Atlassian makes API tokens; the page takes no pre-filled scopes.
pub const TOKEN_PAGE: &str = "https://id.atlassian.com/manage-profile/security/api-tokens";

const READ_WORKSPACE: &str = "read:workspace:bitbucket";
const READ_REPOSITORY: &str = "read:repository:bitbucket";
const READ_PULL_REQUEST: &str = "read:pullrequest:bitbucket";
const WRITE_PULL_REQUEST: &str = "write:pullrequest:bitbucket";
const READ_PIPELINE: &str = "read:pipeline:bitbucket";

/// The token recipe: one API token for Bitbucket with the scopes the app reads and writes with.
/// Atlassian's scopes imply nothing, so each read and write scope is listed.
pub fn token_guide() -> TokenGuide {
    let scope = |name: &str, reason: &str| TokenSetting::new(name, reason);
    TokenGuide {
        recommended: TokenRecipe {
            title: "API token with scopes".to_owned(),
            create_url: TOKEN_PAGE.to_owned(),
            is_prefilled: false,
            summary: "Choose \"Create API token with scopes\", pick the app Bitbucket and select \
                      these scopes. The token acts only within them, for at most a year."
                .to_owned(),
            settings: vec![
                scope("read:user:bitbucket", "Who you are, for your own pull requests."),
                scope(READ_WORKSPACE, "The workspaces whose pull requests you see."),
                scope(
                    READ_REPOSITORY,
                    "Repositories, branches, changed lines, commit statuses and git.",
                ),
                scope(READ_PULL_REQUEST, "Pull requests, comments and reviewers."),
                scope(
                    WRITE_PULL_REQUEST,
                    "Commenting, approving, requesting changes, merging and declining.",
                ),
                scope(READ_PIPELINE, "Pipelines, steps and their logs."),
                scope("write:pipeline:bitbucket", "Running a pipeline again."),
            ],
            caveats: vec![
                "Atlassian shows the token once; copy it before closing the page.".to_owned(),
            ],
        },
        alternative: None,
    }
}

/// What one read probe found.
enum Probe {
    Passed,
    /// Refused for the named scopes.
    Denied(String),
    /// Not asked: an earlier probe found nothing to ask about.
    Skipped,
    Failed(String),
}

impl Probe {
    fn of<T>(answer: &Result<T>, scope: &str) -> Self {
        match answer {
            Ok(_) => Probe::Passed,
            Err(error) if error.status() == Some(403) => {
                Probe::Denied(required_scopes(error).unwrap_or_else(|| scope.to_owned()))
            }
            Err(error) => Probe::Failed(error.to_string()),
        }
    }

    fn check(&self, feature: Feature, granted: &str) -> FeatureCheck {
        match self {
            Probe::Passed => FeatureCheck::new(feature, Access::Granted, granted),
            Probe::Denied(scopes) => {
                FeatureCheck::new(feature, Access::Missing, format!("Needs the scope {scopes}."))
            }
            Probe::Skipped => FeatureCheck::new(
                feature,
                Access::Unverified,
                "No repository to check it on: the token reaches none.",
            ),
            Probe::Failed(message) => FeatureCheck::new(
                feature,
                Access::Unverified,
                format!("Bitbucket did not answer the check: {message}"),
            ),
        }
    }
}

/// Signs in with `GET /user` and proves each read scope with one read (module doc); only reads.
pub(crate) async fn inspect(client: &BitbucketClient) -> Result<AccessReport> {
    let user = client.me().await?;
    let accessible = repositories::accessible(client).await;
    let workspaces = Probe::of(&accessible, READ_WORKSPACE);
    let chosen = client.chosen_workspaces();
    let listed = accessible.unwrap_or_default().into_iter().map(|(slug, _)| slug);
    let first = chosen.into_iter().chain(listed).next();
    let (repositories, repository) = match first {
        Some(workspace) => {
            let answer = repositories::of_workspace(client, &workspace, None, 1).await;
            let first = answer
                .as_ref()
                .ok()
                .and_then(|found| found.first())
                .map(|dto| dto.full_name.clone());
            (Probe::of(&answer, READ_REPOSITORY), first)
        }
        None => (Probe::Skipped, None),
    };
    let (pulls, pipelines) = match repository {
        Some(key) => {
            let repo = RepoKey::parse(&key)?;
            let query = [("pagelen", "10".to_owned())];
            let pulls_path = format!("{}/pullrequests", repo.path());
            let pipelines_path = format!("{}/pipelines", repo.path());
            let (pulls, pipelines) = tokio::join!(
                client.get_json::<Page<Value>>(&pulls_path, &query),
                client.get_json::<Page<Value>>(&pipelines_path, &query),
            );
            (Probe::of(&pulls, READ_PULL_REQUEST), Probe::of(&pipelines, READ_PIPELINE))
        }
        None => (Probe::Skipped, Probe::Skipped),
    };
    let read = match (&workspaces, &repositories, &pulls) {
        (Probe::Denied(_), _, _) => &workspaces,
        (_, Probe::Denied(_), _) => &repositories,
        _ => &pulls,
    };
    let write = format!("Needs the scope {WRITE_PULL_REQUEST}; only a write could prove it.");
    let checks = vec![
        read.check(Feature::ReadPullRequests, "Pull requests, comments and reviewers."),
        FeatureCheck::new(Feature::Vote, Access::Unverified, write.clone()),
        FeatureCheck::new(Feature::Comment, Access::Unverified, write.clone()),
        FeatureCheck::new(Feature::Merge, Access::Unverified, write),
        pipelines.check(
            Feature::Pipelines,
            "Pipelines and their logs; running one again needs write:pipeline:bitbucket.",
        ),
        repositories.check(Feature::GitClone, "Git takes the token as its password."),
    ];
    Ok(AccessReport {
        user,
        token_kind: "API token".to_owned(),
        scopes: Vec::new(),
        expires_at: None,
        checks,
        notes: Vec::new(),
    })
}

/// Every workspace the token reaches, for the connection's scope.
pub(crate) async fn discover(client: &BitbucketClient) -> Result<Vec<ScopeCandidate>> {
    let workspaces = repositories::accessible(client).await?;
    Ok(workspaces
        .into_iter()
        .map(|(key, display_name)| ScopeCandidate {
            key,
            display_name,
            kind: ScopeKind::Organization,
        })
        .collect())
}

/// The scopes a 403 body names as required (module doc), joined by "and".
fn required_scopes(error: &ProviderError) -> Option<String> {
    let ProviderError::Status { body, .. } = error else {
        return None;
    };
    let body: Value = serde_json::from_str(body).ok()?;
    let required = body.get("error")?.get("detail")?.get("required")?.as_array()?;
    let names: Vec<&str> = required.iter().filter_map(Value::as_str).collect();
    (!names.is_empty()).then(|| names.join(" and "))
}

/// A 403 that names its missing scopes says which; every other refusal reads as the platform-neutral
/// one.
pub(crate) fn explain(error: &ProviderError) -> Option<AccessProblem> {
    let Some(scopes) = required_scopes(error).filter(|_| error.status() == Some(403)) else {
        return generic_denial(error);
    };
    Some(AccessProblem {
        status: 403,
        title: format!("The token lacks the scope {scopes}."),
        fix: "Create an API token with the recommended scopes and paste it into this connection."
            .to_owned(),
        actions: vec![ProblemAction {
            label: "Create an API token".to_owned(),
            url: TOKEN_PAGE.to_owned(),
            organization: None,
        }],
        credential: Credential::Token,
    })
}
