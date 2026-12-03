//! GraphQL pull request search: row mapping. The queries are the list units'
//! (`pull_requests::units::search`).

use review_core::{
    DiffStat, LineCounts, PullRequestState, PullRequestSummary, RowStatus, RunStatus,
};

use crate::dto::search::SearchPullRequestDto;
use crate::mapping::{checks, identity, reviewers, run_status};

/// The row and its checks: the search brings the head commit's check rollup and the review
/// decision, so the row's checks need no request of their own. `has_reviews`: the node asked the
/// reviews, and the status names the row's reviewers with their votes, as a status request does.
/// A node without them (the slim node) names no reviewer at all, not only the ones still asked, and
/// its unit says it reports no reviewers (`ReviewerReport::Unreported`, set in
/// `pull_requests::units`): the list store keeps the votes a fuller row brought, where the requests
/// alone would replace them.
pub(crate) fn summary(
    mut dto: SearchPullRequestDto,
    has_reviews: bool,
) -> (PullRequestSummary, RowStatus) {
    let rollup = dto
        .commits
        .take()
        .and_then(|commits| commits.into_nodes().1.into_iter().next())
        .and_then(|node| node.commit.status_check_rollup);
    let checks = rollup.as_ref().map(|rollup| run_status::from_rollup_state(&rollup.state));
    let status = checks::row_status(rollup, dto.review_decision.as_deref());
    let row = row(dto, checks, has_reviews);
    let reviewers = has_reviews.then(|| row.reviewers.clone());
    (row, RowStatus { reviewers, ..status })
}

fn row(
    dto: SearchPullRequestDto,
    checks: Option<RunStatus>,
    has_reviews: bool,
) -> PullRequestSummary {
    let state = match dto.state.as_str() {
        "MERGED" => PullRequestState::Merged,
        "CLOSED" => PullRequestState::Closed,
        _ => PullRequestState::Open,
    };
    let named = dto.labels.map(|labels| labels.into_nodes().1).unwrap_or_default();
    let mut labels: Vec<_> = named.into_iter().map(identity::label).collect();
    // By name, as the REST mapping does: the two APIs need not name them in one order.
    labels.sort_by(|one, other| one.name.cmp(&other.name));
    let requests = dto.review_requests.map(|requests| requests.into_nodes().1).unwrap_or_default();
    let opinions =
        dto.latest_opinionated_reviews.map(|reviews| reviews.into_nodes().1).unwrap_or_default();
    let latest = dto.latest_reviews.map(|reviews| reviews.into_nodes().1).unwrap_or_default();
    PullRequestSummary {
        repository_key: dto.repository.name_with_owner,
        repository_name: dto.repository.name,
        number: dto.number,
        title: dto.title,
        author: identity::actor(dto.author),
        state,
        is_draft: dto.is_draft,
        source_branch: dto.head_ref_name,
        target_branch: dto.base_ref_name,
        created_at: dto.created_at,
        updated_at: dto.updated_at,
        web_url: dto.url,
        labels,
        reviewers: if has_reviews {
            reviewers::from_search(requests, opinions, latest)
        } else {
            Vec::new()
        },
        checks,
        diff_stat: DiffStat {
            lines: dto
                .additions
                .zip(dto.deletions)
                .map(|(added, deleted)| LineCounts { added, deleted }),
            files: dto.changed_files,
        },
        head_sha: None,
        target_sha: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dto::search::SearchData;
    use crate::mapping::fixtures::parse;

    #[test]
    fn maps_search_rows() {
        let data: SearchData = parse(include_str!("../../tests/fixtures/search.json"));
        let (page, rows) = data.search.page.into_nodes();
        assert!(!page.has_next_page);
        let summaries: Vec<(PullRequestSummary, RowStatus)> =
            rows.into_iter().map(|row| summary(row, true)).collect();
        assert_eq!(summaries.len(), 1);
        let (row, status) = &summaries[0];
        assert_eq!(status.reported, Some(review_core::CheckState::Failed));
        assert_eq!(row.repository_key, "contoso/app");
        assert_eq!(row.state, PullRequestState::Merged);
        assert_eq!(row.source_branch, "feature/y");
        assert_eq!(row.target_branch, "trunk");
        assert_eq!(row.labels[0].name, "enhancement");
        assert_eq!(row.reviewers.len(), 2);
        assert_eq!(status.reviewers.as_ref(), Some(&row.reviewers), "the status names them too");
        assert_eq!(row.author.id, "1");
        assert_eq!(row.checks, Some(RunStatus::Failed));
        assert_eq!(
            row.diff_stat,
            DiffStat::new(1240, 312, 18),
            "line and file counts come with the search"
        );
    }

    /// Regression (prl-row-status round b, correction a): the status a full search row brought
    /// named no reviewers, so the approvals column read the row's copy, which a copy asked earlier
    /// could leave without them. The full node's status names its reviewers; the slim node's none.
    #[test]
    fn a_full_nodes_status_names_its_reviewers() {
        let node = || {
            let data: SearchData = parse(include_str!("../../tests/fixtures/search.json"));
            data.search.page.into_nodes().1.into_iter().next().expect("one row")
        };
        let (row, status) = summary(node(), true);
        assert_eq!(status.reviewers.as_deref().map(<[_]>::len), Some(2));
        assert_eq!(status.reviewers, Some(row.reviewers));
        let (_, slim) = summary(node(), false);
        assert_eq!(slim.reviewers, None, "the slim node asks no reviews");
    }
}
