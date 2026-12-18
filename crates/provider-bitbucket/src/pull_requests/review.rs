//! The user's vote and the reviewers of a pull request.
//!
//! Votes: `POST`/`DELETE …/approve` and `POST`/`DELETE …/request-changes` (documented), none of
//! which takes a comment. The user's current vote comes from the pull request's `participants`, so
//! a change withdraws only what is set: Approved withdraws a change request first, Changes
//! requested an approval, None both. A comment given with a vote becomes a general comment.
//!
//! Reviewers: Bitbucket changes them only through the whole `reviewers` list of a pull request
//! `PUT` (`pull_requests/mod.rs`, [`put`]), by uuid. A reviewer the user types is found by uuid or
//! account id as given, else by nickname or display name among the pull request's participants,
//! then among the members of its workspace (`GET /workspaces/{workspace}/members`, at most
//! [`MAX_MEMBERS`], ours).

use reqwest::Method;
use review_core::{NewThread, ProviderError, Result, ReviewVote};

use super::{Change, fetch, put};
use crate::client::{BitbucketClient, RepoKey, encode};
use crate::comments;
use crate::dto::{AccountDto, MemberDto};
use crate::mapping;

/// Workspace members searched for a typed reviewer at most: our own number.
pub(crate) const MAX_MEMBERS: usize = 500;

pub(crate) async fn set_vote(
    client: &BitbucketClient,
    key: &str,
    number: u64,
    vote: ReviewVote,
    comment: Option<&str>,
) -> Result<()> {
    client.require_token("Voting")?;
    let (approve, request_changes) = match vote {
        ReviewVote::Approved => (true, false),
        ReviewVote::ChangesRequested => (false, true),
        ReviewVote::None => (false, false),
        ReviewVote::ApprovedWithSuggestions | ReviewVote::WaitingForAuthor => {
            return Err(ProviderError::Unsupported(
                "Bitbucket approves or requests changes; it has no other votes.".to_owned(),
            ));
        }
    };
    let (me, pull_request) = tokio::try_join!(client.my_uuid(), fetch(client, key, number))?;
    let current = mapping::participant(&pull_request.participants, &me)
        .map_or(ReviewVote::None, mapping::vote);
    let repo = RepoKey::parse(key)?;
    let approval = format!("{}/approve", repo.pull_path(number));
    let change_request = format!("{}/request-changes", repo.pull_path(number));
    let has_approved = current == ReviewVote::Approved;
    let has_requested = current == ReviewVote::ChangesRequested;
    if has_requested && !request_changes {
        client.unit(client.request(Method::DELETE, &change_request)).await?;
    }
    if has_approved && !approve {
        client.unit(client.request(Method::DELETE, &approval)).await?;
    }
    if approve && !has_approved {
        client.unit(client.request(Method::POST, &approval)).await?;
    }
    if request_changes && !has_requested {
        client.unit(client.request(Method::POST, &change_request)).await?;
    }
    if let Some(body) = comment.map(str::trim).filter(|body| !body.is_empty()) {
        let thread = NewThread { body: body.to_owned(), anchor: None };
        comments::create(client, key, number, &thread).await?;
    }
    Ok(())
}

pub(crate) async fn add_reviewer(
    client: &BitbucketClient,
    key: &str,
    number: u64,
    user: &str,
) -> Result<()> {
    client.require_token("Adding a reviewer")?;
    let pull_request = fetch(client, key, number).await?;
    let typed = user.trim().trim_start_matches('@');
    let uuid =
        match find_among(pull_request.participants.iter().filter_map(|it| it.user.as_ref()), typed)
        {
            Some(uuid) => uuid,
            None => resolve(client, key, typed).await?,
        };
    let mut reviewers: Vec<String> =
        pull_request.reviewers.iter().filter_map(|account| account.uuid.clone()).collect();
    if reviewers.iter().any(|known| known.eq_ignore_ascii_case(&uuid)) {
        return Ok(());
    }
    reviewers.push(uuid);
    put(client, key, number, Change { reviewers: Some(reviewers), ..Change::default() }).await
}

pub(crate) async fn remove_reviewer(
    client: &BitbucketClient,
    key: &str,
    number: u64,
    reviewer_id: &str,
) -> Result<()> {
    client.require_token("Removing a reviewer")?;
    let pull_request = fetch(client, key, number).await?;
    // `reviewer_id` is the reviewer's [`review_core::UserIdentity::id`], its account id
    // (`mapping::user`); a uuid matches as well.
    let is_removed = |account: &AccountDto| {
        [&account.account_id, &account.uuid]
            .into_iter()
            .flatten()
            .any(|id| id.eq_ignore_ascii_case(reviewer_id))
    };
    let listed = pull_request.reviewers.len();
    let reviewers: Vec<String> = pull_request
        .reviewers
        .iter()
        .filter(|account| !is_removed(account))
        .filter_map(|account| account.uuid.clone())
        .collect();
    if reviewers.len() == listed {
        return Ok(());
    }
    put(client, key, number, Change { reviewers: Some(reviewers), ..Change::default() }).await
}

/// The uuid of the account `typed` names among `accounts`: its uuid, account id, nickname or
/// display name, without regard to case.
fn find_among<'a>(
    accounts: impl IntoIterator<Item = &'a AccountDto>,
    typed: &str,
) -> Option<String> {
    let matches = |value: &Option<String>| {
        value.as_deref().is_some_and(|value| value.eq_ignore_ascii_case(typed))
    };
    accounts
        .into_iter()
        .find(|account| {
            matches(&account.uuid)
                || matches(&account.account_id)
                || matches(&account.nickname)
                || matches(&account.display_name)
        })
        .and_then(|account| account.uuid.clone())
}

/// `typed` as a uuid: one given as such (`{…}`), else found among the workspace's members.
async fn resolve(client: &BitbucketClient, key: &str, typed: &str) -> Result<String> {
    if typed.starts_with('{') && typed.ends_with('}') {
        return Ok(typed.to_owned());
    }
    let repo = RepoKey::parse(key)?;
    let path = format!("/workspaces/{}/members", encode(repo.workspace));
    let query = [("pagelen", "100".to_owned())];
    let members = client.pages::<MemberDto>(&path, &query, MAX_MEMBERS).await?.items;
    find_among(members.iter().filter_map(|member| member.user.as_ref()), typed).ok_or_else(|| {
        ProviderError::Unsupported(format!(
            "No member of {} is named '{typed}'. Use the person's Bitbucket nickname.",
            repo.workspace
        ))
    })
}
