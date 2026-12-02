//! The searches of the list units: GraphQL `search(type: ISSUE, query, first, after)` with the
//! documented issue-search qualifiers, paged by cursor to the unit's row limit.
//!
//! - A role unit asks the full node (checks with their contexts, reviews), so its rows' statuses
//!   cost no request of their own; an owner unit asks the slim node (no contexts, no reviews) and
//!   its rows' checks and votes come from `row_statuses` for the rows on screen.
//! - GitHub ends a GraphQL request that takes longer than ten seconds and answers 502 or 504
//!   (docs: "If GitHub takes more than 10 seconds to process an API request, GitHub will terminate
//!   the request", GraphQL rate and query limits, Timeouts). A full page can time out where a
//!   smaller one passes (seen with a fine-grained token), so such a page is asked again at half its
//!   size, down to [`MIN_SEARCH_PAGE`]; the size that passed goes back with the answer and the
//!   unit's next load starts there.
//! - The documented search limit of 30 requests per minute is stated for the REST search; the
//!   GraphQL pages do not say whether `search` counts against it (docs: not stated), so owner
//!   searches leave [`OWNER_SEARCH_SPACING`](crate::client::OWNER_SEARCH_SPACING) between each
//!   other (ours; none against the tests' mock hosts). Role searches are two per list and go out
//!   at once.
//! - A search says how many results matched: `issueCount` (docs: "The total number of issues that
//!   matched the search query. Regardless of the total number of matches, a maximum of 1,000
//!   results will be available across all types", `SearchResultItemConnection`). A unit that
//!   stopped at its limit with more matched says it is cut, whether or not the last page still
//!   names a next one.

use review_core::listing::Window;
use review_core::{AccessProblem, ProviderError, PullRequestSummary, Result, StateFilter};
use serde_json::json;

use crate::client::{GitHubClient, PER_PAGE};
use crate::dto::search::SearchData;
use crate::graphql::{self, ACTOR_FRAGMENT, Partial};
use crate::mapping::search;
use crate::sso;

/// GitHub search returns at most 1,000 results (docs: "returning a maximum of 1,000 results",
/// GraphQL `search`).
pub(super) const MAX_SEARCH_RESULTS: usize = 1000;

/// The smallest search page a timed-out search is cut down to before its error is shown.
const MIN_SEARCH_PAGE: usize = 10;

const FULL_NODE: &str = "number title url state isDraft createdAt updatedAt headRefName baseRefName
      author { ...actor }
      repository { nameWithOwner name }
      labels(first: 20) { nodes { name color description } }
      reviewRequests(first: 20) { nodes { requestedReviewer {
        __typename
        ... on User { login avatarUrl databaseId name }
        ... on Team { databaseId name slug }
      } } }
      latestOpinionatedReviews(first: 20) { nodes { state author { ...actor } } }
      latestReviews(first: 20) { nodes { state author { ...actor } } }
      reviewDecision
      commits(last: 1) { nodes { commit { statusCheckRollup { state
        contexts(first: 50) { totalCount nodes { __typename
          ... on CheckRun { name status conclusion }
          ... on StatusContext { context state description }
        } }
      } } } }
      additions deletions changedFiles";

/// The slim node: no check contexts and no reviews.
const SLIM_NODE: &str = "number title url state isDraft createdAt updatedAt headRefName baseRefName
      author { ...actor }
      repository { nameWithOwner name }
      labels(first: 20) { nodes { name color description } }
      reviewRequests(first: 20) { nodes { requestedReviewer {
        __typename
        ... on User { login avatarUrl databaseId name }
        ... on Team { databaseId name slug }
      } } }
      commits(last: 1) { nodes { commit { statusCheckRollup { state } } } }
      additions deletions changedFiles";

/// Which node a search asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Node {
    /// Checks with contexts and reviews: the rows' statuses come with them.
    Full,
    /// Neither: the rows' statuses are asked for on screen.
    Slim,
}

