//! Users, labels, repositories and pull requests → core types.
//!
//! GitBucket's pull request JSON is GitHub-shaped with fewer facts: no reviews, so its assignees
//! stand in as the reviewers, every one without a vote (`pull_requests/assignees.rs` adds and removes them); no
//! line counts, `mergeable` always `null` (the merge state comes from the web page's merge guide,
//! `pull_requests/web.rs`) and no `closed_at` (a merged pull request's `merged_at` stands in; a
//! closed one has none).

use review_core::{
    DiffStat, Label, MergeStatus, PullRequestDetail, PullRequestState, PullRequestSummary,
    RepositoryInfo, ReviewVote, Reviewer, UserIdentity,
};

use crate::dto::{LabelDto, PullRequestDto, RepositoryDto, UserDto};

/// GitBucket keeps no profile name in its API: the login is the display name.
pub(crate) fn user(dto: UserDto) -> UserIdentity {
    UserIdentity {
        id: dto.id.to_string(),
        display_name: dto.login.clone(),
        login: Some(dto.login),
        avatar_url: dto.avatar_url,
    }
}

pub(crate) fn label(dto: LabelDto) -> Label {
    Label { name: dto.name, color: dto.color.filter(|color| !color.is_empty()), description: None }
}

pub(crate) fn repository(dto: RepositoryDto) -> RepositoryInfo {
    RepositoryInfo {
        key: dto.full_name,
        name: dto.name,
        description: dto.description.filter(|description| !description.is_empty()),
        web_url: dto.html_url,
        default_branch: dto.default_branch.filter(|branch| !branch.is_empty()),
    }
}

/// `merged` decides first: GitBucket reports a merged pull request as `closed`.
pub(crate) fn state(dto: &PullRequestDto) -> PullRequestState {
    match (dto.merged, dto.state.as_str()) {
        (true, _) => PullRequestState::Merged,
        (false, "closed") => PullRequestState::Closed,
        _ => PullRequestState::Open,
    }
}

/// An assignee as a reviewer: GitBucket has no votes and no required reviewers.
fn assignee(dto: UserDto) -> Reviewer {
    Reviewer { identity: user(dto), vote: ReviewVote::None, is_required: false, is_group: false }
}

/// `requested_key` names the repository when the answer lacks `base.repo`.
pub(crate) fn summary(dto: PullRequestDto, requested_key: &str) -> PullRequestSummary {
    let state = state(&dto);
    let (repository_key, repository_name) = match &dto.base.repo {
        Some(repo) => (repo.full_name.clone(), repo.name.clone()),
        None => (
            requested_key.to_owned(),
            requested_key.rsplit('/').next().unwrap_or(requested_key).to_owned(),
        ),
    };
    let mut labels: Vec<Label> = dto.labels.into_iter().map(label).collect();
    labels.sort_by(|one, other| one.name.cmp(&other.name));
    let reviewers = dto.assignees.unwrap_or_default().into_iter().map(assignee).collect();
    PullRequestSummary {
        repository_key,
        repository_name,
        number: dto.number,
        title: dto.title,
        author: user(dto.user),
        state,
        is_draft: dto.draft.unwrap_or(false),
        source_branch: dto.head.name,
        target_branch: dto.base.name,
        created_at: dto.created_at,
        updated_at: dto.updated_at,
        web_url: dto.html_url,
        labels,
        reviewers,
        checks: None,
        diff_stat: DiffStat::default(),
        head_sha: Some(dto.head.sha).filter(|sha| !sha.is_empty()),
        target_sha: Some(dto.base.sha).filter(|sha| !sha.is_empty()),
    }
}

/// The pull request head lives in the base repository as `refs/pull/{n}/head`, and the base
/// commit is an ancestor of the target branch, so those two refs make both commits reachable.
pub(crate) fn detail(mut dto: PullRequestDto, requested_key: &str) -> PullRequestDetail {
    let description = dto.body.take().unwrap_or_default();
    let target_sha = dto.base.sha.clone();
    let head_sha = dto.head.sha.clone();
    let git_fetch_refs =
        vec![format!("refs/pull/{}/head", dto.number), format!("refs/heads/{}", dto.base.name)];
    let closed_at = dto.merged_at;
    PullRequestDetail {
        summary: summary(dto, requested_key),
        description,
        target_sha,
        head_sha,
        merge_status: MergeStatus::Unknown,
        git_fetch_refs,
        closed_at,
        auto_complete: None,
    }
}

/// Whether the head branch lives in the base repository (not a fork), so it may be deleted.
pub(crate) fn head_is_in_base_repository(dto: &PullRequestDto) -> bool {
    match (&dto.head.repo, &dto.base.repo) {
        (Some(head), Some(base)) => head.full_name.eq_ignore_ascii_case(&base.full_name),
        _ => false,
    }
}
