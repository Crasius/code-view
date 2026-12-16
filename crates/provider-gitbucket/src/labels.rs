//! The repository's label catalog and a pull request's labels.

use reqwest::Method;
use review_core::{Label, Result, http};
use serde_json::json;

use crate::client::GitBucketClient;
use crate::dto::LabelDto;
use crate::mapping;
use crate::repo_key::RepoKey;

pub(crate) async fn available(client: &GitBucketClient, key: &str) -> Result<Vec<Label>> {
    let repo = RepoKey::parse(key)?;
    let labels: Vec<LabelDto> = client.get_json(&format!("{}/labels", repo.api_path())).await?;
    Ok(labels.into_iter().map(mapping::label).collect())
}

/// `PUT /issues/{n}/labels` replaces them all. GitBucket 4.48.0 reads only the object form
/// `{"labels": [...]}`: a bare array answers `[]` and changes nothing (measured). An empty list
/// clears them; a name the repository lacks is created by GitBucket.
pub(crate) async fn set(
    client: &GitBucketClient,
    key: &str,
    number: u64,
    labels: &[String],
) -> Result<()> {
    client.require_token("Editing labels")?;
    let repo = RepoKey::parse(key)?;
    let path = format!("{}/labels", repo.issue_path(number));
    http::unit(client.rest(Method::PUT, &path).json(&json!({ "labels": labels }))).await
}
