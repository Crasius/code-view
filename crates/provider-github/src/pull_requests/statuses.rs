//! The checks of list rows ([`review_core::Provider::row_statuses`]).
//!
//! Search rows bring theirs: the search query selects the head commit's check rollup with its
//! first page of check runs and statuses, and the review decision, and the client keeps them
//! ([`GitHubClient::listed_status`]), so those rows cost no request. Rows of a repository's REST
//! listing have neither checks nor votes, and name only the reviewers still asked for; one GraphQL
//! request per [`ROWS_PER_QUERY`] of them asks each pull request under an alias
//! (`pr7: pullRequest(number: 7)`), which also tells the required checks (`isRequired` takes the
//! pull request as an argument, so only a query that names it can ask) and every user's latest
//! review. The listing runs it for all its rows at once ([`attach`]), so the rows name everyone
//! whose review is in before they are filtered by person, and their checks are answered from it.
//! A number GitHub does not know comes back as `null` with a `NOT_FOUND` error and is left out
//! ([`graphql::execute_found`]). GraphQL needs a token: anonymous rows report nothing and keep the
//! listed reviewers.

use std::collections::HashMap;
use std::fmt::Write as _;

use futures_util::{StreamExt, stream};
use review_core::{PullRequestSummary, Result, RowStatus, http};
use serde::Deserialize;
use serde_json::json;

use crate::client::GitHubClient;
use crate::dto::search::{HeadCommitNodeDto, LatestReviewDto, ReviewRequestDto};
use crate::graphql::{self, ACTOR_FRAGMENT, Connection};
use crate::mapping::{checks, reviewers};
use crate::repo_key::RepoKey;

/// Pull requests one query asks for; each alias selects a few small connections, so 25 keep the
/// query far below GitHub's node limit and its rate-limit cost at one point.
const ROWS_PER_QUERY: usize = 25;

/// Batches a listing's [`attach`] has in flight at once: a full page of 100 rows waits one round
/// trip, and the host's budget (six requests at a time) keeps room for the others. Our own limit.
const MAX_BATCHES_IN_FLIGHT: usize = 4;