/// One search as a unit asks it.
pub(super) struct Search<'a> {
    pub query: &'a str,
    pub node: Node,
    pub limit: usize,
    /// The page size that passed last time, if smaller than [`PER_PAGE`].
    pub page_size: Option<usize>,
    /// Leaves the connection's owner search spacing to its other spaced searches.
    pub is_spaced: bool,
}

/// What a search found.
pub(super) struct Searched {
    pub rows: Vec<PullRequestSummary>,
    /// The search had more than its limit let in.
    pub has_more: bool,
    /// How many pull requests matched, as the host counts them.
    pub matched: Option<u64>,
    /// The page size that passed, when a timeout made it smaller than [`PER_PAGE`].
    pub page_size: Option<usize>,
    /// What SAML single sign-on hid from it.
    pub access: Option<AccessProblem>,
}

/// `is:pr`, the state's qualifiers, `terms`, then the most recently updated first
/// (`sort:updated`, documented on "Sorting search results" as the most recently updated first).
pub(super) fn query(state: StateFilter, terms: &[&str]) -> String {
    let state = match state {
        StateFilter::Open => "is:open",
        StateFilter::Merged => "is:merged",
        StateFilter::Closed => "is:closed is:unmerged",
        StateFilter::All => "",
    };
    std::iter::once("is:pr")
        .chain(std::iter::once(state))
        .chain(terms.iter().copied())
        .chain(std::iter::once("sort:updated"))
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// `updated:>=YYYY-MM-DD` for the first day of `window`, counted back from today (UTC). The date
/// form is documented; a time of day is too (`THH:MM:SS+00:00`), but a window of days needs none.
pub(super) fn updated_since(window: Window) -> String {
    let today = time::OffsetDateTime::now_utc().date();
    let first = today.saturating_sub(time::Duration::days(i64::from(window.days)));
    let month = u8::from(first.month());
    format!("updated:>={:04}-{month:02}-{:02}", first.year(), first.day())
}

/// One search, paged with the cursor until its limit or its end.
pub(super) async fn pages(client: &GitHubClient, search: Search<'_>) -> Result<Searched> {
    let fields = match search.node {
        Node::Full => FULL_NODE,
        Node::Slim => SLIM_NODE,
    };
    let document = format!(
        "query($q: String!, $first: Int!, $cursor: String) {{
  search(type: ISSUE, query: $q, first: $first, after: $cursor) {{
    issueCount
    pageInfo {{ hasNextPage endCursor }}
    nodes {{ ... on PullRequest {{ {fields} }} }}
  }}
}}{ACTOR_FRAGMENT}"
    );
    let mut rows = Vec::new();
    let mut cursor: Option<String> = None;
    let mut page_size = search.page_size.unwrap_or(PER_PAGE).clamp(MIN_SEARCH_PAGE, PER_PAGE);
    let mut blocked_ids: Vec<u64> = Vec::new();
    let mut is_saml_denied = false;
    let mut matched: Option<u64> = None;
    while rows.len() < search.limit {
        let first = (search.limit - rows.len()).min(page_size);
        if search.is_spaced {
            space(client).await;
        }
        let variables = json!({ "q": search.query, "first": first, "cursor": cursor });
        let answer: Partial<SearchData> =
            match graphql::execute_partial(client, "Searching pull requests", &document, variables)
                .await
            {
                Ok(answer) => answer,
                Err(error) if is_gateway_timeout(&error) && first / 2 >= MIN_SEARCH_PAGE => {
                    page_size = first / 2;
                    continue;
                }
                Err(error) => return Err(error),
            };
        for id in answer.blocked_ids {
            if !blocked_ids.contains(&id) {
                blocked_ids.push(id);
            }
        }
        is_saml_denied |= answer.is_saml_denied;
        matched = answer.data.search.issue_count.or(matched);
        let (page, nodes) = answer.data.search.page.into_nodes();
        let (found, statuses): (Vec<PullRequestSummary>, Vec<_>) = nodes
            .into_iter()
            .map(search::summary)
            .map(|(row, status)| {
                let key = (row.repository_key.clone(), row.number);
                (row, (key, status))
            })
            .unzip();
        if search.node == Node::Full {
            client.remember_statuses(statuses);
        }
        rows.extend(found);
        cursor = page.end_cursor.filter(|_| page.has_next_page);
        if cursor.is_none() {
            break;
        }
    }
    let mut blocked = sso::name_organizations(client, &blocked_ids).await;
    if is_saml_denied && blocked.is_empty() {
        blocked.push(sso::Blocked { login: None });
    }
    let shown = u64::try_from(rows.len()).unwrap_or(u64::MAX);
    let is_at_limit = rows.len() >= search.limit;
    Ok(Searched {
        has_more: cursor.is_some() || (is_at_limit && matched.is_some_and(|count| count > shown)),
        matched,
        rows,
        page_size: (page_size < PER_PAGE).then_some(page_size),
        access: sso::problem(client.connection(), &blocked),
    })
}

