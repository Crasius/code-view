//! Pull request listing (REST per repository, GraphQL search across the owners' repositories)
//! and detail. The submodules act on one pull request: its lifecycle, reviews, labels, merge
//! policy and change detection.

pub(crate) mod auto_merge;
pub(crate) mod labels;
pub(crate) mod lifecycle;
pub(crate) mod merge_policy;
pub(crate) mod reviews;
pub(crate) mod revision;
pub(crate) mod statuses;
pub(crate) mod units;

use std::collections::{HashMap, HashSet};

use review_core::{
    DiffStat, MergeOptions, ProviderError, PullRequestDetail, PullRequestScope, PullRequestSummary,
    Result, StateFilter,
};
use serde_json::json;

use crate::client::{GitHubClient, Paging, pages_for, per_page};
use crate::dto::pull_request::PullRequestDto;
use crate::dto::search::SearchData;
use crate::graphql::{self, ACTOR_FRAGMENT, Partial};
use crate::mapping::{pull_request, search};
use crate::owners;
use crate::repo_key::RepoKey;
use crate::sso;

/// Extra pages scanned when merged/closed rows are filtered out of `state=closed`.
const MAX_FILTER_PAGES: usize = 10;

/// GitHub search returns at most 1000 results.
const MAX_SEARCH_RESULTS: usize = 1000;

/// The smallest search page a timed-out search is cut down to before its error is shown.
const MIN_SEARCH_PAGE: usize = 10;

const SEARCH_QUERY: &str = "query($q: String!, $first: Int!, $cursor: String) {
  search(type: ISSUE, query: $q, first: $first, after: $cursor) {
    pageInfo { hasNextPage endCursor }
    nodes { ... on PullRequest {
      number title url state isDraft createdAt updatedAt headRefName baseRefName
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
      additions deletions changedFiles
    } }
  }
}";

/// One repository's pull requests in `state` through REST, newest created first, at most `top`.
pub(crate) async fn list_repository(
    client: &GitHubClient,
    key: &str,
    state: StateFilter,
    top: usize,
) -> Result<Vec<PullRequestSummary>> {
    let repo = RepoKey::parse(key)?;
    let (api_state, keep): (&str, fn(&PullRequestDto) -> bool) = match state {
        StateFilter::Open => ("open", |_| true),
        StateFilter::All => ("all", |_| true),
        StateFilter::Merged => ("closed", |dto| dto.merged_at.is_some()),
        StateFilter::Closed => ("closed", |dto| dto.merged_at.is_none()),
    };
    let is_filtered = matches!(state, StateFilter::Merged | StateFilter::Closed);
    let max_pages = pages_for(top) + if is_filtered { MAX_FILTER_PAGES } else { 0 };
    let parameters = [
        ("state", api_state.to_owned()),
        ("sort", "created".to_owned()),
        ("direction", "desc".to_owned()),
        ("per_page", per_page(top)),
    ];
    let paging = Paging { limit: top, max_pages };
    let mut rows = client
        .collect_pages(
            &format!("{}/pulls", repo.api_path()),
            &parameters,
            paging,
            |page: Vec<PullRequestDto>| {
                page.into_iter()
                    .filter(keep)
                    .map(|dto| pull_request::summary(dto, &[], key))
                    .collect()
            },
        )
        .await?;
    client.forget_statuses(rows.iter().map(|row| (row.repository_key.as_str(), row.number)));
    statuses::attach(client, &mut rows).await;
    Ok(rows)
}

