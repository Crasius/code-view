//! Accounts, repositories and pull requests → core types.
//!
//! - An account is named by its `uuid` (braces included) in paths, BBQL and request bodies, but its
//!   [`UserIdentity::id`] is its `account_id`: comments mention people as `@{account_id}` (seen in
//!   the raw text of bitbucket.org comments, 2026-12-18; the API docs name no mention syntax), and
//!   the editor writes a mention from that id. Its login is the `nickname`, what people type and
//!   what the lists' "Reviewed by" compares.
//! - Reviewers: the pull request's `reviewers` (accounts only; the detail names them, and a listing
//!   that asks `+values.reviewers`), each with the vote of its `participants` entry, then every
//!   other participant who is a reviewer or voted. A participant's `state` (`approved`,
//!   `changes_requested`) decides its vote, `approved` where `state` is empty.
//! - Bitbucket Cloud has no pull request refs (no `refs/pull/*`), so the commits are reached through
//!   the branches: the source branch where it lives in the same repository and the destination
//!   branch. A fork's source branch is not in this repository and stays unreachable, as is the head
//!   of a closed pull request whose branch was deleted and never merged.

use review_core::{
    DiffStat, MergeStatus, PullRequestDetail, PullRequestState, PullRequestSummary, RepositoryInfo,
    ReviewVote, Reviewer, UserIdentity,
};

use crate::dto::{AccountDto, ParticipantDto, PullRequestDto, RepositoryDto};

pub(crate) fn user(dto: AccountDto) -> UserIdentity {
    let id = dto.account_id.or(dto.uuid).unwrap_or_default();
    let display_name = dto.display_name.clone().or_else(|| dto.nickname.clone());
    UserIdentity {
        id,
        display_name: display_name.unwrap_or_default(),
        login: dto.nickname.filter(|nickname| !nickname.is_empty()),
        avatar_url: dto.links.avatar.and_then(|avatar| avatar.href),
    }
}

/// `SUPERSEDED` is an old kind of declined pull request.
pub(crate) fn state(state: &str) -> PullRequestState {
    match state {
        "MERGED" => PullRequestState::Merged,
        "DECLINED" | "SUPERSEDED" => PullRequestState::Closed,
        _ => PullRequestState::Open,
    }
}

pub(crate) fn vote(participant: &ParticipantDto) -> ReviewVote {
    match participant.state.as_deref() {
        Some("approved") => ReviewVote::Approved,
        Some("changes_requested") => ReviewVote::ChangesRequested,
        _ if participant.approved => ReviewVote::Approved,
        _ => ReviewVote::None,
    }
}

fn uuid_of(account: Option<&AccountDto>) -> Option<&str> {
    account.and_then(|account| account.uuid.as_deref())
}

fn is_same(one: Option<&str>, other: Option<&str>) -> bool {
    matches!((one, other), (Some(one), Some(other)) if one.eq_ignore_ascii_case(other))
}

/// The participant entry of the account `uuid`.
pub(crate) fn participant<'a>(
    participants: &'a [ParticipantDto],
    uuid: &str,
) -> Option<&'a ParticipantDto> {
    participants.iter().find(|participant| is_same(uuid_of(participant.user.as_ref()), Some(uuid)))
}

/// Every reviewer with its vote (module doc).
pub(crate) fn reviewers(
    accounts: Vec<AccountDto>,
    participants: &[ParticipantDto],
) -> Vec<Reviewer> {
    let reviewer = |identity: UserIdentity, vote: ReviewVote| Reviewer {
        identity,
        vote,
        is_required: false,
        is_group: false,
    };
    let mut listed: Vec<Reviewer> = accounts
        .into_iter()
        .map(|account| {
            let vote = account
                .uuid
                .as_deref()
                .and_then(|uuid| participant(participants, uuid))
                .map_or(ReviewVote::None, vote);
            reviewer(user(account), vote)
        })
        .collect();
    for participant in participants {
        let vote = vote(participant);
        let is_reviewer = participant.role.as_deref() == Some("REVIEWER");
        let Some(account) =
            participant.user.clone().filter(|_| is_reviewer || vote != ReviewVote::None)
        else {
            continue;
        };
        let id = account.account_id.as_deref().or(account.uuid.as_deref());
        let known = listed.iter().any(|it| is_same(Some(&it.identity.id), id));
        if !known {
            listed.push(reviewer(user(account), vote));
        }
    }
    listed
}

