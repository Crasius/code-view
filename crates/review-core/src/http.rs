//! Shared HTTP plumbing. One pooled [`reqwest::Client`] serves every connection;
//! auth headers go on each request, never on the client.
//!
//! Every request goes through the per-host `budget`: at most six requests (`MAX_IN_FLIGHT` in
//! `budget/gate/state.rs`) wait for an answer per host and API kind (REST, GraphQL), taken in the order
//! of their [`Class`] ([`in_class`]); a 429 (or GitHub's rate-limit 403, or a spent quota) pauses
//! that host's REST or GraphQL requests until its `Retry-After` / reset time and the request is
//! retried once; "Retry now" sends one [`probe`]; and the [`traffic`] counters record it per
//! connection. GETs read through [`fetch`] additionally share identical in-flight requests
//! and revalidate with `If-None-Match` when the host sent an `ETag` before; a write that finished
//! since an in-flight GET started ends its sharing (see `cache`). A write is any request but a GET
//! and a GraphQL query, which GraphQL sends as a POST too ([`is_write`]).
//!
//! A request that carries credentials (a token, a session cookie) is refused before it is sent
//! where they may not travel ([`image::may_carry_credentials`]: https, or plain http on this
//! computer), and no redirect leads to such an address: a token over plain http is readable on
//! every network between.

// RS-DONT-04: headers and bodies come from the hosts; reading them (here and in every submodule)
// never indexes.
#![warn(clippy::string_slice, clippy::indexing_slicing)]

pub(crate) mod budget;
mod cache;
pub mod image;
pub mod traffic;

use std::time::Duration;

use bytes::Bytes;
use reqwest::header::HeaderMap;
use reqwest::{Client, ClientBuilder, Method, Request, RequestBuilder, Response, Url, redirect};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use tokio::io::{AsyncWrite, AsyncWriteExt};

use crate::error::{ProviderError, Result};

pub use budget::{
    Api, Class, Pause, ProbeState, QuotaReading, RateLimitNotice, in_class, pause_of, probe, quota,
    rate_limits, report_limit, resume, without_waiting,
};
/// The gate's slots, for tests that wait on it, and its aging, for tests that switch it off.
#[cfg(any(test, feature = "test-support"))]
pub use budget::{Slots, set_aging, slots, slots_when};
pub use cache::{cached_bytes, write_epoch};
pub use traffic::{ConnectionTraffic, for_connection};

const USER_AGENT: &str = concat!("CodeView/", env!("CARGO_PKG_VERSION"));
/// reqwest's own default, kept with the policy that replaces it.
const MAX_REDIRECTS: usize = 10;
/// Why a request or a redirect to plain http on another machine was not sent.
const PLAIN_HTTP_REFUSED: &str =
    "Code View sends tokens over https only, or to this computer, never over plain http.";
/// The headers that carry a connection's credentials: tokens (`Authorization`, GitLab's
/// `PRIVATE-TOKEN`) and session cookies.
const CREDENTIAL_HEADERS: [&str; 3] = ["authorization", "private-token", "cookie"];

/// Builds the process-wide API client: gzip, HTTP/2, pooled keep-alive, sane timeouts.
pub fn build_client() -> Client {
    client_builder().build().expect("TLS backend must initialize")
}

/// The settings of [`build_client`], for a caller that adds its own (tests: a resolver that
/// keeps them off the real network).
pub fn client_builder() -> ClientBuilder {
    Client::builder()
        .redirect(redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= MAX_REDIRECTS {
                attempt.error("too many redirects")
            } else if image::may_carry_credentials(attempt.url()) {
                attempt.follow()
            } else {
                attempt.error(PLAIN_HTTP_REFUSED)
            }
        }))
        .user_agent(USER_AGENT)
        .gzip(true)
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(120))
        .pool_idle_timeout(Duration::from_secs(90))
        .pool_max_idle_per_host(8)
}

/// Sends and turns non-success statuses into [`crate::ProviderError::Status`] with a trimmed
/// body. The body stays a stream (job logs); use [`fetch`] for bodies read at once.
pub async fn send(request: RequestBuilder) -> Result<Response> {
    let (client, request) = request.build_split();
    let request = request?;
    let _write = write_guard(&request);
    budget::execute(&client, request).await
}

/// Sends `request` outside the budget and its status handling: no slot, no rate-limit pause, no
/// retry, and any status (or a malformed one) is the caller's to read. Only for an answer whose
/// status says nothing about the request (GitBucket answers a comment's `DELETE` with the comment's
/// id as its status). A write still ends the sharing of the GETs in flight while it runs.
pub async fn send_bare(request: RequestBuilder) -> Result<Response> {
    let (client, request) = request.build_split();
    let request = request?;
    refuse_plain_credentials(&request)?;
    let _write = write_guard(&request);
    Ok(client.execute(request).await?)
}

