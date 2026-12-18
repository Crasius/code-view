use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ProviderKind {
    GitHub,
    GitLab,
    AzureDevOps,
    /// Self-hosted only: there is no public GitBucket host.
    GitBucket,
    /// Bitbucket Cloud (bitbucket.org) only; Bitbucket Data Center has another API.
    Bitbucket,
}

impl ProviderKind {
    pub const ALL: [ProviderKind; 5] = [
        ProviderKind::AzureDevOps,
        ProviderKind::Bitbucket,
        ProviderKind::GitBucket,
        ProviderKind::GitHub,
        ProviderKind::GitLab,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ProviderKind::GitHub => "GitHub",
            ProviderKind::GitLab => "GitLab",
            ProviderKind::AzureDevOps => "Azure DevOps",
            ProviderKind::GitBucket => "GitBucket",
            ProviderKind::Bitbucket => "Bitbucket",
        }
    }

    /// The platform's public host; `None` for GitBucket, which has none, so its connections
    /// always carry the user's server address. Bitbucket has only its public host.
    pub fn default_base_url(self) -> Option<&'static str> {
        match self {
            ProviderKind::GitHub => Some("https://github.com"),
            ProviderKind::GitLab => Some("https://gitlab.com"),
            ProviderKind::AzureDevOps => Some("https://dev.azure.com"),
            ProviderKind::GitBucket => None,
            ProviderKind::Bitbucket => Some("https://bitbucket.org"),
        }
    }

    /// True when the platform runs CI of its own: pipelines with jobs, logs and reruns. GitBucket
    /// has none; its only checks are the commit statuses an outside CI (Jenkins and the like)
    /// posts, so the app calls them checks and never names pipelines there.
    pub fn has_pipelines(self) -> bool {
        self != ProviderKind::GitBucket
    }

    /// True when the platform's reviewers are its assignees (GitBucket, which has no reviews), so
    /// the app names them assignees.
    pub fn reviewers_are_assignees(self) -> bool {
        self == ProviderKind::GitBucket
    }

    /// True when review threads can be resolved on the platform; GitBucket resolves none.
    pub fn resolves_threads(self) -> bool {
        self != ProviderKind::GitBucket
    }
}

/// One account on one host.
///
/// `base_url` is the web root the user sees, without trailing slash
/// (`https://github.com`, `https://gitlab.example.com`, `https://dev.azure.com`,
/// or an Azure DevOps Server collection URL). Providers derive their API roots from it
/// (GitHub Enterprise and GitBucket: `{base}/api/v3`, GitLab: `{base}/api/v4`, Bitbucket:
/// `https://api.bitbucket.org/2.0`).
///
/// `organizations` scope listings: GitHub owners (orgs or users), GitLab group paths,
/// Azure DevOps organizations, Bitbucket workspaces. Azure DevOps Services needs at least one;
/// for GitHub, GitLab and Bitbucket an empty list means "everything the token sees".
///
/// `password` is GitBucket's only: the account's password for GitBucket's own web sign-in, which
/// images attached in private repositories need (GitBucket serves them to a browser session only,
/// never for a token). Optional; like the token it rests only in the token vault.
#[derive(Clone, PartialEq, Eq)]
pub struct Connection {
    pub id: String,
    pub name: String,
    pub kind: ProviderKind,
    pub base_url: String,
    pub organizations: Vec<String>,
    pub token: Option<String>,
    pub password: Option<String>,
}

impl std::fmt::Debug for Connection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Connection")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("kind", &self.kind)
            .field("base_url", &self.base_url)
            .field("organizations", &self.organizations)
            .field("token", &self.token.as_ref().map(|_| "<redacted>"))
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

impl Connection {
    pub fn token(&self) -> Option<&str> {
        self.token.as_deref().filter(|token| !token.is_empty())
    }

    /// The web sign-in password (see the type's doc), when one is saved.
    pub fn password(&self) -> Option<&str> {
        self.password.as_deref().filter(|password| !password.is_empty())
    }

    pub fn base_url(&self) -> &str {
        self.base_url.trim_end_matches('/')
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connection_debug_never_prints_the_token_or_the_password() {
        let connection = Connection {
            id: "c1".to_owned(),
            name: "Work".to_owned(),
            kind: ProviderKind::GitHub,
            base_url: "https://github.example.test".to_owned(),
            organizations: vec!["acme".to_owned()],
            token: Some("secret-token".to_owned()),
            password: Some("secret-password".to_owned()),
        };

        let printed = format!("{connection:?}");

        assert!(!printed.contains("secret-token"), "{printed}");
        assert!(!printed.contains("secret-password"), "{printed}");
        assert!(printed.contains("<redacted>"), "{printed}");
    }
}