/// Waits until the connection's next spaced search may go out and books the one after it.
async fn space(client: &GitHubClient) {
    let at = {
        let mut next = client.owner_search_at().lock().await;
        let now = tokio::time::Instant::now();
        let at = next.map_or(now, |next| next.max(now));
        *next = Some(at + client.owner_search_spacing());
        at
    };
    tokio::time::sleep_until(at).await;
}

/// 502 Bad Gateway or 504 Gateway Timeout: the request ran out of time behind GitHub's gateway.
fn is_gateway_timeout(error: &ProviderError) -> bool {
    matches!(error.status(), Some(502 | 504))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use review_core::StateFilter;
    use review_core::listing::Window;

    use super::{query, space, updated_since};
    use crate::client::{GitHubClient, OWNER_SEARCH_SPACING, test_connection};

    #[test]
    fn queries_name_the_state_and_sort_by_update() {
        assert_eq!(
            query(StateFilter::Open, &["involves:@me"]),
            "is:pr is:open involves:@me sort:updated"
        );
        assert_eq!(
            query(StateFilter::Closed, &["org:acme"]),
            "is:pr is:closed is:unmerged org:acme sort:updated"
        );
        assert_eq!(
            query(StateFilter::All, &["review-requested:@me"]),
            "is:pr review-requested:@me sort:updated"
        );
    }

    #[test]
    fn a_window_asks_from_its_first_day() {
        let iso = time::macros::format_description!("[year]-[month]-[day]");
        let expected = |today: time::Date| {
            let first = (today - time::Duration::days(30)).format(&iso).expect("an ISO date");
            format!("updated:>={first}")
        };
        let before = time::OffsetDateTime::now_utc().date();
        let since = updated_since(Window { days: 30 });
        let after = time::OffsetDateTime::now_utc().date();
        assert!(since == expected(before) || since == expected(after), "{since}");
    }

    /// Owner searches of one connection go out [`OWNER_SEARCH_SPACING`] apart: the first at once,
    /// each next one booked behind the one before. On a paused clock, without a request.
    #[tokio::test(start_paused = true)]
    async fn owner_searches_go_out_spaced() {
        let connection = test_connection("http://127.0.0.1:9", Some("token"));
        let client = GitHubClient::new(connection, reqwest::Client::new())
            .with_owner_search_spacing(OWNER_SEARCH_SPACING);
        let start = tokio::time::Instant::now();
        space(&client).await;
        assert_eq!(start.elapsed(), Duration::ZERO, "the first goes out at once");
        space(&client).await;
        assert_eq!(start.elapsed(), OWNER_SEARCH_SPACING, "the second waits its spacing");
        space(&client).await;
        assert_eq!(start.elapsed(), OWNER_SEARCH_SPACING * 2);
    }
}
