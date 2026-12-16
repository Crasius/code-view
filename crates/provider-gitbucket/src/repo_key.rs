//! `owner/repository` keys and the REST paths built from them. GitBucket owners are one path
//! segment (a user or a group), so a key has exactly one `/`.

// RS-DONT-04: parses keys the app stored, so indexing is checked here.
#![warn(clippy::string_slice, clippy::indexing_slicing)]

use review_core::{ProviderError, Result};
use urlencoding::encode;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RepoKey<'a> {
    pub owner: &'a str,
    pub name: &'a str,
}

impl<'a> RepoKey<'a> {
    pub(crate) fn parse(key: &'a str) -> Result<Self> {
        let parsed = key
            .split_once('/')
            .filter(|(owner, name)| !owner.is_empty() && !name.is_empty() && !name.contains('/'));
        match parsed {
            Some((owner, name)) => Ok(Self { owner, name }),
            None => Err(ProviderError::Local(format!("'{key}' is not an owner/repository key."))),
        }
    }

    /// `/repos/{owner}/{repository}`
    pub(crate) fn api_path(&self) -> String {
        format!("/repos/{}/{}", encode(self.owner), encode(self.name))
    }

    /// `/repos/{owner}/{repository}/pulls/{number}`
    pub(crate) fn pull_path(&self, number: u64) -> String {
        format!("{}/pulls/{number}", self.api_path())
    }

    /// `/repos/{owner}/{repository}/issues/{number}`: GitBucket's pull requests are issues too,
    /// one number sequence for both.
    pub(crate) fn issue_path(&self, number: u64) -> String {
        format!("{}/issues/{number}", self.api_path())
    }
}

/// Encodes a branch name for `/git/refs/heads/{ref}`, keeping its `/` separators.
pub(crate) fn encode_branch(branch: &str) -> String {
    branch.split('/').map(|segment| encode(segment).into_owned()).collect::<Vec<_>>().join("/")
}