/// Fails when `request` carries credentials ([`CREDENTIAL_HEADERS`]) to an address they may not
/// travel to ([`image::may_carry_credentials`]); checked before every send.
pub(crate) fn refuse_plain_credentials(request: &Request) -> Result<()> {
    let carries = CREDENTIAL_HEADERS.iter().any(|name| request.headers().contains_key(*name));
    if carries && !image::may_carry_credentials(request.url()) {
        let host = request.url().host_str().unwrap_or("the host");
        return Err(ProviderError::Unsupported(format!(
            "{PLAIN_HTTP_REFUSED} Use the https address of {host} in the connection's settings."
        )));
    }
    Ok(())
}

/// The guard of `request` while it runs, when it is a write ([`is_write`], [`cache::Write`]).
/// Made only for a write: a guard made and dropped at once would end the sharing of the GETs in
/// flight as a finished write does.
fn write_guard(request: &Request) -> Option<cache::Write> {
    let body = request.body().and_then(reqwest::Body::as_bytes);
    is_write(request.method(), body).then(|| cache::Cache::shared().write())
}

/// Whether a request with `method` and `body` may change what the host answers: anything but a
/// GET and a GraphQL query. A GraphQL body that cannot be read counts as a write; at worst a GET
/// then asks again. Public so that a walkthrough's mock host counts the writes it received by
/// this one definition.
pub fn is_write(method: &Method, body: Option<&[u8]>) -> bool {
    /// The part of a GraphQL request body that names its operations.
    #[derive(Deserialize)]
    struct Operation<'a> {
        #[serde(borrow)]
        query: std::borrow::Cow<'a, str>,
    }
    if method == Method::GET {
        return false;
    }
    let Some(operation) = body.and_then(|body| serde_json::from_slice::<Operation>(body).ok())
    else {
        return true;
    };
    operation
        .query
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .any(|word| word == "mutation" || word == "subscription")
}

/// A fully read answer: body, the `rel="next"` page link, the listing's total and the final URL
/// after redirects. The cache keeps it whole, so an answer revalidated with a 304 names the same
/// link and total as the 200 it repeats.
#[derive(Debug, Clone)]
pub struct Fetched {
    pub bytes: Bytes,
    pub next_link: Option<String>,
    /// How many items a paged listing has in all, from its `x-total` header: GitLab documents it
    /// among its pagination headers and leaves it out above 10,000 records
    /// (documented: <https://docs.gitlab.com/api/rest/#other-pagination-headers>). `None` when the
    /// answer has none or it is no number.
    pub total: Option<u64>,
    pub url: Url,
}

impl Fetched {
    /// Reads the whole body. A GraphQL probe answered here (GitLab's, whose limits come as
    /// statuses) succeeds once the body is in; a read that fails or goes away leaves it undecided.
    async fn read(mut response: Response) -> Result<Self> {
        let probe = budget::ProbeAnswer::take(&mut response);
        let next_link = next_link(&response);
        let total = total(&response);
        let url = response.url().clone();
        let bytes = response.bytes().await?;
        if let Some(probe) = probe {
            probe.settle(&Ok(()));
        }
        Ok(Self { bytes, next_link, total, url })
    }

    pub fn json<T: DeserializeOwned>(&self) -> Result<T> {
        Ok(serde_json::from_slice(&self.bytes)?)
    }
}

/// Sends and reads the whole body. GETs share an identical request already in flight and
/// revalidate a cached answer with `If-None-Match`, so unchanged data costs a 304.
pub async fn fetch(request: RequestBuilder) -> Result<Fetched> {
    let (client, request) = request.build_split();
    let request = request?;
    if request.method() != Method::GET {
        let _write = write_guard(&request);
        return Fetched::read(budget::execute(&client, request).await?).await;
    }
    cache::Cache::shared().fetch(client, request).await
}

/// Sends, checks the status and decodes the JSON body.
pub async fn json<T: DeserializeOwned>(request: RequestBuilder) -> Result<T> {
    fetch(request).await?.json()
}

/// Sends, checks the status and hands the answer's headers and body to `read`: for answers whose
/// body can say the quota is spent although the status did not (GitHub GraphQL's `RATE_LIMITED`).
/// `read` reports such a body with [`report_limit`] and fails with its error. A [`probe`] that got
/// the answer ends the pause only when `read` found no limit in a body it could decode; a limit
/// keeps the pause, and a body that failed to arrive or to decode arms the probe again.
pub async fn read_checked<T>(
    request: RequestBuilder,
    read: impl FnOnce(&HeaderMap, &[u8]) -> Result<T>,
) -> Result<T> {
    let (client, request) = request.build_split();
    let request = request?;
    let _write = write_guard(&request);
    let mut response = budget::execute(&client, request).await?;
    let probe = budget::ProbeAnswer::take(&mut response);
    let headers = response.headers().clone();
    let bytes = response.bytes().await?;
    let answer = read(&headers, &bytes);
    if let Some(probe) = probe {
        probe.settle(&answer);
    }
    answer
}

