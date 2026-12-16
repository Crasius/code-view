//! Request building and what one connection keeps in memory.
//!
//! - The API root is `{base}/api/v3` below the web root the user configured, a path prefix
//!   included (`https://host/gitbucket` → `https://host/gitbucket/api/v3`): GitBucket mounts its
//!   API inside its own context path.
//! - Auth is `Authorization: token <personal access token>`, which GitBucket's
//!   `ApiAuthenticationFilter` reads on `/api/*` only.
//! - Listings page by `page` (1-based) at a fixed 25 rows (`PullRequestLimit`), with no
//!   `per_page`, no `Link` header and no total: a walk ends at the first short page ([`Pages`]).
//! - An unknown pull request answers 200 with an empty body; [`GitBucketClient::get_found`] turns
//!   that into a 404, so a missing pull request reads as missing everywhere.
//! - Kept in memory, never saved: the signed-in user once `GET /user` answered (the login builds
//!   the git header and the role filters), and the head commit of every pull request a listing or
//!   a detail named, by repository and number, so a list row's checks cost one request
//!   ([`HEADS_LIMIT`] entries at most; idle it holds the heads of the rows listed last), the
//!   web session ([`WebSession`], one cookie), the accounts web pages name by login only
//!   ([`PEOPLE_LIMIT`] at most; idle those of the pull requests read last), and the Markdown of the
//!   user's own line comments, which GitBucket's pages show only rendered ([`SOURCES_LIMIT`] at
//!   most, by comment and its rendering; idle those of the pull requests read last). Each map is
//!   emptied when full.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use reqwest::header::{ACCEPT, AUTHORIZATION};
use reqwest::{Client, Method, RequestBuilder};
use review_core::{Connection, ProviderError, Result, UserIdentity, http};
use serde::de::DeserializeOwned;

use crate::dto::UserDto;
use crate::mapping;
use crate::web::session::WebSession;

/// GitBucket's fixed page size of every paged listing (`PullRequestService.PullRequestLimit`).
pub(crate) const PAGE_SIZE: usize = 25;

/// Head commits kept at most: our own number. The map is emptied when it is full, so it never
/// grows past it; a row whose head is not kept costs one more request.
pub(crate) const HEADS_LIMIT: usize = 5_000;

/// Accounts kept by login at most: our own number.
pub(crate) const PEOPLE_LIMIT: usize = 1_000;

/// Own line comments' Markdown kept at most: our own number.
pub(crate) const SOURCES_LIMIT: usize = 1_000;

/// What a walk over numbered pages read.
pub(crate) struct Pages<T> {
    pub items: Vec<T>,
    /// The walk stopped at its page bound on a full page: the host may have more.
    pub has_more: bool,
}

pub(crate) struct GitBucketClient {
    http: Client,
    connection: Connection,
    api_root: String,
    user: Mutex<Option<UserIdentity>>,
    heads: Mutex<HashMap<(String, u64), String>>,
    session: WebSession,
    people: Mutex<HashMap<String, UserIdentity>>,
    /// Comment id to its body as the page shows it written as Markdown, and its own Markdown.
    sources: Mutex<HashMap<u64, (String, String)>>,
}

impl GitBucketClient {
    pub(crate) fn new(connection: Connection, http: Client) -> Self {
        let api_root = format!("{}/api/v3", connection.base_url());
        Self {
            http,
            connection,
            api_root,
            user: Mutex::new(None),
            heads: Mutex::new(HashMap::new()),
            session: WebSession::default(),
            people: Mutex::new(HashMap::new()),
            sources: Mutex::new(HashMap::new()),
        }
    }

    pub(crate) fn connection(&self) -> &Connection {
        &self.connection
    }

    /// The web root without a trailing slash.
    pub(crate) fn web_root(&self) -> &str {
        self.connection.base_url()
    }

    /// The web session for images only a signed-in browser may see.
    pub(crate) fn session(&self) -> &WebSession {
        &self.session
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

    /// A request to `path` (starting with `/`) below the API root, with the token when set.
    pub(crate) fn rest(&self, method: Method, path: &str) -> RequestBuilder {
        let builder = self
            .http
            .request(method, format!("{}{path}", self.api_root))
            .header(ACCEPT, "application/json");
        match self.connection.token() {
            Some(token) => builder.header(AUTHORIZATION, format!("token {token}")),
            None => builder,
        }
    }

    pub(crate) async fn get_json<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        http::json(self.rest(Method::GET, path)).await
    }

    /// `GET path`, where GitBucket answers a resource it does not know with 200 and an empty
    /// body (an unknown pull request): that answer is a 404 naming `what`.
    pub(crate) async fn get_found<T: DeserializeOwned>(&self, path: &str, what: &str) -> Result<T> {
        let fetched = http::fetch(self.rest(Method::GET, path)).await?;
        if fetched.bytes.iter().all(u8::is_ascii_whitespace) {
            return Err(ProviderError::Status {
                status: 404,
                path: path.to_owned(),
                body: format!("{what} was not found."),
            });
        }
        fetched.json()
    }

