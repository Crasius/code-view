//! Request building, paging, error bodies and what one connection keeps in memory.
//!
//! - The API root is `https://api.bitbucket.org/2.0` for the connection base `https://bitbucket.org`
//!   (<https://developer.atlassian.com/cloud/bitbucket/rest/intro/>). Any other base is a test's
//!   mock host and gets `{base}/2.0`: the test seam, since Bitbucket Cloud has no other host.
//! - Auth is `Authorization: Bearer <API token>`, which a user's API token takes without the
//!   account's email (documented: "Using Bearer authentication",
//!   <https://support.atlassian.com/bitbucket-cloud/docs/using-api-tokens/>).
//! - Lists page by the `next` link in the body, an opaque absolute address ("Use this link to
//!   navigate the result set and refrain from constructing your own URLs", INTRO, Pagination); a
//!   page without `next` is the last. The token goes along only while `next` stays on the API
//!   root's origin, so a link to another host never carries it.
//! - Errors come as `{"type":"error","error":{"message","detail"}}` (INTRO, Standard error
//!   responses); [`readable`] lifts `message` (and a text `detail`) to the top-level `message` the
//!   app shows, keeping the original `error` beside it for `setup.rs`.
//! - Kept in memory, never saved: the signed-in user once `GET /user` answered (its uuid filters
//!   the role lists and the votes), and the head commit and source branch of every pull request a
//!   listing or a detail named ([`HEADS_LIMIT`] at most, emptied when full; idle it holds the heads of the rows listed
//!   last), so a list row's checks need no detail first.

// RS-DONT-04: reads the host's answers, so indexing is checked here.
#![warn(clippy::string_slice, clippy::indexing_slicing)]

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use reqwest::header::{ACCEPT, AUTHORIZATION};
use reqwest::{Client, Method, RequestBuilder, Response, Url};
use review_core::{Connection, ProviderError, Result, UserIdentity, http};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::dto::{AccountDto, Page};
use crate::mapping;

/// Bitbucket Cloud's web host, the only base the real API root belongs to.
pub(crate) const CLOUD_WEB: &str = "https://bitbucket.org";
/// Bitbucket Cloud's API root (INTRO).
const CLOUD_API: &str = "https://api.bitbucket.org/2.0";

/// Head commits kept at most: our own number.
pub(crate) const HEADS_LIMIT: usize = 5_000;

/// What a walk over `next` links read.
pub(crate) struct Pages<T> {
    pub items: Vec<T>,
    /// The walk stopped at its bound while the host named a further page.
    pub has_more: bool,
}

pub(crate) struct BitbucketClient {
    http: Client,
    connection: Connection,
    api_root: String,
    api_origin: Option<Url>,
    /// The signed-in user and its uuid (`mapping::user` names it by its account id).
    user: Mutex<Option<(UserIdentity, String)>>,
    heads: Mutex<HashMap<(String, u64), Head>>,
}

impl BitbucketClient {
    pub(crate) fn new(connection: Connection, http: Client) -> Self {
        let base = connection.base_url();
        let api_root = if base.eq_ignore_ascii_case(CLOUD_WEB) {
            CLOUD_API.to_owned()
        } else {
            format!("{base}/2.0")
        };
        let api_origin = Url::parse(&api_root).ok();
        Self {
            http,
            connection,
            api_root,
            api_origin,
            user: Mutex::new(None),
            heads: Mutex::new(HashMap::new()),
        }
    }

    pub(crate) fn connection(&self) -> &Connection {
        &self.connection
    }

    /// The web root without a trailing slash: `https://bitbucket.org`, or a test's mock host.
    pub(crate) fn web_root(&self) -> &str {
        self.connection.base_url()
    }