/// The pull requests in `state` that `role` keeps across the owners' repositories, through the
/// search (needs a token), newest created first, at most `top`; `has_more` when a search had more
/// or the searches together brought more. What SAML single sign-on hid goes to the client
/// ([`GitHubClient::partial`]).
pub(crate) async fn list_search(
    client: &GitHubClient,
    role: PullRequestScope,
    state: StateFilter,
    top: usize,
) -> Result<Found> {
    client.require_token("Listing pull requests across repositories")?;
    let (owners, mut blocked) = owners::search_owners(client).await?;
    let limit = top.min(MAX_SEARCH_RESULTS);
    let mut summaries: Vec<PullRequestSummary> = Vec::new();
    let mut seen: HashSet<(String, u64)> = HashSet::new();
    let mut left_out = LeftOut::default();
    let mut has_more = false;
    for search_query in search::queries(role, state, &owners) {
        let found = search_pages(client, &search_query, limit, &mut left_out).await?;
        has_more |= found.has_more;
        for summary in found.rows {
            if seen.insert((summary.repository_key.clone(), summary.number)) {
                summaries.push(summary);
            }
        }
    }
    for entry in sso::name_organizations(client, &left_out.organization_ids).await {
        if !blocked.contains(&entry) {
            blocked.push(entry);
        }
    }
    if left_out.is_saml_denied && blocked.is_empty() {
        blocked.push(sso::Blocked { login: None });
    }
    client.set_partial(blocked);
    summaries.sort_by_key(|summary| std::cmp::Reverse(summary.created_at));
    has_more |= summaries.len() > limit;
    summaries.truncate(limit);
    Ok(Found { rows: summaries, has_more })
}

/// The pull requests of several repositories through one search per
/// [`search::REPOSITORIES_PER_SEARCH`] of them (needs a token), kept to the user's part by `role`
/// (see [`search::repository_queries`]), most recently updated first, at most `top` per
/// repository. A shared search ranks all its repositories together, so one busy repository can
/// fill the page: when the search had more, the repositories that came back with fewer than `top`
/// are searched again without the full ones. Each round fills at least one of them (`top` rows
/// for each searched repository arrived), so a chunk ends after at most one round per repository.
/// What SAML single sign-on hides is not reported here: the overview's own listing reports it for
/// the connection.
pub(crate) async fn list_repositories(
    client: &GitHubClient,
    repositories: &[String],
    role: PullRequestScope,
    state: StateFilter,
    top: usize,
) -> Result<Vec<PullRequestSummary>> {
    client.require_token("Listing pull requests of several repositories at once")?;
    if top == 0 {
        return Ok(Vec::new());
    }
    let mut shares = Shares::new(top);
    let mut left_out = LeftOut::default();
    for chunk in repositories.chunks(repositories_per_search(top)) {
        let mut pending = chunk.to_vec();
        while let Some(search_query) =
            search::repository_queries(&pending, role, state).into_iter().next()
        {
            let limit = (top * pending.len()).min(MAX_SEARCH_RESULTS);
            let found = search_pages(client, &search_query, limit, &mut left_out).await?;
            for summary in found.rows {
                shares.add(summary);
            }
            if !found.has_more {
                break;
            }
            let short: Vec<String> =
                pending.iter().filter(|repository| !shares.is_full(repository)).cloned().collect();
            // Only a single repository past MAX_SEARCH_RESULTS stays short: there is no more.
            if short.len() == pending.len() {
                break;
            }
            pending = short;
        }
    }
    let mut summaries = shares.rows;
    summaries.sort_by_key(|summary| std::cmp::Reverse(summary.last_activity()));
    Ok(summaries)
}

/// How many repositories one search of [`list_repositories`] covers: at most
/// [`MAX_SEARCH_RESULTS`] rows per search, so no more than that many rows of `top` can fill.
pub(crate) fn repositories_per_search(top: usize) -> usize {
    search::REPOSITORIES_PER_SEARCH.min(MAX_SEARCH_RESULTS / top.max(1)).max(1)
}

/// The rows of [`list_repositories`]: each pull request once, at most `top` per repository.
/// GitHub matches `owner/name` without regard to case, so the counts do too.
struct Shares {
    top: usize,
    rows: Vec<PullRequestSummary>,
    seen: HashSet<(String, u64)>,
    counts: HashMap<String, usize>,
}

impl Shares {
    fn new(top: usize) -> Self {
        Self { top, rows: Vec::new(), seen: HashSet::new(), counts: HashMap::new() }
    }

    fn add(&mut self, summary: PullRequestSummary) {
        let repository = summary.repository_key.to_lowercase();
        let count = self.counts.entry(repository.clone()).or_default();
        if *count < self.top && self.seen.insert((repository, summary.number)) {
            *count += 1;
            self.rows.push(summary);
        }
    }