/// Sends and checks the status, discarding the body.
pub async fn unit(request: RequestBuilder) -> Result<()> {
    send(request).await?;
    Ok(())
}

/// Copies the body of `response` into `sink`, chunk by chunk.
pub async fn copy_body(
    mut response: Response,
    sink: &mut (dyn AsyncWrite + Unpin + Send),
) -> Result<()> {
    while let Some(chunk) = response.chunk().await? {
        sink.write_all(&chunk).await?;
    }
    sink.flush().await?;
    Ok(())
}

/// The `rel="next"` target of `response`'s `Link` header ([`parse_next_link`]).
fn next_link(response: &Response) -> Option<String> {
    let header = response.headers().get(reqwest::header::LINK)?.to_str().ok()?;
    parse_next_link(header)
}

/// The number in `response`'s `x-total` header ([`Fetched::total`]).
fn total(response: &Response) -> Option<u64> {
    response.headers().get("x-total")?.to_str().ok()?.trim().parse().ok()
}

/// The target of the link whose `rel` is `"next"` in the value of an RFC 8288 `Link` header, as
/// GitHub and GitLab page their lists: the URL between `<` and `>` as the host wrote it, absolute
/// or not. `None` when no link of the header is `rel="next"`.
pub fn parse_next_link(header: &str) -> Option<String> {
    header.split(',').find_map(|part| {
        let (target, params) = part.split_once(';')?;
        let is_next = params.split(';').any(|param| param.trim() == "rel=\"next\"");
        if !is_next {
            return None;
        }
        let url = target.trim().trim_start_matches('<').trim_end_matches('>');
        Some(url.to_owned())
    })
}

