//! Signing in to Bitbucket Cloud: an API token with scopes, made on the Atlassian account's
//! security page and sent as a bearer token, so no email is needed
//! (<https://support.atlassian.com/bitbucket-cloud/docs/using-api-tokens/>). App passwords no
//! longer work (disabled 2026-06-09).

use review_core::TokenGuide;
use review_core::setup::{TokenRecipe, TokenSetting};

/// Where Atlassian makes API tokens; the page takes no pre-filled scopes.
pub const TOKEN_PAGE: &str = "https://id.atlassian.com/manage-profile/security/api-tokens";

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
                scope("read:workspace:bitbucket", "The workspaces whose pull requests you see."),
                scope(
                    "read:repository:bitbucket",
                    "Repositories, branches, changed lines, commit statuses and git.",
                ),
                scope("read:pullrequest:bitbucket", "Pull requests, comments and reviewers."),
                scope(
                    "write:pullrequest:bitbucket",
                    "Commenting, approving, requesting changes, merging and declining.",
                ),
                scope("read:pipeline:bitbucket", "Pipelines, steps and their logs."),
                scope("write:pipeline:bitbucket", "Running a pipeline again."),
            ],
            caveats: vec![
                "Atlassian shows the token once; copy it before closing the page.".to_owned(),
            ],
        },
        alternative: None,
    }
}
