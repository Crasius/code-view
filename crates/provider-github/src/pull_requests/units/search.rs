//! The searches of the list units: GraphQL `search(type: ISSUE, query, first, after)` with the
//! documented issue-search qualifiers, paged by cursor to the unit's row limit.
//!
//! - A role search asks the full node (checks with their contexts, reviews), so its rows'
//!   statuses cost no request of their own: they travel with the unit's answer
//!   (`UnitRows::statuses`, each unit of a batch its own rows'), and the list store keeps them
//!   beside the rows under the unit's ask time. An owner search asks the slim node (no contexts,
//!   no reviews): its rows name no reviewer and bring no status, and their checks and votes come
//!   from `row_statuses` for the rows on screen.
//! - Cost, derived from the documented formula and not measured (\[docs\] GraphQL rate and query
//!   limits: "Add up the number of requests needed to fulfill each unique connection in the call.
//!   Assume every request will reach the first or last argument limits", "Divide the number by
//!   100 and round the result to get the final aggregate cost", at least 1). The full node asks six
//!   connections per pull request (labels, review requests, two review lists, the head commit, its
//!   contexts): a page of `first` costs `1 + 6 × first` requests, 601 or 6 points at 100, 121 or 1
//!   point at [`FIRST_REPOSITORY_PAGE`] 20. The slim node asks three (labels, review requests, the
//!   head commit): 301 or 3 points at 100.
//! - GitHub ends a GraphQL request that takes longer than ten seconds and answers 502 or 504
//!   (\[docs\] "If GitHub takes more than 10 seconds to process an API request, GitHub will terminate
//!   the request", GraphQL rate and query limits, Timeouts). A full page can time out where a
//!   smaller one passes (\[observed\] with a fine-grained token), so such a page is asked again at
//!   half the size it asked, down to [`MIN_SEARCH_PAGE`]; the size that passed goes back with the
//!   answer and the unit's next load starts there. A smaller learned size is tried at its double
//!   once [`PAGE_TRIAL_WAIT`] passed since the search first had it in this process, last ran out
//!   of time or tried: the stored size follows the host back up, and a host that stays slow costs
//!   one timed-out page per search and [`PAGE_TRIAL_WAIT`], none at a start.
//! - A unit in state Open pages to its limit; in any other state its limit is the newest 100
//!   (`units.rs`), so the row limit ends the walk there too, whatever the page size.
//! - A search says how many results matched: `issueCount` (\[docs\] "The total number of issues
//!   that matched the search query. Regardless of the total number of matches, a maximum of 1,000
//!   results will be available across all types", `SearchResultItemConnection`). A null node (a
//!   result single sign-on hides) counts as a fetched result. A search is cut when the host named a
//!   next page when the walk stopped, or when it stopped at its limit with more matched than it
//!   fetched, whether or not the last page still names a next one.
//! - The results are sorted by update, so a pull request updated while a search pages moves to
//!   the front and can slip past the pages still to read. A walk of more than one page reads its
//!   first page once more at the end and adds the rows it had not seen; a row read twice (the
//!   shift moved it onto the next page too) is kept once. That read only adds: when it fails, the
//!   rows already walked stand and the next load catches up. Not covered: a pull request that
//!   leaves the search during the walk (closed) moves the later ones up, so one of them can be
//!   skipped until the next load.
//!
//! [`PAGE_TRIAL_WAIT`]: crate::client::PAGE_TRIAL_WAIT

use std::collections::HashSet;

use review_core::listing::{ListedStatus, Window};
use review_core::{AccessProblem, ProviderError, PullRequestSummary, Result, StateFilter};
use serde_json::json;

use crate::client::{GitHubClient, PER_PAGE};
use crate::dto::search::SearchData;
use crate::graphql::{self, ACTOR_FRAGMENT, Partial};
use crate::mapping::search;
use crate::sso;

/// GitHub search returns at most 1,000 results (\[docs\] "returning a maximum of 1,000 results",
/// GraphQL `search`).
pub(super) const MAX_SEARCH_RESULTS: usize = 1000;

/// The smallest search page a timed-out search is cut down to before its error is shown.
const MIN_SEARCH_PAGE: usize = 10;

/// The first page of a repository role search: one point with the full node by the documented
/// formula (`1 + 6 × 20 = 121` requests, rounded to 1). Our own number; a typical answer of a
/// role inside a few repositories fits it, and the search pages on only while the host names more.
pub(super) const FIRST_REPOSITORY_PAGE: usize = 20;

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

/// One search as a unit, or a batch of units, asks it.
pub(super) struct Search<'a> {
    pub query: &'a str,
    pub node: Node,
    /// Results read at most: they end the walk.
    pub limit: usize,
    /// A smaller first page than the page size, for a search that usually answers few rows.
    pub first_page: Option<usize>,
    /// The page size that passed last time.
    pub page_size: Option<usize>,
}

