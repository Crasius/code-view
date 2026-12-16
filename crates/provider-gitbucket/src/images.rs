//! Images in descriptions, comments and rendered files, by what GitBucket serves them for (measured
//! on 4.48.0, a private repository, then a server without anonymous access):
//!
//! - Repository files by web address (`{base}/{o}/{r}/raw/{ref}/{path}`, and `/blob/…?raw=true`,
//!   which GitBucket's own Markdown writes for relative images): the web routes read a browser
//!   session only, never the token. With a token they load through
//!   `GET /api/v3/repos/{o}/{r}/raw/{ref}/{path}`, which takes the token and splits ref and path
//!   itself (a branch with slashes too); an API 404 falls back to the web address.
//! - Attachments (`{base}/{o}/{r}/_attached/{id}`) and avatars (`{base}/{login}/_avatar`): served
//!   by web routes only, and no API serves them (attachments live outside git). Anyone sees them
//!   where the repository is public and the server allows anonymous access; otherwise only a
//!   signed-in browser session does (401, an empty `text/html` body, for no session, the token,
//!   Basic auth or an expired session alike). GitBucket's editor writes an attachment as
//!   `{configured base URL}/{o}/{r}/_attached/{id}`, the id without its extension (with it, 404).
//!   The configured base URL may differ from the connection's (another host name for the same
//!   server), so an attachment of this pull request's repository on another origin is asked from
//!   the connection's web root under the same path.
//!
//! So an own web address is asked with the current session's cookie, or without one; when
//! GitBucket refuses it, the provider signs in with the connection's password ([`session`]) and
//! asks once more. Without a password, or with one GitBucket refused, the image comes back as
//! [`Body::NeedsPassword`]. The token goes to the API root only, the cookie only to the web root
//! and only on the first request (never across a redirect), and both only where credentials may
//! travel ([`image::may_carry_credentials`]: https, or this computer). A server reached over
//! plain http on another machine gets its images asked anonymously; a private one says why.
//!
//! [`session`]: crate::web::session

// RS-DONT-04: parses image addresses from the host's texts, so indexing is checked here.
#![warn(clippy::string_slice, clippy::indexing_slicing)]

use reqwest::header::{AUTHORIZATION, COOKIE};
use reqwest::{RequestBuilder, Url};
use review_core::http::image::{self, Authorize, Body, Validators};
use review_core::{ProviderError, Result};

use crate::client::GitBucketClient;
use crate::web::session::{Cookie, Session, refused_problem};

/// Why a private image of a server reached over plain http does not load.
const PLAIN_HTTP: &str = "GitBucket shows this image to signed-in browsers only, and Code View \
                          sends the token and password for images over https only";

/// The connection's credentials for one image request.
struct OwnHost<'a> {
    /// The web root with a trailing slash; the API root is `{web}api/v3/`.
    web: &'a Url,
    token: Option<&'a str>,
    /// The session cookie and the one address it goes to.
    cookie: Option<(&'a str, &'a Url)>,
}

impl OwnHost<'_> {
    fn is_api(&self, url: &Url) -> bool {
        url.path().starts_with(&format!("{}api/v3/", self.web.path()))
    }
}

impl Authorize for OwnHost<'_> {
    fn is_own(&self, url: &Url) -> bool {
        image::is_same_origin(url, self.web)
    }

    fn authorize(&self, url: &Url, request: RequestBuilder) -> RequestBuilder {
        if !self.is_own(url) || !url.path().starts_with(self.web.path()) {
            return request;
        }
        if self.is_api(url) {
            return match self.token {
                Some(token) => request.header(AUTHORIZATION, format!("token {token}")),
                None => request,
            };
        }
        match self.cookie {
            Some((cookie, target)) if url == target => request.header(COOKIE, cookie),
            _ => request,
        }
    }
}

pub(crate) async fn fetch(
    client: &GitBucketClient,
    repo: &str,
    url: &str,
    limit: u64,
    known: &Validators,
) -> Result<Body> {
    let accept = image::IMAGE_ACCEPT;
    let web = Url::parse(&format!("{}/", client.web_root()))
        .map_err(|error| ProviderError::Local(format!("The connection's address: {error}")))?;
    let asked = Url::parse(url).map_err(|error| {
        ProviderError::Local(format!("'{url}' is not a valid address: {error}"))
    })?;
    let url = rebased_attachment(&web, repo, &asked).unwrap_or(asked);
    let own = OwnHost { web: &web, token: None, cookie: None };
    if !own.is_own(&url) {
        return image::fetch(url.as_str(), accept, limit, known, &own).await;
    }
    if !image::may_carry_credentials(&url) {
        let body = image::fetch(url.as_str(), accept, limit, known, &own).await?;
        return match body {
            Body::Private => Err(ProviderError::Unsupported(PLAIN_HTTP.to_owned())),
            other => Ok(other),
        };
    }
    let token = client.connection().token();
    if token.is_some()
        && let Some(api) = raw_api_url(&web, &url)
    {
        let auth = OwnHost { web: &web, token, cookie: None };
        match image::fetch(&api, accept, limit, known, &auth).await {
            Err(ProviderError::Status { status: 404, .. }) => {}
            other => return other,
        }
    }
    let current = client.session().current().await;
    let first = with_cookie(&web, &url, current.as_ref(), limit, known).await?;
    if !matches!(first, Body::Private) || token.is_none() {
        return Ok(first);
    }
    match client.session().renew(client, current.as_ref()).await? {
        Session::SignedIn(cookie) => with_cookie(&web, &url, Some(&cookie), limit, known).await,
        Session::NoPassword => Ok(Body::NeedsPassword { refused: None }),
        Session::Refused { offers_single_sign_on } => {
            let problem = refused_problem(client.web_root(), offers_single_sign_on);
            Ok(Body::NeedsPassword { refused: Some(Box::new(problem)) })
        }
    }
}

