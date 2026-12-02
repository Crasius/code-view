//! Request building: API roots, GitHub headers, auth and `Link`-header pagination, and what one
//! connection keeps in memory between list loads: owner kinds (one lookup per owner, shared by the
//! loads that ask at the same time), the reach, the login, the organization names single sign-on
//! hid, the statuses the full-node searches brought (dropped by a REST listing of the same rows,
//! and by a slim search or the full unit itself once no full unit's latest answer lists the row),
//! when a search last ran out of time at a page size or tried a larger one ([`PAGE_TRIAL_WAIT`]),
//! and the batch members a grouped search cannot carry ([`ALONE_TTL`]). Nothing of it is saved;
//! each start learns it again.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use reqwest::header::ACCEPT;
use reqwest::{Client, Method, RequestBuilder, Url};
use review_core::{Connection, ProviderError, Result, RowStatus, http};
use serde::de::DeserializeOwned;

use crate::owners::{OwnerKind, Reach};

const API_VERSION: &str = "2022-11-28";
const MEDIA_TYPE: &str = "application/vnd.github+json";
const PUBLIC_WEB_ROOTS: [&str; 2] = ["https://github.com", "https://www.github.com"];
pub(crate) const PUBLIC_API_ROOT: &str = "https://api.github.com";

/// Page size for every REST and GraphQL listing; GitHub's maximum.
pub(crate) const PER_PAGE: usize = 100;

/// How long a search page size that a gateway timeout made smaller is kept before a load tries the
/// double again (`pull_requests::units::search`): our own number.
pub(crate) const PAGE_TRIAL_WAIT: Duration = Duration::from_secs(3600);

/// How long a batch member the host refused alone answers that refusal without a request before
/// it is asked alone once more: our own number.
pub(crate) const ALONE_TTL: Duration = Duration::from_secs(600);

/// Why a batch member is asked outside its group.
#[derive(Debug, Clone)]
pub(crate) enum Alone {
    /// The host refused the member's own search with `error`: answered from memory until `until`
    /// ([`ALONE_TTL`]), then asked alone.
    Refused { until: Instant, error: ProviderError },
    /// The member's own search answered rows of another name (a renamed or moved repository or
    /// owner): asked alone, where every row is its own, until its rows carry its name again.
    Renamed,
}

/// REST and GraphQL endpoints derived from the web root the user configured.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ApiRoots {
    pub rest: String,
    pub graphql: String,
}

impl ApiRoots {
    /// `https://github.com` → `api.github.com`; any other host is GitHub Enterprise Server.
    pub(crate) fn for_base_url(base_url: &str) -> Self {
        let base = base_url.trim_end_matches('/');
        if is_public_web_root(base) {
            return Self {
                rest: PUBLIC_API_ROOT.to_owned(),
                graphql: format!("{PUBLIC_API_ROOT}/graphql"),
            };
        }
        Self { rest: format!("{base}/api/v3"), graphql: format!("{base}/api/graphql") }
    }
}

/// Whether `base_url` is public github.com rather than a GitHub Enterprise Server.
pub(crate) fn is_public_web_root(base_url: &str) -> bool {
    let base = base_url.trim_end_matches('/');
    PUBLIC_WEB_ROOTS.iter().any(|root| base.eq_ignore_ascii_case(root))
}

/// How far a listing pages: stop at `limit` items or after `max_pages` requests.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Paging {
    pub limit: usize,
    pub max_pages: usize,
}

impl Paging {
    pub(crate) const fn pages(max_pages: usize) -> Self {
        Self { limit: usize::MAX, max_pages }
    }
}

/// What a walk over `rel="next"` links read ([`GitHubClient::collect_walk`]).
pub(crate) struct Walk<T> {
    pub items: Vec<T>,
    /// The host named a further page, or the limit cut a page, when the walk stopped.
    pub has_more: bool,
    /// Pages read.
    pub pages: usize,
}