pub(crate) fn repository(dto: RepositoryDto, web_root: &str) -> RepositoryInfo {
    let web_url = dto
        .links
        .html
        .and_then(|html| html.href)
        .unwrap_or_else(|| format!("{web_root}/{}", dto.full_name));
    let name = dto.name.unwrap_or_else(|| last_segment(&dto.full_name).to_owned());
    RepositoryInfo {
        key: dto.full_name,
        name,
        description: dto.description.filter(|description| !description.trim().is_empty()),
        web_url,
        default_branch: dto.mainbranch.and_then(|branch| branch.name),
    }
}

fn last_segment(key: &str) -> &str {
    key.rsplit('/').next().unwrap_or(key)
}

/// The repository a pull request lives in: its destination's, else the key it was asked under.
pub(crate) fn repository_key(dto: &PullRequestDto, asked: Option<&str>) -> String {
    dto.destination.repository_name().or(asked).unwrap_or_default().to_owned()
}

/// A list row. `asked` is the repository the listing asked, where it asked one.
pub(crate) fn summary(
    dto: PullRequestDto,
    asked: Option<&str>,
    web_root: &str,
) -> PullRequestSummary {
    let repository_key = repository_key(&dto, asked);
    let repository_name = dto
        .destination
        .repository
        .as_ref()
        .and_then(|repository| repository.name.clone())
        .unwrap_or_else(|| last_segment(&repository_key).to_owned());
    let web_url = dto
        .links
        .html
        .as_ref()
        .and_then(|html| html.href.clone())
        .unwrap_or_else(|| format!("{web_root}/{repository_key}/pull-requests/{}", dto.id));
    let head = dto.source.hash();
    let target = dto.destination.hash();
    PullRequestSummary {
        repository_name,
        number: dto.id,
        title: dto.title,
        author: dto.author.map(user).unwrap_or_default(),
        state: state(&dto.state),
        is_draft: dto.draft,
        source_branch: dto.source.branch_name(),
        target_branch: dto.destination.branch_name(),
        created_at: dto.created_on,
        updated_at: dto.updated_on,
        web_url,
        labels: Vec::new(),
        reviewers: reviewers(dto.reviewers, &dto.participants),
        checks: None,
        diff_stat: DiffStat::default(),
        head_sha: Some(head).filter(|sha| !sha.is_empty()),
        target_sha: Some(target).filter(|sha| !sha.is_empty()),
        repository_key,
    }
}

/// Whether the source branch lives in the destination repository (not a fork).
pub(crate) fn is_same_repository(dto: &PullRequestDto) -> bool {
    match (dto.source.repository_name(), dto.destination.repository_name()) {
        (Some(source), Some(destination)) => source.eq_ignore_ascii_case(destination),
        _ => true,
    }
}

/// The detail; the merge state comes apart (`pull_requests/merge.rs`).
pub(crate) fn detail(mut dto: PullRequestDto, asked: &str, web_root: &str) -> PullRequestDetail {
    let description = dto.summary.take().and_then(|text| text.raw).unwrap_or_default();
    let head_sha = dto.source.hash();
    let target_sha = dto.destination.hash();
    let mut git_fetch_refs = Vec::new();
    if is_same_repository(&dto) {
        git_fetch_refs.push(format!("refs/heads/{}", dto.source.branch_name()));
    }
    git_fetch_refs.push(format!("refs/heads/{}", dto.destination.branch_name()));
    let state = state(&dto.state);
    let closed_at = dto.closed_on.filter(|_| state != PullRequestState::Open);
    PullRequestDetail {
        summary: summary(dto, Some(asked), web_root),
        description,
        target_sha,
        head_sha,
        merge_status: MergeStatus::Unknown,
        git_fetch_refs,
        closed_at,
        auto_complete: None,
    }
}
