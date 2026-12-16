//! Title and state of referenced issues and pull requests (`#12`).
//!
//! Issues and pull requests share one number sequence per repository, and
//! `GET /repos/o/r/issues/{n}` answers both, with `pull_request` set for a pull request; its
//! merged state needs `GET /repos/o/r/pulls/{n}`. So an issue costs one request and a pull
//! request two, one less when the reference already says it is a pull request. GitBucket has no
//! batch read; the references are asked side by side, at most [`MAX_REFERENCES`] of them.

use futures_util::future::join_all;
use review_core::{ItemKind, ItemRef, LinkedItem, LinkedState, ProviderError, Result};

use crate::client::GitBucketClient;
use crate::dto::IssueDto;
use crate::mapping;
use crate::pull_requests;
use crate::repo_key::RepoKey;

/// References looked up per call at most: our own number.
const MAX_REFERENCES: usize = 50;

pub(crate) async fn items(
    client: &GitBucketClient,
    references: &[ItemRef],
) -> Result<Vec<LinkedItem>> {
    let asked = references
        .iter()
        .filter(|reference| reference.kind != ItemKind::WorkItem)
        .take(MAX_REFERENCES);
    let answers = join_all(asked.map(|reference| item(client, reference))).await;
    let mut items = Vec::new();
    for answer in answers {
        match answer {
            Ok(item) => items.push(item),
            // Unknown or hidden from this token: left out.
            Err(ProviderError::Status { status: 401 | 403 | 404, .. }) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(items)
}

async fn item(client: &GitBucketClient, reference: &ItemRef) -> Result<LinkedItem> {
    let repo = RepoKey::parse(&reference.repository_key)?;
    if reference.kind != ItemKind::PullRequest {
        let issue: IssueDto = client.get_json(&repo.issue_path(reference.number)).await?;
        if issue.pull_request.is_none() {
            return Ok(issue_item(reference, issue));
        }
    }
    let dto = pull_requests::fetch(client, &repo, reference.number).await?;
    let summary = mapping::summary(dto, &reference.repository_key);
    let (state, label) = LinkedState::of_pull_request(summary.state, summary.is_draft);
    Ok(LinkedItem {
        reference: reference.clone(),
        kind: ItemKind::PullRequest,
        repository_key: summary.repository_key,
        title: summary.title,
        state,
        state_label: label.to_owned(),
        checks: None,
        item_type: None,
        web_url: summary.web_url,
    })
}

/// GitBucket issues are open or closed, with no reason: a closed one counts as done.
fn issue_item(reference: &ItemRef, issue: IssueDto) -> LinkedItem {
    let (state, label) = match issue.state.as_str() {
        "closed" => (LinkedState::Done, "Closed"),
        _ => (LinkedState::Open, "Open"),
    };
    LinkedItem {
        reference: reference.clone(),
        kind: ItemKind::Issue,
        repository_key: reference.repository_key.clone(),
        title: issue.title,
        state,
        state_label: label.to_owned(),
        checks: None,
        item_type: None,
        web_url: issue.html_url,
    }
}