    fn is_full(&self, repository: &str) -> bool {
        self.counts.get(&repository.to_lowercase()).is_some_and(|count| *count >= self.top)
    }
}

/// What the searches reported as left out for SAML single sign-on.
#[derive(Default)]
struct LeftOut {
    organization_ids: Vec<u64>,
    is_saml_denied: bool,
}

/// The rows of one search and whether it had more than its limit let in.
pub(crate) struct Found {
    pub(crate) rows: Vec<PullRequestSummary>,
    pub(crate) has_more: bool,
}

/// One search, paged with the cursor until `limit` rows arrived or the results end.
///
/// GitHub ends a GraphQL request that takes longer than ten seconds
/// (docs.github.com/en/graphql/overview/rate-limits-and-query-limits-for-the-graphql-api, Timeouts);
/// its gateway then answers 502 or 504 with an HTML page. A fine-grained token makes each row
/// costlier to check, so a full page can time out where a smaller one passes: such a page is asked
/// again at half its size, down to [`MIN_SEARCH_PAGE`].
async fn search_pages(
    client: &GitHubClient,
    search_query: &str,
    limit: usize,
    left_out: &mut LeftOut,
) -> Result<Found> {
    let document = [SEARCH_QUERY, ACTOR_FRAGMENT].concat();
    let mut summaries = Vec::new();
    let mut cursor: Option<String> = None;
    let mut page_size = crate::client::PER_PAGE;
    while summaries.len() < limit {
        let first = (limit - summaries.len()).min(page_size);
        let variables = json!({ "q": search_query, "first": first, "cursor": cursor });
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
            if !left_out.organization_ids.contains(&id) {
                left_out.organization_ids.push(id);
            }
        }
        left_out.is_saml_denied |= answer.is_saml_denied;
        let (page, rows) = answer.data.search.into_nodes();
        let (rows, statuses): (Vec<PullRequestSummary>, Vec<_>) = rows
            .into_iter()
            .map(search::summary)
            .map(|(row, status)| {
                let key = (row.repository_key.clone(), row.number);
                (row, (key, status))
            })
            .unzip();
        client.remember_statuses(statuses);
        summaries.extend(rows);
        cursor = page.end_cursor.filter(|_| page.has_next_page);
        if cursor.is_none() {
            break;
        }
    }
    Ok(Found { has_more: cursor.is_some(), rows: summaries })
}

/// 502 Bad Gateway or 504 Gateway Timeout: the request ran out of time behind GitHub's gateway.
fn is_gateway_timeout(error: &ProviderError) -> bool {
    matches!(error.status(), Some(502 | 504))
}

pub(crate) async fn fetch(
    client: &GitHubClient,
    repo: &RepoKey<'_>,
    number: u64,
) -> Result<PullRequestDto> {
    client.get_json(&repo.pull_path(number)).await
}

/// The commit title and body of a merge or an auto-merge: the first line of the message is the
/// title, the rest its body. Rebasing writes no commit of its own, and a blank message lets
/// GitHub choose.
pub(super) fn commit_message(options: &MergeOptions) -> Option<(&str, &str)> {
    let message =
        options.commit_message.as_deref().map(str::trim).filter(|message| !message.is_empty())?;
    if !options.strategy.takes_message() {
        return None;
    }
    let (title, body) = message.split_once('\n').unwrap_or((message, ""));
    Some((title.trim(), body.trim()))
}

/// Line and file counts of rows the REST listing brought, which leaves them out: one
/// `GET /repos/{o}/{r}/pulls/{n}` each. Search rows carry them already.
pub(crate) async fn diff_stats(
    client: &GitHubClient,
    key: &str,
    numbers: &[u64],
) -> Result<Vec<(u64, DiffStat)>> {
    let repo = RepoKey::parse(key)?;
    let mut stats = Vec::new();
    for &number in numbers {
        let dto = fetch(client, &repo, number).await?;
        stats.push((number, pull_request::summary(dto, &[], key).diff_stat));
    }
    Ok(stats)
}