    /// The API root without a trailing slash.
    pub(crate) fn api_root(&self) -> &str {
        &self.api_root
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

    /// The workspaces the connection chose; empty for "every workspace the token reaches".
    pub(crate) fn chosen_workspaces(&self) -> Vec<String> {
        let chosen = self.connection.organizations.iter().map(|workspace| workspace.trim());
        chosen.filter(|workspace| !workspace.is_empty()).map(str::to_owned).collect()
    }

    /// A request to `path` (starting with `/`) below the API root, with the token when set.
    pub(crate) fn request(&self, method: Method, path: &str) -> RequestBuilder {
        self.authorized(self.http.request(method, format!("{}{path}", self.api_root)))
    }

    /// A `GET` of a file the API serves as bytes (a step log), with the token. bitbucket.org answers
    /// such a request that accepts only JSON with 406 (seen live, 2026-12-18).
    pub(crate) fn get_bytes(&self, path: &str) -> RequestBuilder {
        let builder = self.http.get(format!("{}{path}", self.api_root));
        self.with_token(builder.header(ACCEPT, "application/octet-stream"))
    }

    /// A `GET` of an address the host named (a `next` page, a task to poll): with the token only
    /// on the API root's origin.
    fn follow(&self, url: &str) -> Result<RequestBuilder> {
        let parsed = Url::parse(url)
            .map_err(|error| ProviderError::Decode(format!("'{url}' is no address: {error}")))?;
        let builder = self.http.get(parsed.clone()).header(ACCEPT, "application/json");
        let is_own = self.api_origin.as_ref().is_some_and(|api| api.origin() == parsed.origin());
        Ok(if is_own { self.with_token(builder) } else { builder })
    }

    fn authorized(&self, builder: RequestBuilder) -> RequestBuilder {
        self.with_token(builder.header(ACCEPT, "application/json"))
    }

    fn with_token(&self, builder: RequestBuilder) -> RequestBuilder {
        match self.connection.token() {
            Some(token) => builder.header(AUTHORIZATION, format!("Bearer {token}")),
            None => builder,
        }
    }

    /// Sends `request` and decodes its JSON body.
    pub(crate) async fn json<T: DeserializeOwned>(&self, request: RequestBuilder) -> Result<T> {
        http::json(request).await.map_err(readable)
    }

    /// Sends `request`, discarding the body.
    pub(crate) async fn unit(&self, request: RequestBuilder) -> Result<()> {
        http::unit(request).await.map_err(readable)
    }

    /// Sends `request` and hands over the answer with its body unread (logs, a merge's 202).
    pub(crate) async fn send(&self, request: RequestBuilder) -> Result<Response> {
        http::send(request).await.map_err(readable)
    }

    pub(crate) async fn get_json<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<T> {
        self.json(self.request(Method::GET, path).query(query)).await
    }

    /// A `GET` of an address the host named ([`Self::follow`]).
    pub(crate) async fn get_named<T: DeserializeOwned>(&self, url: &str) -> Result<T> {
        self.json(self.follow(url)?).await
    }

    /// The items of `path` with `query`, following `next` until `limit` items or the last page.
    pub(crate) async fn pages<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, String)],
        limit: usize,
    ) -> Result<Pages<T>> {
        let first: Page<T> = self.get_json(path, query).await?;
        self.walk(first, limit).await
    }

    /// The items of `first` and the pages after it, until `limit` items or the last page.
    pub(crate) async fn walk<T: DeserializeOwned>(
        &self,
        first: Page<T>,
        limit: usize,
    ) -> Result<Pages<T>> {
        let mut items = first.values;
        let mut next = first.next;
        while items.len() < limit
            && let Some(url) = next.take()
        {
            let page: Page<T> = self.get_named(&url).await?;
            items.extend(page.values);
            next = page.next;
        }
        let has_more = next.is_some() || items.len() > limit;
        items.truncate(limit);
        Ok(Pages { items, has_more })
    }

    /// The signed-in user: from memory once `GET /user` answered in this process, else asked.
    pub(crate) async fn me(&self) -> Result<UserIdentity> {
        Ok(self.account().await?.0)
    }

    /// The signed-in user's uuid ([`Self::me`]), braces included, as BBQL and the paths take it.
    pub(crate) async fn my_uuid(&self) -> Result<String> {
        let uuid = self.account().await?.1;
        if uuid.is_empty() {
            return Err(ProviderError::Decode("the account has no uuid".to_owned()));
        }
        Ok(uuid)
    }

    async fn account(&self) -> Result<(UserIdentity, String)> {
        self.require_token("Reading your account")?;
        if let Some(account) = lock(&self.user).clone() {
            return Ok(account);
        }
        let dto: AccountDto = self.get_json("/user", &[]).await?;
        let uuid = dto.uuid.clone().unwrap_or_default();
        let account = (mapping::user(dto), uuid);
        *lock(&self.user) = Some(account.clone());
        Ok(account)
    }

    /// Keeps the head a listing or a detail named for pull request `number` of `repo`.
    pub(crate) fn remember_head(&self, repo: &str, number: u64, head: Head) {
        if head.sha.is_empty() {
            return;
        }
        let mut heads = lock(&self.heads);
        if heads.len() >= HEADS_LIMIT {
            heads.clear();
        }
        heads.insert((repo.to_ascii_lowercase(), number), head);
    }

    pub(crate) fn head(&self, repo: &str, number: u64) -> Option<Head> {
        lock(&self.heads).get(&(repo.to_ascii_lowercase(), number)).cloned()
    }
}