#[derive(Debug, Deserialize)]
struct Data {
    repository: Option<HashMap<String, Option<RowDto>>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RowDto {
    number: u64,
    review_decision: Option<String>,
    review_requests: Option<Connection<ReviewRequestDto>>,
    latest_opinionated_reviews: Option<Connection<LatestReviewDto>>,
    latest_reviews: Option<Connection<LatestReviewDto>>,
    commits: Option<Connection<HeadCommitNodeDto>>,
}

pub(crate) async fn row_statuses(
    client: &GitHubClient,
    repo: &str,
    numbers: &[u64],
) -> Result<Vec<(u64, RowStatus)>> {
    let mut statuses = Vec::new();
    let mut unlisted = Vec::new();
    for &number in numbers {
        match client.listed_status(repo, number) {
            Some(status) => statuses.push((number, status)),
            None => unlisted.push(number),
        }
    }
    if unlisted.is_empty() || !client.has_token() {
        return Ok(statuses);
    }
    statuses.extend(fetch(client, repo, &unlisted).await?);
    Ok(statuses)
}

/// Gives the rows of a repository's REST listing everyone whose review is in, which that listing
/// leaves out (it names only `requested_reviewers`): the rows' batched status query runs with the
/// listing, its batches side by side (at most [`MAX_BATCHES_IN_FLIGHT`]), its reviewers replace the
/// listed ones, and the client keeps its answers so the rows' [`row_statuses`] cost no further
/// request. It adds to the listing and never holds it back: no token, a rate-limit pause or a
/// failed batch leave that batch's rows as listed, and their checks are then asked for on their
/// own, where a failure shows on the row.
pub(crate) async fn attach(client: &GitHubClient, rows: &mut [PullRequestSummary]) {
    let Some(repo) = rows.first().map(|row| row.repository_key.clone()) else {
        return;
    };
    if !client.has_token() {
        return;
    }
    let Ok(key) = RepoKey::parse(&repo) else {
        return;
    };
    let numbers: Vec<u64> = rows.iter().map(|row| row.number).collect();
    let key = &key;
    // Owned batches: a closure taking a borrowed one is not general enough for the provider's
    // `Send` future.
    let chunks = numbers.chunks(ROWS_PER_QUERY).map(<[u64]>::to_vec);
    let batches: Vec<Result<Vec<(u64, RowStatus)>>> = http::without_waiting(
        stream::iter(chunks)
            .map(|chunk| async move { fetch_chunk(client, key, &chunk).await })
            .buffered(MAX_BATCHES_IN_FLIGHT)
            .collect(),
    )
    .await;
    let statuses: Vec<(u64, RowStatus)> =
        batches.into_iter().filter_map(Result::ok).flatten().collect();
    for (number, status) in &statuses {
        let row = rows.iter_mut().find(|row| row.number == *number);
        if let (Some(row), Some(reviewers)) = (row, &status.reviewers) {
            row.reviewers.clone_from(reviewers);
        }
    }
    client.remember_statuses(
        statuses.into_iter().map(|(number, status)| ((repo.clone(), number), status)).collect(),
    );
}

/// The statuses of `numbers` in `repo`, one GraphQL request per [`ROWS_PER_QUERY`] of them.
async fn fetch(
    client: &GitHubClient,
    repo: &str,
    numbers: &[u64],
) -> Result<Vec<(u64, RowStatus)>> {
    let key = RepoKey::parse(repo)?;
    let mut statuses = Vec::new();
    for chunk in numbers.chunks(ROWS_PER_QUERY) {
        statuses.extend(fetch_chunk(client, &key, chunk).await?);
    }
    Ok(statuses)
}

/// The statuses of one batch of at most [`ROWS_PER_QUERY`] pull requests: one GraphQL request.
async fn fetch_chunk(
    client: &GitHubClient,
    key: &RepoKey<'_>,
    chunk: &[u64],
) -> Result<Vec<(u64, RowStatus)>> {
    let document = [query(chunk).as_str(), ACTOR_FRAGMENT].concat();
    let variables = json!({ "owner": key.owner, "name": key.name });
    let data: Data =
        graphql::execute_found(client, "Loading the checks of pull requests", &document, variables)
            .await?;
    let rows = data.repository.into_iter().flat_map(HashMap::into_values).flatten();
    Ok(rows.map(|row| (row.number, row_status(row))).collect())
}

fn row_status(row: RowDto) -> RowStatus {
    let rollup = row
        .commits
        .and_then(|commits| commits.into_nodes().1.into_iter().next())
        .and_then(|node| node.commit.status_check_rollup);
    let requests = row.review_requests.map(|requests| requests.into_nodes().1).unwrap_or_default();
    let opinions =
        row.latest_opinionated_reviews.map(|reviews| reviews.into_nodes().1).unwrap_or_default();
    let latest = row.latest_reviews.map(|reviews| reviews.into_nodes().1).unwrap_or_default();
    RowStatus {
        reviewers: Some(reviewers::from_search(requests, opinions, latest)),
        ..checks::row_status(rollup, row.review_decision.as_deref())
    }
}

/// One alias per pull request of `numbers`.
fn query(numbers: &[u64]) -> String {
    let mut document = String::from(
        "query($owner: String!, $name: String!) { repository(owner: $owner, name: $name) {",
    );
    for number in numbers {
        let _infallible = write!(
            document,
            " pr{number}: pullRequest(number: {number}) {{ number reviewDecision
  reviewRequests(first: 20) {{ nodes {{ requestedReviewer {{ __typename
    ... on User {{ login avatarUrl databaseId name }} ... on Team {{ databaseId name slug }} }} }} }}
  latestOpinionatedReviews(first: 20) {{ nodes {{ state author {{ ...actor }} }} }}
  latestReviews(first: 20) {{ nodes {{ state author {{ ...actor }} }} }}
  commits(last: 1) {{ nodes {{ commit {{ statusCheckRollup {{ state
    contexts(first: 50) {{ totalCount nodes {{ __typename
      ... on CheckRun {{ name status conclusion isRequired(pullRequestNumber: {number}) }}
      ... on StatusContext {{ context state description isRequired(pullRequestNumber: {number}) }}
    }} }} }} }} }} }} }}"
        );
    }
    document.push_str(" } }");
    document
}

#[cfg(test)]
mod tests {
    use review_core::{CheckState, ReviewVote};

    use super::*;

    #[test]
    fn each_pull_request_gets_an_alias_that_names_it_for_its_required_checks() {
        let document = query(&[7, 12]);
        assert!(document.contains("pr7: pullRequest(number: 7)"), "{document}");
        assert!(document.contains("isRequired(pullRequestNumber: 12)"), "{document}");
        assert_eq!(document.matches("pullRequest(number:").count(), 2);
        assert_eq!(document.matches("latestReviews(first: 20)").count(), 2, "every review in");
    }

    #[test]
    fn maps_aliased_rows_with_checks_and_votes() {
        let row: RowDto = serde_json::from_str(
            r#"{"number": 7, "reviewDecision": "APPROVED",
                "reviewRequests": {"nodes": []},
                "latestOpinionatedReviews": {"nodes": [{"state": "APPROVED", "author": {"login": "ann", "databaseId": 1}}]},
                "commits": {"nodes": [{"commit": {"statusCheckRollup": {"state": "SUCCESS", "contexts": {"totalCount": 1,
                    "nodes": [{"__typename": "CheckRun", "name": "build", "status": "COMPLETED", "conclusion": "SUCCESS", "isRequired": true}]}}}}]}}"#,
        )
        .expect("fixture");
        let status = row_status(row);
        assert_eq!(status.verdict(), Some(CheckState::Passed));
        assert_eq!(status.checks[0].is_required, Some(true));
        assert_eq!(status.passed_of(), (1, 1), "the review decision is no check");
        assert_eq!(
            status.required_approvals.map(|review| review.state),
            Some(CheckState::Passed),
            "the review decision"
        );
        let votes: Vec<ReviewVote> =
            status.reviewers.expect("votes").iter().map(|reviewer| reviewer.vote).collect();
        assert_eq!(votes, [ReviewVote::Approved]);
    }
}