pub(crate) async fn detail(
    client: &GitHubClient,
    key: &str,
    number: u64,
) -> Result<PullRequestDetail> {
    let repo = RepoKey::parse(key)?;
    let (dto, reviews) =
        tokio::try_join!(fetch(client, &repo, number), reviews::list(client, &repo, number))?;
    Ok(pull_request::detail(dto, &reviews, key))
}

#[cfg(test)]
mod tests {
    use review_core::{MergeOptions, MergeStrategy, PullRequestScope, StateFilter};
    use serde_json::{Value, json};
    use wiremock::matchers::{body_string_contains, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::{commit_message, list_repositories};
    use crate::client::{GitHubClient, test_connection};

    fn node(repository: &str, number: u64, created: &str) -> Value {
        json!({
            "number": number, "title": format!("Change {number}"), "url": format!("https://ghe.example/{repository}/pull/{number}"),
            "state": "OPEN", "isDraft": false, "createdAt": created, "updatedAt": created,
            "headRefName": format!("feature/{number}"), "baseRefName": "main",
            "author": { "login": "mona", "databaseId": 1 },
            "repository": { "nameWithOwner": repository, "name": repository.rsplit('/').next() },
            "labels": { "nodes": [] }, "reviewRequests": { "nodes": [] }, "latestOpinionatedReviews": { "nodes": [] },
            "commits": { "nodes": [] },
        })
    }

    fn search(q: &str, first: usize, has_next: bool, nodes: &[Value]) -> Mock {
        Mock::given(method("POST"))
            .and(path("/api/graphql"))
            .and(body_string_contains(q))
            .and(body_string_contains(format!(r#""first":{first}"#)))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "data": { "search": {
                "pageInfo": { "hasNextPage": has_next, "endCursor": "c" }, "nodes": nodes
            } } })))
            .expect(1)
    }

    /// Several repositories share one search, so one busy repository can fill the page: each keeps
    /// at most `top` rows, and the repositories that came back short while the search had more are
    /// searched again on their own.
    #[tokio::test]
    async fn a_busy_repository_leaves_the_others_their_share() {
        let server = MockServer::start().await;
        let busy: Vec<Value> = (1..=4)
            .map(|number| node("acme/busy", number, &format!("2026-10-0{}T10:00:00Z", 5 - number)))
            .collect();
        let both = r#""q":"is:pr is:open repo:acme/busy repo:acme/quiet sort:updated-desc""#;
        search(both, 4, true, &busy).mount(&server).await;
        let quiet = vec![node("acme/quiet", 9, "2026-09-01T10:00:00Z")];
        search(r#""q":"is:pr is:open repo:acme/quiet sort:updated-desc""#, 2, false, &quiet)
            .mount(&server)
            .await;
        let connection = test_connection(&server.uri(), Some("test-token"));
        let client = GitHubClient::new(connection, reqwest::Client::new());
        let repositories = ["acme/busy".to_owned(), "acme/quiet".to_owned()];

        let rows = list_repositories(
            &client,
            &repositories,
            PullRequestScope::Visible,
            StateFilter::Open,
            2,
        )
        .await
        .expect("both repositories");
        let listed: Vec<(&str, u64)> =
            rows.iter().map(|row| (row.repository_key.as_str(), row.number)).collect();
        assert_eq!(listed, [("acme/busy", 1), ("acme/busy", 2), ("acme/quiet", 9)]);
    }

    fn options(strategy: MergeStrategy, message: &str) -> MergeOptions {
        MergeOptions {
            strategy,
            delete_source_branch: false,
            commit_message: Some(message.to_owned()),
            head_sha: "abc".to_owned(),
        }
    }

    #[test]
    fn the_message_splits_into_title_and_body_except_for_rebase() {
        assert_eq!(
            commit_message(&options(MergeStrategy::Squash, "Title\n\nBody")),
            Some(("Title", "Body"))
        );
        assert_eq!(commit_message(&options(MergeStrategy::Merge, "  ")), None);
        assert_eq!(commit_message(&options(MergeStrategy::Rebase, "Title")), None);
    }
}
