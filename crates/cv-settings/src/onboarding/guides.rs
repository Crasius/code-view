use review_core::{Connection, ProviderKind, TokenGuide};

/// The token recipe for a platform and host, from the provider crate that knows the platform.
/// `login` is the signed-in user where known: GitBucket's token page is under the user's account.
pub(crate) fn token_guide(
    kind: ProviderKind,
    base_url: &str,
    organization: Option<&str>,
    login: Option<&str>,
) -> TokenGuide {
    match kind {
        ProviderKind::GitHub => provider_github::setup::token_guide(base_url, organization),
        ProviderKind::GitLab => provider_gitlab::setup::token_guide(base_url),
        ProviderKind::AzureDevOps => provider_azure::setup::token_guide(base_url, organization),
        ProviderKind::GitBucket => provider_gitbucket::setup::token_guide(base_url, login),
        ProviderKind::Bitbucket => provider_bitbucket::setup::token_guide(),
    }
}

/// The page where a new token for this connection is created, pre-filled where the platform allows.
pub(crate) fn token_page(connection: &Connection) -> String {
    let organization = connection.organizations.first().map(String::as_str);
    token_guide(connection.kind, connection.base_url(), organization, None).recommended.create_url
}