/// A pull request's head: its commit as Bitbucket names it (often the short 12-character id) and
/// its source branch, which finds the commit's pipelines (`pipelines::of_head`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Head {
    pub sha: String,
    pub branch: String,
}

/// A repository key `{workspace}/{repo_slug}` split, with its API paths.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RepoKey<'a> {
    pub workspace: &'a str,
    pub slug: &'a str,
}

impl<'a> RepoKey<'a> {
    pub(crate) fn parse(key: &'a str) -> Result<Self> {
        match key.split_once('/') {
            Some((workspace, slug))
                if !workspace.is_empty() && !slug.is_empty() && !slug.contains('/') =>
            {
                Ok(Self { workspace, slug })
            }
            _ => Err(ProviderError::Local(format!(
                "'{key}' is not a Bitbucket repository (workspace/repository)."
            ))),
        }
    }

    /// `/repositories/{workspace}/{repo_slug}`.
    pub(crate) fn path(&self) -> String {
        format!("/repositories/{}/{}", encode(self.workspace), encode(self.slug))
    }

    /// `/repositories/{workspace}/{repo_slug}/pullrequests/{number}`.
    pub(crate) fn pull_path(&self, number: u64) -> String {
        format!("{}/pullrequests/{number}", self.path())
    }
}

/// One path segment, percent-encoded (uuids carry braces, branches slashes).
pub(crate) fn encode(segment: &str) -> String {
    urlencoding::encode(segment).into_owned()
}

/// A text for BBQL's double-quoted string: `"` and `\` escaped (INTRO, Filtering).
pub(crate) fn bbql_string(text: &str) -> String {
    let escaped = text.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

/// `error` with a Bitbucket error body made readable (module doc); any other error unchanged.
pub(crate) fn readable(error: ProviderError) -> ProviderError {
    #[derive(Deserialize)]
    struct Envelope {
        error: Value,
    }
    let ProviderError::Status { status, path, body } = error else {
        return error;
    };
    let Ok(Envelope { error: inner }) = serde_json::from_str::<Envelope>(&body) else {
        return ProviderError::Status { status, path, body };
    };
    let message = inner.get("message").and_then(Value::as_str).unwrap_or_default().trim();
    let detail = inner.get("detail").and_then(Value::as_str).map(str::trim);
    let text = match detail.filter(|detail| !detail.is_empty() && *detail != message) {
        Some(detail) if !message.is_empty() => format!("{message}: {detail}"),
        Some(detail) => detail.to_owned(),
        None => message.to_owned(),
    };
    if text.is_empty() {
        return ProviderError::Status { status, path, body };
    }
    let body = json!({ "message": text, "error": inner }).to_string();
    ProviderError::Status { status, path, body }
}

/// A poisoned lock still holds valid entries: a panic elsewhere never turns the memory off.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bitbucket_error_body_reads_as_its_message() {
        let error = ProviderError::Status {
            status: 400,
            path: "/x".into(),
            body: r#"{"type":"error","error":{"message":"Bad request","detail":"You must specify a valid source branch."}}"#.into(),
        };
        assert_eq!(
            readable(error).to_string(),
            "Bad request: You must specify a valid source branch. (400 from /x)"
        );
        let plain = ProviderError::Status { status: 502, path: "/x".into(), body: "down".into() };
        assert_eq!(readable(plain).to_string(), "down (502 from /x)");
    }

    #[test]
    fn repository_keys_name_a_workspace_and_a_slug() {
        let key = RepoKey::parse("acme/app").unwrap();
        assert_eq!(key.pull_path(7), "/repositories/acme/app/pullrequests/7");
        for bad in ["acme", "/app", "acme/", "acme/app/x"] {
            assert!(RepoKey::parse(bad).is_err(), "{bad}");
        }
        assert_eq!(bbql_string(r#"a "b" \c"#), r#""a \"b\" \\c""#);
    }
}