pub(crate) struct GitHubClient {
    http: Client,
    connection: Connection,
    roots: ApiRoots,
    /// Each owner's kind by its lowercase name, in a cell the loads that ask at the same time share:
    /// the first asks the host, the others wait for its answer. A failed lookup leaves the cell
    /// empty, so the next load asks again.
    owner_kinds: Mutex<HashMap<String, Arc<tokio::sync::OnceCell<OwnerKind>>>>,
    /// The signed-in user and their organizations with the time they were looked up; an async
    /// lock so concurrent loads share one lookup.
    reach: tokio::sync::Mutex<Option<(Instant, Reach)>>,
    /// The signed-in user's login, once any answer named it.
    login: Mutex<Option<String>>,
    /// When a search first had a learned page size, last ran out of time at a page size or tried a
    /// larger one, by its query: a smaller learned size is tried larger [`PAGE_TRIAL_WAIT`] after it.
    page_trials: Mutex<HashMap<String, Instant>>,
    /// The batch members asked outside their group, by their lowercase owner or repository.
    alone: Mutex<HashMap<String, Alone>>,
    organization_logins: Mutex<HashMap<u64, String>>,
    /// The checks of the rows the full-node units listed, by repository and number: what a list
    /// row's checks are answered from without a request. Each full answer replaces its rows'
    /// entries; a REST listing drops them, and so do a slim search and a full unit that no longer
    /// lists a row, unless a full unit's latest answer still lists it. At most
    /// [`MAX_LISTED_STATUSES`] are kept.
    listed_statuses: Mutex<HashMap<(String, u64), RowStatus>>,
    /// The rows each full-node unit listed in its latest answer, by the unit's id (a batch member
    /// with its own rows, whatever the batch it was asked in): whether a remembered status is still
    /// as current as the latest listing of its row.
    full_listings: Mutex<HashMap<String, HashSet<RowKey>>>,
}

/// A row of a listing: its repository and number.
pub(crate) type RowKey = (String, u64);

/// Search results are capped at 1000 per search; a few searches' worth of rows stay known.
const MAX_LISTED_STATUSES: usize = 5000;

impl GitHubClient {
    pub(crate) fn new(connection: Connection, http: Client) -> Self {
        let roots = ApiRoots::for_base_url(connection.base_url());
        Self {
            http,
            connection,
            roots,
            owner_kinds: Mutex::new(HashMap::new()),
            reach: tokio::sync::Mutex::new(None),
            login: Mutex::new(None),
            page_trials: Mutex::new(HashMap::new()),
            alone: Mutex::new(HashMap::new()),
            organization_logins: Mutex::new(HashMap::new()),
            listed_statuses: Mutex::new(HashMap::new()),
            full_listings: Mutex::new(HashMap::new()),
        }
    }

    pub(crate) fn connection(&self) -> &Connection {
        &self.connection
    }

    pub(crate) fn graphql_url(&self) -> &str {
        &self.roots.graphql
    }

    pub(crate) fn rest_url(&self) -> &str {
        &self.roots.rest
    }

    pub(crate) fn has_token(&self) -> bool {
        self.connection.token().is_some()
    }

    pub(crate) fn require_token(&self, action: &str) -> Result<()> {
        if self.has_token() {
            return Ok(());
        }
        Err(ProviderError::requires_token(action))
    }

    /// A request to an absolute URL with GitHub headers and, when configured, the bearer token.
    pub(crate) fn request(&self, method: Method, url: &str) -> RequestBuilder {
        let builder = self
            .http
            .request(method, url)
            .header(ACCEPT, MEDIA_TYPE)
            .header("X-GitHub-Api-Version", API_VERSION);
        match self.connection.token() {
            Some(token) => builder.bearer_auth(token),
            None => builder,
        }
    }

    /// A request to `path` (starting with `/`) below the REST root.
    pub(crate) fn rest(&self, method: Method, path: &str) -> RequestBuilder {
        self.request(method, &format!("{}{path}", self.roots.rest))
    }

