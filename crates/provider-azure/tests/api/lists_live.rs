//! Anonymous live check of the list units against a public Azure DevOps organization. It settles
//! what only a real host answers: that the organization route (Q1 of `pull_requests/units.rs`)
//! answers an anonymous read with the sign-in state, not a 404, and that a repository unit of a
//! public project (Q6, a project-level route) lists. Reads only; asks dev.azure.com without a
//! token, so it is ignored by default (RS-TEST-06):
//! `cargo test -p provider-azure --test api lists_live -- --ignored --nocapture`
//!
//! It calls no `allow_real_network`: this crate's tests build their client with
//! `http::build_client()`, not through `cv_testkit`, so there is no hermetic guard to lift (as in
//! provider-github's `linked_live.rs`).

use provider_azure::AzureDevOpsProvider;
use review_core::listing::{ListAsk, UnitRequest};
use review_core::{Connection, Provider, ProviderKind, PullRequestScope, http};
use serde_json::Value;

use crate::overview::query;

/// A public organization of the .NET team, and its public project.
const ORGANIZATION: &str = "dnceng-public";
const PROJECT: &str = "public";

#[tokio::test]
#[ignore = "asks dev.azure.com anonymously; run with --ignored"]
async fn a_public_organization_needs_a_token_and_its_project_lists() {
    let base = ProviderKind::AzureDevOps.default_base_url().expect("a cloud platform");
    let connection = Connection {
        id: "azure-live".to_owned(),
        name: "dev.azure.com".to_owned(),
        kind: ProviderKind::AzureDevOps,
        base_url: base.to_owned(),
        organizations: vec![ORGANIZATION.to_owned()],
        token: None,
        password: None,
    };
    let provider = AzureDevOpsProvider::new(connection, http::build_client());

    let units = provider.list_units(&query(PullRequestScope::Visible)).units;
    let answers =
        provider.load_units(&units.into_iter().map(UnitRequest::full).collect::<Vec<_>>()).await;
    let organization = answers[0].outcome.as_ref().expect_err("the organization needs a token");
    println!("{}: {organization}", answers[0].unit);
    assert_eq!(organization.status(), Some(401), "the sign-in state, not a 404");

    // The project-level repository list answers anonymously; its first repository's list too.
    let url = format!("{base}/{ORGANIZATION}/{PROJECT}/_apis/git/repositories?api-version=7.1");
    let repositories: Value = http::build_client()
        .get(url)
        .send()
        .await
        .expect("the repository list")
        .json()
        .await
        .expect("JSON");
    let name = repositories["value"][0]["name"].as_str().expect("a repository").to_owned();
    let ask = ListAsk {
        repository: Some(format!("{ORGANIZATION}/{PROJECT}/{name}")),
        ..query(PullRequestScope::Repository)
    };
    let units = provider.list_units(&ask).units;
    let answers =
        provider.load_units(&units.into_iter().map(UnitRequest::full).collect::<Vec<_>>()).await;
    let rows = answers[0].outcome.as_ref().expect("the repository unit lists");
    println!("{} rows {} truncated {:?}", answers[0].unit, rows.rows.len(), rows.truncated);
}
