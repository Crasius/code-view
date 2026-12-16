//! What GitBucket's pull request page does and its API cannot: tell the merge state before a merge
//! (the merge guide) and mark a draft ready (measured on 4.48.0, the prefix instance and master).
//!
//! - `GET /{o}/{r}/pull/{n}/mergeguide`, the fragment the page loads into its merge box: GitBucket
//!   tries the merge there (`checkConflict`, cached in its own refs) and states the outcome as the
//!   `span.strong` headline in `div#merge-pull-request`. A conflict, required statuses that have
//!   not passed, or no conflict (with the base branch moved on, as a draft, with or without the
//!   right to merge); any other headline leaves the state unknown. Read with the session, or
//!   without one where the repository is public; unread (unknown) without a password on a private
//!   one, and for a pull request that is not open.
//! - `POST /{o}/{r}/pull/{n}/update_draft` (the guide's "Ready for review") sets the draft flag off,
//!   never on: GitBucket marks a draft only when a pull request is opened. It answers 200 with an
//!   empty body, and 404 to anyone who may not push to the source repository, also to a visitor
//!   without a session.

// RS-DONT-04: reads the host's pages, so indexing is checked here.
#![warn(clippy::string_slice, clippy::indexing_slicing)]

use review_core::{MergeStatus, ProviderError, Result};
use urlencoding::encode;

use crate::client::GitBucketClient;
use crate::repo_key::RepoKey;
use crate::web::html::Document;
use crate::web::session::Ask;

/// `/{owner}/{repository}/pull/{number}` below the web root.
pub(crate) fn page_path(repo: &RepoKey<'_>, number: u64) -> String {
    format!("/{}/{}/pull/{number}", encode(repo.owner), encode(repo.name))
}

/// The merge state the merge guide states; unknown when it could not be read.
pub(crate) async fn merge_status(
    client: &GitBucketClient,
    repo: &RepoKey<'_>,
    number: u64,
) -> MergeStatus {
    let path = format!("{}/mergeguide", page_path(repo, number));
    let ask = Ask { path: &path, form: None, is_hidden_without_session: false };
    match client.session().send(client, &ask).await {
        Ok(answer) if answer.status == 200 => parse_merge_status(&answer.body),
        _ => MergeStatus::Unknown,
    }
}

/// The guide's headline as a merge state (module doc).
pub(crate) fn parse_merge_status(page: &str) -> MergeStatus {
    let document = Document::parse(page);
    let headline = document.by_id("merge-pull-request").and_then(|guide| {
        document.find(guide, |node| {
            document.name(node) == Some("span") && document.has_class(node, "strong")
        })
    });
    match headline.map(|headline| document.text(headline)).as_deref() {
        Some("This branch has conflicts that must be resolved") => MergeStatus::Conflicts,
        Some("Required statuses must pass before merging.") => MergeStatus::Blocked,
        Some(
            "This branch is out-of-date with the base branch"
            | "This pull request is still a work in progress."
            | "Merging can be performed automatically."
            | "This branch has no conflicts with the base branch.",
        ) => MergeStatus::Mergeable,
        _ => MergeStatus::Unknown,
    }
}

/// Marks the draft ready for review; GitBucket offers nothing for the other way.
pub(crate) async fn set_draft(
    client: &GitBucketClient,
    key: &str,
    number: u64,
    is_draft: bool,
) -> Result<()> {
    if is_draft {
        return Err(ProviderError::Unsupported(
            "GitBucket marks a pull request as a draft only when it is opened.".to_owned(),
        ));
    }
    client.require_token("Marking the pull request ready")?;
    let repo = RepoKey::parse(key)?;
    let path = format!("{}/update_draft", page_path(&repo, number));
    let ask = Ask { path: &path, form: Some(&[]), is_hidden_without_session: true };
    match client.session().send(client, &ask).await {
        Ok(_) => Ok(()),
        Err(ProviderError::Status { status: 404, path, .. }) => Err(ProviderError::Status {
            status: 403,
            path,
            body: r#"{"message":"GitBucket refused: only those who may push to the source branch can mark the pull request ready."}"#.to_owned(),
        }),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Recorded from GitBucket 4.48.0, master and a reader without the right to merge.
    #[test]
    fn reads_the_merge_guides_headline() {
        for (page, expected) in [
            (
                include_str!("../../tests/fixtures/web/mergeguide_conflict_4.48.0.html"),
                MergeStatus::Conflicts,
            ),
            (
                include_str!("../../tests/fixtures/web/mergeguide_conflict_master.html"),
                MergeStatus::Conflicts,
            ),
            (
                include_str!("../../tests/fixtures/web/mergeguide_out_of_date_master.html"),
                MergeStatus::Mergeable,
            ),
            (
                include_str!("../../tests/fixtures/web/mergeguide_reader_4.48.0.html"),
                MergeStatus::Mergeable,
            ),
        ] {
            assert_eq!(parse_merge_status(page), expected);
        }
        assert_eq!(parse_merge_status("<html><body>Sign in</body></html>"), MergeStatus::Unknown);
        let unknown =
            r#"<div id="merge-pull-request"><span class="strong">Something new</span></div>"#;
        assert_eq!(parse_merge_status(unknown), MergeStatus::Unknown, "never guessed");
    }
}
