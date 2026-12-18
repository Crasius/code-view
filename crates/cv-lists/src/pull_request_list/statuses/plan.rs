//! How a row's checks and votes come, per platform and token (the parent module's doc).

use review_core::ProviderKind;
use review_core::http::Api;

use super::StatusRow;

/// How a row's checks come.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Plan {
    /// One request for the rows of a repository.
    Batch,
    /// One request per pull request.
    Single,
    /// Not asked for; the reason shows instead.
    NotOffered(&'static str),
}

pub(super) fn plan(row: &StatusRow) -> Plan {
    match (row.kind, row.has_token) {
        // GitBucket's commit statuses are readable wherever the repository is, and it has no rate
        // limit of its own.
        (ProviderKind::AzureDevOps | ProviderKind::Bitbucket, true)
        | (ProviderKind::GitBucket, _) => Plan::Single,
        (ProviderKind::GitHub | ProviderKind::GitLab, true) => Plan::Batch,
        (ProviderKind::AzureDevOps, false) => Plan::NotOffered(
            "Azure DevOps shows branch policies only to signed-in users. Add a token to see them here.",
        ),
        (ProviderKind::GitHub, false) => Plan::NotOffered(
            "Without a token GitHub lists a repository's pull requests without their checks. Add a token to see them here.",
        ),
        (ProviderKind::Bitbucket, false) => Plan::NotOffered(
            "Without a token Bitbucket allows only 60 requests an hour, so checks are not loaded here. Add a token to see them.",
        ),
        (ProviderKind::GitLab, false) => Plan::NotOffered(
            "Without a token GitLab allows only a few GraphQL requests an hour, so pipelines and approvals are not loaded here. Add a token to see them.",
        ),
    }
}

impl Plan {
    /// The kind of request the row's checks go out with (see the module doc), whose rate-limit
    /// pause holds them back.
    pub(super) fn api(self) -> Option<Api> {
        match self {
            Plan::Batch => Some(Api::GraphQl),
            Plan::Single => Some(Api::Rest),
            Plan::NotOffered(_) => None,
        }
    }
}