    pub(crate) async fn get_json<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        http::json(self.rest(Method::GET, path)).await
    }

    /// Follows `rel="next"` links, turning each decoded page into items with `extract`.
    pub(crate) async fn collect_pages<P, T>(
        &self,
        path: &str,
        query: &[(&str, String)],
        paging: Paging,
        extract: impl FnMut(P) -> Vec<T>,
    ) -> Result<Vec<T>>
    where
        P: DeserializeOwned,
    {
        Ok(self.collect_walk(path, query, paging, extract).await?.items)
    }

    /// [`Self::collect_pages`], also saying whether the host had more when the walk stopped and how
    /// many pages it read.
    pub(crate) async fn collect_walk<P, T>(
        &self,
        path: &str,
        query: &[(&str, String)],
        paging: Paging,
        mut extract: impl FnMut(P) -> Vec<T>,
    ) -> Result<Walk<T>>
    where
        P: DeserializeOwned,
    {
        let mut walk = Walk { items: Vec::new(), has_more: false, pages: 0 };
        let mut request = self.rest(Method::GET, path).query(query);
        while walk.pages < paging.max_pages {
            // Conditional GETs: GitHub answers an unchanged page with a 304 that costs no quota.
            let fetched = http::fetch(request).await?;
            walk.pages += 1;
            let page: P = fetched.json()?;
            walk.items.extend(extract(page));
            if walk.items.len() >= paging.limit {
                walk.has_more = walk.items.len() > paging.limit || fetched.next_link.is_some();
                walk.items.truncate(paging.limit);
                break;
            }
            let Some(next) = fetched.next_link else {
                break;
            };
            if walk.pages >= paging.max_pages {
                // The page bound ends the walk with this link still named.
                walk.has_more = true;
                break;
            }
            request = self.request(Method::GET, self.same_origin(&next)?);
        }
        Ok(walk)
    }

    /// Pagination links must stay on the API host so the token never leaves it. Hosts compare
    /// parsed (case-insensitive), the path below the REST root by whole segments.
    pub(crate) fn same_origin<'a>(&self, url: &'a str) -> Result<&'a str> {
        let below_root = |link: &Url, root: &Url| {
            let root_path = root.path().trim_end_matches('/');
            link.origin() == root.origin()
                && link.path().strip_prefix(root_path).is_some_and(|rest| rest.starts_with('/'))
        };
        if let (Ok(link), Ok(root)) = (Url::parse(url), Url::parse(&self.roots.rest))
            && below_root(&link, &root)
        {
            return Ok(url);
        }
        Err(ProviderError::Decode(format!("pagination link {url} leaves {}", self.roots.rest)))
    }

    /// The cell that holds `owner`'s kind, shared by every load of this connection.
    pub(crate) fn owner_kind_cell(&self, owner: &str) -> Arc<tokio::sync::OnceCell<OwnerKind>> {
        let mut kinds = lock(&self.owner_kinds);
        Arc::clone(kinds.entry(owner.to_ascii_lowercase()).or_default())
    }

    pub(crate) fn remember_owner_kind(&self, owner: &str, kind: OwnerKind) {
        // A kind already known stays: an owner's kind does not change while the app runs.
        let _known = self.owner_kind_cell(owner).set(kind);
    }

    pub(crate) fn reach_cache(&self) -> &tokio::sync::Mutex<Option<(Instant, Reach)>> {
        &self.reach
    }

    /// The signed-in user's login, when an answer named it in this process.
    pub(crate) fn login(&self) -> Option<String> {
        lock(&self.login).clone()
    }

    pub(crate) fn remember_login(&self, login: &str) {
        *lock(&self.login) = Some(login.to_owned());
    }

    /// Whether the search `query`, whose learned page size is smaller than [`PER_PAGE`], tries a
    /// larger one now: [`PAGE_TRIAL_WAIT`] passed since it first had the learned size in this
    /// process (a size the engine kept from an earlier start counts from the first load), ran out
    /// of time or tried. A yes books the try.
    pub(crate) fn takes_page_trial(&self, query: &str) -> bool {
        let mut trials = lock(&self.page_trials);
        let now = Instant::now();
        let is_due = trials.get(query).is_some_and(|next| now >= *next);
        if is_due || !trials.contains_key(query) {
            trials.insert(query.to_owned(), now + PAGE_TRIAL_WAIT);
        }
        is_due
    }

    /// The search `query` ran out of time at a page size: no larger one for [`PAGE_TRIAL_WAIT`].
    pub(crate) fn note_page_timeout(&self, query: &str) {
        lock(&self.page_trials).insert(query.to_owned(), Instant::now() + PAGE_TRIAL_WAIT);
    }

    /// Makes every page size trial due, as if [`PAGE_TRIAL_WAIT`] had passed for each.
    #[cfg(test)]
    pub(crate) fn age_page_trials(&self) {
        let now = Instant::now();
        lock(&self.page_trials).values_mut().for_each(|next| *next = now);
    }

    /// Why the batch member `scope` is asked outside its group, while it is.
    pub(crate) fn alone(&self, scope: &str) -> Option<Alone> {
        lock(&self.alone).get(&scope.to_ascii_lowercase()).cloned()
    }

    /// The host refused the batch member `scope` alone with `error` ([`ALONE_TTL`]).
    pub(crate) fn keep_refused(&self, scope: &str, error: ProviderError) {
        let alone = Alone::Refused { until: Instant::now() + ALONE_TTL, error };
        lock(&self.alone).insert(scope.to_ascii_lowercase(), alone);
    }

    /// The batch member `scope` answered rows of another name alone.
    pub(crate) fn keep_renamed(&self, scope: &str) {
        lock(&self.alone).insert(scope.to_ascii_lowercase(), Alone::Renamed);
    }

    /// The batch member `scope` answered alone with its own rows: it goes back into its group.
    pub(crate) fn rejoin(&self, scope: &str) {
        lock(&self.alone).remove(&scope.to_ascii_lowercase());
    }

    /// Ends every refusal's time, as if [`ALONE_TTL`] had passed for each.
    #[cfg(test)]
    pub(crate) fn age_refusals(&self) {
        let now = Instant::now();
        for alone in lock(&self.alone).values_mut() {
            if let Alone::Refused { until, .. } = alone {
                *until = now;
            }
        }
    }

    pub(crate) fn cached_organization_login(&self, id: u64) -> Option<String> {
        lock(&self.organization_logins).get(&id).cloned()
    }

    pub(crate) fn remember_organization_login(&self, id: u64, login: &str) {
        lock(&self.organization_logins).insert(id, login.to_owned());
    }

    /// Keeps the checks a search listed with its rows; a full cache starts over.
    pub(crate) fn remember_statuses(&self, statuses: Vec<((String, u64), RowStatus)>) {
        let mut cache = lock(&self.listed_statuses);
        if cache.len() + statuses.len() > MAX_LISTED_STATUSES {
            cache.clear();
        }
        cache.extend(statuses);
    }

    /// Drops what a search listed for `rows`: a later listing without checks (REST) shows them, so
    /// their checks are asked for again instead of answered from an older search.
    pub(crate) fn forget_statuses<'a>(&self, rows: impl IntoIterator<Item = (&'a str, u64)>) {
        let mut cache = lock(&self.listed_statuses);
        for (repo, number) in rows {
            cache.remove(&(repo.to_owned(), number));
        }
    }

    /// The full-node unit `unit` answered with `rows`: the rows that left it lose their
    /// remembered status unless another full unit's latest answer lists them.
    pub(crate) fn settle_full_listing(&self, unit: &str, rows: HashSet<RowKey>) {
        let mut listings = lock(&self.full_listings);
        let left = listings.insert(unit.to_owned(), rows).unwrap_or_default();
        let mut cache = lock(&self.listed_statuses);
        for key in left {
            if !listings.values().any(|listed| listed.contains(&key)) {
                cache.remove(&key);
            }
        }
    }

    /// A listing without checks (a slim search node) names `rows`: each loses its remembered
    /// status unless a full unit's latest answer lists it too, whose status is then as current.
    /// Deterministic whichever of the two answered first.
    pub(crate) fn forget_unlisted_statuses(&self, rows: impl IntoIterator<Item = RowKey>) {
        let listings = lock(&self.full_listings);
        let mut cache = lock(&self.listed_statuses);
        for key in rows {
            if !listings.values().any(|listed| listed.contains(&key)) {
                cache.remove(&key);
            }
        }
    }

    /// The checks the latest listing of the pull request `number` of `repo` brought.
    pub(crate) fn listed_status(&self, repo: &str, number: u64) -> Option<RowStatus> {
        lock(&self.listed_statuses).get(&(repo.to_owned(), number)).cloned()
    }
}