/// `url` on the web root, asked with `cookie` when there is one.
async fn with_cookie(
    web: &Url,
    url: &Url,
    cookie: Option<&Cookie>,
    limit: u64,
    known: &Validators,
) -> Result<Body> {
    let cookie = cookie.map(|cookie| (cookie.header.as_str(), url));
    let auth = OwnHost { web, token: None, cookie };
    image::fetch(url.as_str(), image::IMAGE_ACCEPT, limit, known, &auth).await
}

/// The path segments of `url` below the web root `web`; `None` on another origin or path.
fn segments_below<'a>(web: &Url, url: &'a Url) -> Option<Vec<&'a str>> {
    if !image::is_same_origin(url, web) {
        return None;
    }
    let path = url.path().strip_prefix(web.path())?;
    Some(path.split('/').filter(|segment| !segment.is_empty()).collect())
}

/// The API address of a repository file's web address (`/{o}/{r}/raw|blob/{ref}/{path}`); `None`
/// for any other address.
fn raw_api_url(web: &Url, url: &Url) -> Option<String> {
    let segments = segments_below(web, url)?;
    let [owner, repository, "raw" | "blob", rest @ ..] = segments.as_slice() else {
        return None;
    };
    if rest.len() < 2 {
        return None;
    }
    Some(format!("{web}api/v3/repos/{owner}/{repository}/raw/{}", rest.join("/")))
}

/// An attachment of `repo` written with another base URL than the connection's (module doc), as
/// the same path below the connection's web root; `None` for anything else.
fn rebased_attachment(web: &Url, repo: &str, url: &Url) -> Option<Url> {
    if image::is_same_origin(url, web) {
        return None;
    }
    let segments: Vec<&str> = url.path().split('/').filter(|part| !part.is_empty()).collect();
    let [.., owner, repository, "_attached", id] = segments.as_slice() else {
        return None;
    };
    let named = format!("{owner}/{repository}");
    if !named.eq_ignore_ascii_case(repo) || id.contains('.') {
        return None;
    }
    web.join(&format!("{owner}/{repository}/_attached/{id}")).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    #[test]
    fn repository_files_read_through_the_api() {
        let web = url("https://git.example.com/gitbucket/");
        assert_eq!(
            raw_api_url(&web, &url("https://git.example.com/gitbucket/o/r/raw/main/docs/a.png"))
                .as_deref(),
            Some("https://git.example.com/gitbucket/api/v3/repos/o/r/raw/main/docs/a.png")
        );
        assert_eq!(
            raw_api_url(
                &web,
                &url("https://git.example.com/gitbucket/o/r/blob/feature/x/a%20b.png?raw=true")
            )
            .as_deref(),
            Some("https://git.example.com/gitbucket/api/v3/repos/o/r/raw/feature/x/a%20b.png"),
            "GitBucket splits a ref with slashes itself; the query is dropped"
        );
        for other in [
            "https://git.example.com/gitbucket/o/r/_attached/179741190734233a55d3pUq",
            "https://git.example.com/gitbucket/o/r/raw/main",
            "https://git.example.com/o/r/raw/main/a.png",
            "https://cdn.example.com/gitbucket/o/r/raw/main/a.png",
        ] {
            assert_eq!(raw_api_url(&web, &url(other)), None, "{other}");
        }
    }

    #[test]
    fn an_attachment_on_the_servers_own_base_url_moves_to_the_connections() {
        let web = url("http://10.0.0.5:8080/");
        let written = url("https://git.example.com/o/r/_attached/179741190734233a55d3pUq");
        assert_eq!(
            rebased_attachment(&web, "O/R", &written).map(String::from).as_deref(),
            Some("http://10.0.0.5:8080/o/r/_attached/179741190734233a55d3pUq")
        );
        assert_eq!(rebased_attachment(&web, "o/other", &written), None, "another repository");
        let own = url("http://10.0.0.5:8080/o/r/_attached/1797");
        assert_eq!(rebased_attachment(&web, "o/r", &own), None, "already on the connection");
        let file = url("https://cdn.example.com/o/r/_attached/a.png");
        assert_eq!(rebased_attachment(&web, "o/r", &file), None, "GitBucket's ids have no dot");
    }
}