/// `scheme://host[:port]`, the unit the budget pauses and caps.
pub(crate) fn origin(url: &Url) -> String {
    url.origin().ascii_serialization()
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::pin::Pin;
    use std::task::{Context, Poll};

    use reqwest::Method;
    use serde_json::json;
    use tokio::io::AsyncWrite;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::{Fetched, copy_body, is_write, parse_next_link, write_guard};
    use crate::ProviderError;

    /// A sink whose every write fails, as a full disk does.
    struct FullDisk;

    impl AsyncWrite for FullDisk {
        fn poll_write(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
            _: &[u8],
        ) -> Poll<io::Result<usize>> {
            Poll::Ready(Err(io::Error::other("disk full")))
        }

        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }

        fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    /// A job log larger than one chunk arrives whole; a sink that cannot take it ends the copy
    /// with a local error, not a network one.
    #[tokio::test]
    async fn copies_a_body_of_many_chunks_and_reports_a_failing_sink() {
        let server = MockServer::start().await;
        let log: Vec<u8> = (0..=u8::MAX).cycle().take(4 * 1024 * 1024).collect();
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(log.clone()))
            .mount(&server)
            .await;
        let client = reqwest::Client::new();

        let mut copied = Vec::new();
        let response = client.get(server.uri()).send().await.expect("answer");
        copy_body(response, &mut copied).await.expect("copied");
        assert_eq!(copied.len(), log.len());
        assert!(copied == log, "the copy has every byte in order");

        let response = client.get(server.uri()).send().await.expect("answer");
        let failed = copy_body(response, &mut FullDisk).await;
        assert!(
            matches!(&failed, Err(ProviderError::Local(message)) if message.contains("disk full")),
            "{failed:?}"
        );
    }

    #[test]
    fn graphql_queries_are_reads_and_mutations_writes() {
        let client = reqwest::Client::new();
        let post = |body| {
            client.request(Method::POST, "http://127.0.0.1/graphql").json(&body).build().unwrap()
        };
        let is_write = |request: &reqwest::Request| {
            is_write(request.method(), request.body().and_then(reqwest::Body::as_bytes))
        };
        let query = json!({ "query": "query Mine { search(type: ISSUE) { nodes { id } } }" });
        assert!(!is_write(&post(query)), "a GraphQL query shares nothing it should not");
        let shorthand = json!({ "query": "{ viewer { login } }", "variables": {} });
        assert!(!is_write(&post(shorthand)));
        let mutation = json!({ "query": "mutation { addLabelsToLabelable(input: {}) { id } }" });
        assert!(is_write(&post(mutation)));
        assert!(is_write(&post(json!({ "status": "completed" }))), "a REST write");
        let get = client.get("http://127.0.0.1/pulls/7").build().unwrap();
        assert!(!is_write(&get));
        let delete = client.delete("http://127.0.0.1/labels/bug").build().unwrap();
        assert!(is_write(&delete));
    }

    /// Regression: every request but a GET made a guard and dropped it at once, so each GraphQL
    /// query (a list's search, a page's threads) ended the sharing of the GETs in flight, and the
    /// page a click opened asked again for the detail the list was reading ahead.
    #[test]
    fn only_a_write_ends_a_write() {
        let client = reqwest::Client::new();
        let post = |body| {
            client.request(Method::POST, "http://127.0.0.1/graphql").json(&body).build().unwrap()
        };
        assert!(
            write_guard(&post(json!({ "query": "query { viewer { login } }" }))).is_none(),
            "a GraphQL query is no write"
        );
        assert!(
            write_guard(&post(json!({ "query": "mutation { addStar(input: {}) { id } }" })))
                .is_some(),
            "a mutation is one"
        );
    }

    /// `x-total` reads as the listing's total where it is a number and as unknown where it is
    /// not; either way the body is read.
    #[tokio::test]
    async fn reads_the_listing_total_only_where_it_is_a_number() {
        let server = MockServer::start().await;
        for (total, route) in [("42", "/number"), ("many", "/words")] {
            Mock::given(method("GET"))
                .and(path(route))
                .respond_with(
                    ResponseTemplate::new(200)
                        .insert_header("x-total", total)
                        .set_body_string("[]"),
                )
                .mount(&server)
                .await;
        }
        let client = reqwest::Client::new();
        let read = |route: &'static str| {
            let request = client.get(format!("{}{route}", server.uri()));
            async move { Fetched::read(request.send().await.expect("answer")).await.expect("read") }
        };

        assert_eq!(read("/number").await.total, Some(42));
        let words = read("/words").await;
        assert_eq!(words.total, None);
        assert_eq!(words.bytes.as_ref(), b"[]", "the body is read all the same");
    }

    /// A token or a session cookie never leaves for plain http on another machine: the request
    /// fails with the reason before anything is sent; https and this computer's http are fine.
    #[tokio::test]
    async fn credentials_go_over_https_or_to_this_computer_only() {
        let client = reqwest::Client::new();
        for request in [
            client.get("http://git.example.com/api/v3/user").bearer_auth("token"),
            client.get("http://gitlab.example.com/api/v4/user").header("PRIVATE-TOKEN", "token"),
            client.get("http://10.0.0.5/_apis/projects").basic_auth("", Some("token")),
            client.get("http://git.example.com/pulls").header("Cookie", "session=1"),
        ] {
            let built = request.try_clone().unwrap().build().unwrap();
            let refused = super::send(request).await.expect_err("refused");
            assert!(
                matches!(&refused, ProviderError::Unsupported(text) if text.contains("https only")),
                "{}: {refused:?}",
                built.url()
            );
        }
        for allowed in [
            "https://git.example.com/api/v3/user",
            "http://127.0.0.1:8080/api/v3/user",
            "http://localhost/api/v4/user",
            "http://[::1]:8080/_apis",
        ] {
            let request = client.get(allowed).bearer_auth("token").build().unwrap();
            assert!(super::refuse_plain_credentials(&request).is_ok(), "{allowed}");
        }
        let anonymous = client.get("http://git.example.com/api/v3/zen").build().unwrap();
        assert!(super::refuse_plain_credentials(&anonymous).is_ok(), "nothing to protect");
    }

    /// GitLab's `PRIVATE-TOKEN` is no header reqwest drops on a redirect, so a redirect to plain
    /// http on another machine is not followed at all.
    #[tokio::test]
    async fn never_follows_a_redirect_to_plain_http_elsewhere() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v4/user"))
            .respond_with(
                ResponseTemplate::new(302)
                    .insert_header("Location", "http://gitlab.example.com/api/v4/user"),
            )
            .mount(&server)
            .await;
        let client = super::client_builder().build().unwrap();
        let request =
            client.get(format!("{}/api/v4/user", server.uri())).header("PRIVATE-TOKEN", "token");
        let error = super::send(request).await.expect_err("not followed");
        assert!(
            matches!(&error, ProviderError::Network(text) if text.contains("https only")),
            "{error:?}"
        );
    }

    #[test]
    fn parses_next_from_link_header() {
        let header = r#"<https://api.github.com/x?page=2>; rel="next", <https://api.github.com/x?page=5>; rel="last""#;
        assert_eq!(parse_next_link(header).as_deref(), Some("https://api.github.com/x?page=2"));
    }

    #[test]
    fn returns_none_without_next() {
        let header = r#"<https://api.github.com/x?page=1>; rel="prev""#;
        assert_eq!(parse_next_link(header), None);
    }
}