    /// Up to `max_pages` pages of 25 of `path` with `query`, until a short page.
    pub(crate) async fn pages<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, String)],
        max_pages: usize,
    ) -> Result<Pages<T>> {
        let mut items = Vec::new();
        for page in 1..=max_pages {
            let request =
                self.rest(Method::GET, path).query(query).query(&[("page", page.to_string())]);
            let rows: Vec<T> = http::json(request).await?;
            let is_last = rows.len() < PAGE_SIZE;
            items.extend(rows);
            if is_last {
                return Ok(Pages { items, has_more: false });
            }
        }
        Ok(Pages { items, has_more: max_pages > 0 })
    }

    /// The signed-in user: from memory once `GET /user` answered in this process, else asked.
    pub(crate) async fn me(&self) -> Result<UserIdentity> {
        self.require_token("Reading your account")?;
        if let Some(user) = lock(&self.user).clone() {
            return Ok(user);
        }
        let dto: UserDto = self.get_json("/user").await?;
        let user = mapping::user(dto);
        *lock(&self.user) = Some(user.clone());
        Ok(user)
    }

    /// The account `user_name` and `password` sign in as: `GET /user` with Basic auth, which
    /// GitBucket's API checks like its sign-in form (an LDAP login answers with the account's own
    /// name). A refused password is a 401 `Bad credentials`, as for an unknown user.
    pub(crate) async fn user_with_password(
        &self,
        user_name: &str,
        password: &str,
    ) -> Result<UserIdentity> {
        let request = self
            .http
            .get(format!("{}/user", self.api_root))
            .header(ACCEPT, "application/json")
            .basic_auth(user_name, Some(password));
        let dto: UserDto = http::json(request).await?;
        Ok(mapping::user(dto))
    }

    /// The signed-in user's login ([`Self::me`]).
    pub(crate) async fn login(&self) -> Result<String> {
        self.me().await?.login.ok_or_else(|| ProviderError::Decode("the user has no login".into()))
    }

    /// The login, when an answer named it in this process.
    pub(crate) fn known_login(&self) -> Option<String> {
        lock(&self.user).as_ref().and_then(|user| user.login.clone())
    }

    /// Keeps the head commit a listing or a detail named for pull request `number` of `repo`.
    pub(crate) fn remember_head(&self, repo: &str, number: u64, sha: &str) {
        let mut heads = lock(&self.heads);
        if heads.len() >= HEADS_LIMIT {
            heads.clear();
        }
        heads.insert((repo.to_ascii_lowercase(), number), sha.to_owned());
    }

    pub(crate) fn head(&self, repo: &str, number: u64) -> Option<String> {
        lock(&self.heads).get(&(repo.to_ascii_lowercase(), number)).cloned()
    }

    /// The account `login` a web page names: the signed-in user, one kept, or `GET /users/{login}`.
    /// One the API does not name (a deleted account) is its login without an id.
    pub(crate) async fn person(&self, login: &str) -> UserIdentity {
        let key = login.to_lowercase();
        if let Some(known) = lock(&self.people).get(&key) {
            return known.clone();
        }
        let is_me = self.known_login().is_some_and(|me| me.eq_ignore_ascii_case(login));
        let found = if is_me {
            self.me().await.ok()
        } else {
            let path = format!("/users/{}", urlencoding::encode(login));
            self.get_json::<UserDto>(&path).await.ok().map(mapping::user)
        };
        let Some(person) = found else {
            return UserIdentity {
                id: String::new(),
                display_name: login.to_owned(),
                login: Some(login.to_owned()),
                avatar_url: None,
            };
        };
        let mut people = lock(&self.people);
        if people.len() >= PEOPLE_LIMIT {
            people.clear();
        }
        people.insert(key, person.clone());
        person
    }

    /// The Markdown of comment `id` when it was kept while its page showed it as `shown`.
    pub(crate) fn source(&self, id: u64, shown: &str) -> Option<String> {
        lock(&self.sources)
            .get(&id)
            .filter(|(known, _)| known == shown)
            .map(|(_, source)| source.clone())
    }

    /// Keeps the Markdown `source` of comment `id`, which its page shows as `shown`.
    pub(crate) fn keep_source(&self, id: u64, shown: String, source: String) {
        let mut sources = lock(&self.sources);
        if sources.len() >= SOURCES_LIMIT {
            sources.clear();
        }
        sources.insert(id, (shown, source));
    }
}

/// A poisoned lock still holds valid entries: a panic elsewhere never turns the memory off.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