/// A poisoned cache lock still holds valid entries: a panic elsewhere never turns the caches off.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A GitHub connection to `base_url` for the crate's unit tests.
#[cfg(test)]
pub(crate) fn test_connection(base_url: &str, token: Option<&str>) -> Connection {
    Connection {
        id: "gh".to_owned(),
        name: "GitHub".to_owned(),
        kind: review_core::ProviderKind::GitHub,
        base_url: base_url.to_owned(),
        organizations: Vec::new(),
        token: token.map(str::to_owned),
    }
}

/// Number of pages needed for `limit` items at [`PER_PAGE`].
pub(crate) fn pages_for(limit: usize) -> usize {
    limit.div_ceil(PER_PAGE).max(1)
}

/// `per_page` query value for a listing that wants `limit` items.
pub(crate) fn per_page(limit: usize) -> String {
    limit.clamp(1, PER_PAGE).to_string()
}

#[cfg(test)]
mod tests {
    use super::{ApiRoots, GitHubClient, pages_for, per_page, test_connection};

    fn client(base_url: &str) -> GitHubClient {
        GitHubClient::new(test_connection(base_url, None), reqwest::Client::new())
    }

    /// GitHub writes its page links with the host in lowercase, whatever case the user typed.
    #[test]
    fn page_links_follow_on_the_api_host_in_any_case() {
        let enterprise = client("https://GHE.Example.com");
        let next = "https://ghe.example.com/api/v3/repos/o/r/pulls?page=2";
        assert_eq!(enterprise.same_origin(next).ok(), Some(next));
        for elsewhere in [
            "https://ghe.example.com.evil.test/api/v3/repos/o/r/pulls?page=2",
            "https://ghe.example.com/api/v3evil/x",
            "http://ghe.example.com/api/v3/x",
        ] {
            assert!(enterprise.same_origin(elsewhere).is_err(), "{elsewhere}");
        }
        let public = client("https://github.com");
        assert!(public.same_origin("https://api.github.com/repositories/1/pulls?page=2").is_ok());
        assert!(public.same_origin("https://api.github.com.evil.test/x").is_err());
    }

    #[test]
    fn public_github_uses_api_host() {
        let roots = ApiRoots::for_base_url("https://github.com/");
        assert_eq!(roots.rest, "https://api.github.com");
        assert_eq!(roots.graphql, "https://api.github.com/graphql");
        assert_eq!(ApiRoots::for_base_url("https://GitHub.com").rest, "https://api.github.com");
    }

    #[test]
    fn enterprise_uses_api_v3_and_api_graphql() {
        let roots = ApiRoots::for_base_url("https://git.example.com");
        assert_eq!(roots.rest, "https://git.example.com/api/v3");
        assert_eq!(roots.graphql, "https://git.example.com/api/graphql");
    }

    #[test]
    fn page_math() {
        assert_eq!(pages_for(0), 1);
        assert_eq!(pages_for(100), 1);
        assert_eq!(pages_for(101), 2);
        assert_eq!(per_page(0), "1");
        assert_eq!(per_page(30), "30");
        assert_eq!(per_page(500), "100");
    }
}