/// What a search found.
pub(super) struct Searched {
    pub rows: Vec<PullRequestSummary>,
    /// The checks and votes the full node brought for the rows; none for the slim node.
    pub statuses: Vec<ListedStatus>,
    /// The search had more than it read.
    pub has_more: bool,
    /// How many pull requests matched, as the host counts them.
    pub matched: Option<u64>,
    /// The page size that passed: always when the load started from a learned one, else only
    /// when a timeout made it smaller than [`PER_PAGE`].
    pub page_size: Option<usize>,
    /// The organizations SAML single sign-on hid from it.
    pub blocked: Vec<sso::Blocked>,
}

impl Searched {
    /// What single sign-on hid, as the access problem of a unit that answers the whole search.
    pub(super) fn access(&self, client: &GitHubClient) -> Option<AccessProblem> {
        sso::problem(client.connection(), &self.blocked)
    }
}

/// `is:pr`, the state's qualifiers, `terms`, then the most recently updated first
/// (`sort:updated`, \[docs\] "Sorting search results": the most recently updated first).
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

/// One page as it was read.
struct Page {
    rows: Vec<PullRequestSummary>,
    statuses: Vec<ListedStatus>,
    /// Results the page held, null nodes included.
    fetched: usize,
    cursor: Option<String>,
    matched: Option<u64>,
    blocked_ids: Vec<u64>,
    is_saml_denied: bool,
}

/// One search, paged with the cursor until its limit or its end (module doc).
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
    let ask = |first: usize, cursor: Option<String>| {
        read_page(client, &document, search.query, search.node, first, cursor)
    };
    let learned = search.page_size.map(|size| size.clamp(MIN_SEARCH_PAGE, PER_PAGE));
    let mut page_size = match learned {
        Some(size) if size < PER_PAGE && client.takes_page_trial(search.query) => {
            (size * 2).min(PER_PAGE)
        }
        Some(size) => size,
        None => PER_PAGE,
    };
    let mut walked = Walked::default();
    let mut first_size = None;
    while walked.fetched < search.limit {
        let size = match (first_size, search.first_page) {
            (None, Some(first_page)) => first_page.min(page_size),
            _ => page_size,
        };
        let first = (search.limit - walked.fetched).min(size);
        let page = match ask(first, walked.cursor.clone()).await {
            Ok(page) => page,
            Err(error) if is_gateway_timeout(&error) && first / 2 >= MIN_SEARCH_PAGE => {
                // Smaller than the size that ran out of time, also on a small first page.
                page_size = page_size.min(first / 2);
                client.note_page_timeout(search.query);
                continue;
            }
            Err(error) => return Err(error),
        };
        walked.pages += 1;
        first_size = first_size.or(Some(first));
        if !walked.take(page) {
            break;
        }
    }
    if walked.pages > 1
        && let Some(first) = first_size
        // Only adds rows: on a failure the rows already walked stand (module doc).
        && let Ok(again) = ask(first, None).await
    {
        let mut moved: Vec<PullRequestSummary> = again
            .rows
            .into_iter()
            .filter(|row| !walked.rows.iter().any(|seen| is_same(seen, row)))
            .collect();
        let is_moved = |status: &ListedStatus| moved.iter().any(|row| is_listed(row, status));
        let mut statuses: Vec<ListedStatus> = again.statuses.into_iter().filter(is_moved).collect();
        statuses.append(&mut walked.statuses);
        walked.statuses = statuses;
        moved.append(&mut walked.rows);
        walked.rows = moved;
    }
    let page_size = (learned.is_some() || page_size < PER_PAGE).then_some(page_size);
    Ok(walked.settle(client, search.limit, page_size).await)
}

/// A search refused as a whole for what it names: GitHub's validation error (a GraphQL error
/// other than not found or forbidden reads as 422, `graphql.rs`), as for a repository or owner
/// the token cannot see. \[untested\]: the exact error GitHub's GraphQL search answers then.
pub(super) fn is_refused_as_a_whole(error: &ProviderError) -> bool {
    error.status() == Some(422)
}

/// The searches of one unit asked one owner at a time, as one answer: each row once, the most
/// recently updated first, cut when any of them is cut; the total is unknown.
pub(super) fn merge(searches: Vec<Searched>) -> Searched {
    let mut merged = Searched {
        rows: Vec::new(),
        statuses: Vec::new(),
        has_more: false,
        matched: None,
        page_size: None,
        blocked: Vec::new(),
    };
    for searched in searches {
        merged.has_more |= searched.has_more;
        merged.page_size = match (merged.page_size, searched.page_size) {
            (Some(one), Some(other)) => Some(one.min(other)),
            (one, other) => one.or(other),
        };
        for row in searched.rows {
            if !merged.rows.iter().any(|seen| is_same(seen, &row)) {
                merged.rows.push(row);
            }
        }
        for status in searched.statuses {
            if !merged.statuses.iter().any(|seen| is_same_status(seen, &status)) {
                merged.statuses.push(status);
            }
        }
        for blocked in searched.blocked {
            if !merged.blocked.contains(&blocked) {
                merged.blocked.push(blocked);
            }
        }
    }
    merged.rows.sort_by_key(|row| std::cmp::Reverse(row.updated_at));
    merged
}

