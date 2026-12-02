//! Anonymous live check of the overview's units against a public Azure DevOps organization: its
//! projects through the organization-level "Repositories - List", then each project's list. It
//! settles what only a real host answers ([untested] in `pull_requests/units.rs`): that the
//! organization-level repository list names the projects without a project segment, and what a
//! project unit answers. Reads only; asks dev.azure.com without a token, so it is ignored by
//! default (RS-TEST-06):
//! `cargo test -p provider-azure --test api lists_live -- --ignored --nocapture`

use provider_azure::AzureDevOpsProvider;
use review_core::{Connection, ProviderKind, PullRequestScope, http};

use crate::overview::{load, query};

/// A public organization of the .NET team: a public project with git repositories.
const ORGANIZATION: &str = "dnceng-public";

#[tokio::test]
#[ignore = "asks dev.azure.com anonymously; run with --ignored"]
async fn a_public_organization_lists_its_projects_through_its_repositories() {
    let connection = Connection {
        id: "azure-live".to_owned(),
        name: "dev.azure.com".to_owned(),
        kind: ProviderKind::AzureDevOps,
        base_url: ProviderKind::AzureDevOps.default_base_url().to_owned(),
        organizations: vec![ORGANIZATION.to_owned()],
        token: None,
    };
    let provider = AzureDevOpsProvider::new(connection, http::build_client());

    let answers = load(&provider, &query(PullRequestScope::Visible)).await;
    for answer in &answers {
        match &answer.outcome {
            Ok(rows) => println!(
                "{} rows {} truncated {:?} found {}",
                answer.unit,
                rows.rows.len(),
                rows.truncated,
                rows.found.len()
            ),
            Err(error) => println!("{} failed: {error}", answer.unit),
        }
    }
    let reach = answers.first().and_then(|answer| answer.outcome.as_ref().ok());
    assert!(reach.is_some_and(|rows| !rows.found.is_empty()), "the reach names projects");
    assert!(answers[1..].iter().any(|answer| answer.outcome.is_ok()), "a project unit answers");
}