/// What the pages of one walk brought.
#[derive(Default)]
struct Walked {
    rows: Vec<PullRequestSummary>,
    statuses: Vec<ListedStatus>,
    /// Results read, null nodes included.
    fetched: usize,
    pages: usize,
    /// The next page the host named after the last one read.
    cursor: Option<String>,
    matched: Option<u64>,
    blocked_ids: Vec<u64>,
    is_saml_denied: bool,
}

impl Walked {
    /// Adds `page`; whether the host named a next one.
    fn take(&mut self, page: Page) -> bool {
        self.fetched += page.fetched;
        self.matched = page.matched.or(self.matched);
        self.is_saml_denied |= page.is_saml_denied;
        for id in page.blocked_ids {
            if !self.blocked_ids.contains(&id) {
                self.blocked_ids.push(id);
            }
        }
        self.rows.extend(page.rows);
        self.statuses.extend(page.statuses);
        self.cursor = page.cursor;
        self.cursor.is_some()
    }

    /// The search's answer: each row once, what single sign-on hid named, and whether it is cut.
    async fn settle(
        mut self,
        client: &GitHubClient,
        limit: usize,
        page_size: Option<usize>,
    ) -> Searched {
        let mut seen = HashSet::new();
        self.rows.retain(|row| seen.insert((row.repository_key.to_ascii_lowercase(), row.number)));
        let mut seen = HashSet::new();
        self.statuses.retain(|status| {
            seen.insert((status.repository_key.to_ascii_lowercase(), status.number))
        });
        let mut blocked = sso::name_organizations(client, &self.blocked_ids).await;
        if self.is_saml_denied && blocked.is_empty() {
            blocked.push(sso::Blocked { login: None });
        }
        let fetched = u64::try_from(self.fetched).unwrap_or(u64::MAX);
        let is_at_limit = self.fetched >= limit;
        Searched {
            has_more: self.cursor.is_some()
                || (is_at_limit && self.matched.is_some_and(|count| count > fetched)),
            matched: self.matched,
            rows: self.rows,
            statuses: self.statuses,
            page_size,
            blocked,
        }
    }
}

fn is_same(one: &PullRequestSummary, other: &PullRequestSummary) -> bool {
    one.number == other.number && one.repository_key.eq_ignore_ascii_case(&other.repository_key)
}

/// `status` is the one of `row`.
pub(super) fn is_listed(row: &PullRequestSummary, status: &ListedStatus) -> bool {
    row.number == status.number && row.repository_key.eq_ignore_ascii_case(&status.repository_key)
}

fn is_same_status(one: &ListedStatus, other: &ListedStatus) -> bool {
    one.number == other.number && one.repository_key.eq_ignore_ascii_case(&other.repository_key)
}

/// One page of `first` results after `cursor`, with the statuses a full node brought for its
/// rows.
async fn read_page(
    client: &GitHubClient,
    document: &str,
    query: &str,
    node: Node,
    first: usize,
    cursor: Option<String>,
) -> Result<Page> {
    let variables = json!({ "q": query, "first": first, "cursor": cursor });
    let answer: Partial<SearchData> =
        graphql::execute_partial(client, "Searching pull requests", document, variables).await?;
    let fetched = answer.data.search.page.nodes.len();
    let matched = answer.data.search.issue_count;
    let (info, nodes) = answer.data.search.page.into_nodes();
    let is_full = node == Node::Full;
    let mut statuses = Vec::new();
    let mut rows = Vec::with_capacity(nodes.len());
    for dto in nodes {
        let (row, status) = search::summary(dto, is_full);
        if is_full {
            let (repository_key, number) = (row.repository_key.clone(), row.number);
            statuses.push(ListedStatus { repository_key, number, status });
        }
        rows.push(row);
    }
    Ok(Page {
        rows,
        statuses,
        fetched,
        cursor: info.end_cursor.filter(|_| info.has_next_page),
        matched,
        blocked_ids: answer.blocked_ids,
        is_saml_denied: answer.is_saml_denied,
    })
}

/// 502 Bad Gateway or 504 Gateway Timeout: the request ran out of time behind GitHub's gateway.
fn is_gateway_timeout(error: &ProviderError) -> bool {
    matches!(error.status(), Some(502 | 504))
}

#[cfg(test)]
mod tests {
    use review_core::StateFilter;
    use review_core::listing::Window;

    use super::{query, updated_since};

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
}
