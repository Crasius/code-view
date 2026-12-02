//! What one answer says about the host's limits, read from its status, its rate-limit headers and,
//! for GitHub's 403, its message. Apart from the gate because every host spells its limits
//! differently, and each spelling is pinned by a test of its own here.
//!
//! Signals, per the platforms' documentation:
//! - GitLab: `429` with `Retry-After` (seconds) and `RateLimit-Remaining` / `RateLimit-Reset`
//!   (Unix seconds) on API answers. <https://docs.gitlab.com/administration/settings/user_and_ip_rate_limits/>
//! - GitHub REST: primary limit `403`/`429` with `x-ratelimit-remaining: 0` until
//!   `x-ratelimit-reset` (Unix seconds); secondary limits `403`/`429` with `retry-after`, else
//!   "wait for at least one minute before retrying" \[docs\].
//!   <https://docs.github.com/en/rest/using-the-rest-api/rate-limits-for-the-rest-api>
//! - GitHub GraphQL \[docs\]: "If you exceed your primary rate limit, the response status will still
//!   be `200`, but you will receive an error message, and the value of the `x-ratelimit-remaining`
//!   header will be `0`"; a secondary limit answers `200` or `403`; `x-ratelimit-resource` "For
//!   GraphQL requests, this will always be `graphql`".
//!   <https://docs.github.com/en/graphql/overview/rate-limits-and-query-limits-for-the-graphql-api>
//!   All three (the spent `graphql` quota on a success here, a limited status here, a
//!   `RATE_LIMITED` error in the body through `http::report_limit`) pause the GraphQL gate alike.
//! - Azure DevOps: blocked requests get `429` with `Retry-After`; delayed ones a `200` that still
//!   carries `Retry-After` / `X-RateLimit-Delay`. Its `X-RateLimit-Resource` is for people: "We
//!   recommend displaying this string to a human, but not relying on it for computation" \[docs\].
//!   <https://learn.microsoft.com/en-us/azure/devops/integrate/concepts/rate-limits>

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::header::{HeaderMap, RETRY_AFTER};

use super::Api;

/// GitHub: "wait for at least one minute before retrying" when a limited answer names no time.
pub(super) const DEFAULT_LIMITED_WAIT: Duration = Duration::from_secs(60);
/// GitHub's primary window is one hour; no host asks the app for longer (ours).
pub(super) const MAX_WAIT: Duration = Duration::from_hours(1);
/// `RateLimit-Reset` values below this are seconds from now, not a Unix timestamp.
const EPOCH_THRESHOLD: u64 = 1_000_000_000;

/// The rate-limit headers of one answer.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct RateSignal {
    retry_after: Option<Duration>,
    pub(super) remaining: Option<u64>,
    pub(super) limit: Option<u64>,
    pub(super) reset_in: Option<Duration>,
    /// GitHub's `x-ratelimit-resource` (`core`, `graphql`, `search`, ...).
    resource: Option<String>,
}

impl RateSignal {
    pub(crate) fn read(headers: &HeaderMap, now: SystemTime) -> Self {
        let text =
            |name: &str| headers.get(name).and_then(|value| value.to_str().ok()).map(str::trim);
        let number = |names: &[&str]| names.iter().find_map(|name| text(name)?.parse::<u64>().ok());
        let now_secs = now.duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs());
        let retry_after = text(RETRY_AFTER.as_str())
            .and_then(|value| parse_retry_after(value, now_secs))
            .or_else(|| {
                text("x-ratelimit-delay")
                    .and_then(|value| value.parse::<f64>().ok())
                    .map(Duration::from_secs_f64)
            });
        let reset_in = number(&["ratelimit-reset", "x-ratelimit-reset"]).map(|reset| {
            if reset < EPOCH_THRESHOLD {
                Duration::from_secs(reset)
            } else {
                Duration::from_secs(reset.saturating_sub(now_secs))
            }
        });
        Self {
            retry_after,
            remaining: number(&["ratelimit-remaining", "x-ratelimit-remaining"]),
            limit: number(&["ratelimit-limit", "x-ratelimit-limit"]),
            reset_in,
            resource: text("x-ratelimit-resource").map(str::to_owned),
        }
    }

    /// 429 always; 403 only when GitHub marks it as a rate limit (headers or message).
    pub(crate) fn is_limited(&self, status: u16, body: &str) -> bool {
        match status {
            429 => true,
            403 => {
                self.retry_after.is_some()
                    || self.remaining == Some(0)
                    || body.to_ascii_lowercase().contains("rate limit")
            }
            _ => false,
        }
    }

    /// How long a limited host wants the app to wait.
    pub(crate) fn limited_wait(&self) -> Duration {
        let until_reset = self.reset_in.filter(|_| self.remaining == Some(0));
        self.retry_after
            .or(until_reset)
            .unwrap_or(DEFAULT_LIMITED_WAIT)
            .clamp(Duration::from_secs(1), MAX_WAIT)
    }

    /// After a successful answer to a request of `api`: pause when the host asks to slow down
    /// (Azure DevOps delays) or the quota that request counted against is used up. GitHub's
    /// separate quotas (`search` on REST) pause nothing.
    pub(crate) fn exhausted_wait(&self, api: Api) -> Option<Duration> {
        if let Some(wait) = self.retry_after {
            return Some(wait.clamp(Duration::from_secs(1), MAX_WAIT));
        }
        if self.remaining == Some(0) && self.counts_against(api) {
            return self.reset_in.map(|reset| reset.clamp(Duration::from_secs(1), MAX_WAIT));
        }
        None
    }

    /// Whether the quota in the headers is the one of `api`'s gate. GitHub names its quota in
    /// `x-ratelimit-resource`: `core` is REST's, `graphql` GraphQL's, any other lowercase name
    /// (`search`, `code_search`, ...) a quota of its own. A name of other characters is Azure
    /// DevOps' text for people (module doc), which says nothing about which quota it is.
    pub(super) fn counts_against(&self, api: Api) -> bool {
        let Some(resource) = self.resource.as_deref() else {
            return true;
        };
        let is_github_name =
            !resource.is_empty() && resource.chars().all(|c| c.is_ascii_lowercase() || c == '_');
        match api {
            _ if !is_github_name => true,
            Api::Rest => resource == "core",
            Api::GraphQl => resource == "graphql",
        }
    }
}

/// `Retry-After` is either seconds or an HTTP date (`Tue, 05 Jan 2021 11:00:00 GMT`).
fn parse_retry_after(value: &str, now_secs: u64) -> Option<Duration> {
    if let Ok(seconds) = value.parse::<u64>() {
        return Some(Duration::from_secs(seconds));
    }
    let format = time::macros::format_description!(
        "[weekday repr:short], [day] [month repr:short] [year] [hour]:[minute]:[second] GMT"
    );
    let at = time::PrimitiveDateTime::parse(value, &format).ok()?.assume_utc().unix_timestamp();
    let at = u64::try_from(at).ok()?;
    Some(Duration::from_secs(at.saturating_sub(now_secs)))
}

#[cfg(test)]
pub(super) mod tests {
    use reqwest::Client;
    use reqwest::header::{HeaderName, HeaderValue};
    use serde_json::json;
    use wiremock::matchers::method;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;
    use crate::error::ProviderError;
    use crate::http::budget::{execute, pause_of, resume, without_waiting};

    pub(in crate::http::budget) fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.insert(
                HeaderName::from_bytes(name.as_bytes()).unwrap(),
                HeaderValue::from_str(value).unwrap(),
            );
        }
        map
    }

    pub(in crate::http::budget) fn at(secs: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(secs)
    }

    #[test]
    fn gitlab_429_waits_for_retry_after() {
        let signal = RateSignal::read(
            &headers(&[
                ("Retry-After", "42"),
                ("RateLimit-Remaining", "0"),
                ("RateLimit-Reset", "1609844400"),
            ]),
            at(1_609_844_390),
        );
        assert!(signal.is_limited(429, ""));
        assert_eq!(signal.limited_wait(), Duration::from_secs(42));
    }

    #[test]
    fn exhausted_quota_pauses_until_reset() {
        let signal = RateSignal::read(
            &headers(&[("RateLimit-Remaining", "0"), ("RateLimit-Reset", "1000000030")]),
            at(1_000_000_000),
        );
        assert_eq!(signal.exhausted_wait(Api::Rest), Some(Duration::from_secs(30)));
        let plenty = RateSignal::read(
            &headers(&[("RateLimit-Remaining", "1999"), ("RateLimit-Reset", "1000000030")]),
            at(1_000_000_000),
        );
        assert_eq!(plenty.exhausted_wait(Api::Rest), None);
    }

    #[test]
    fn github_secondary_limit_without_headers_waits_a_minute() {
        let signal = RateSignal::read(&headers(&[]), at(0));
        assert!(
            signal.is_limited(403, r#"{"message":"You have exceeded a secondary rate limit."}"#)
        );
        assert!(
            !signal.is_limited(
                403,
                r#"{"message":"Resource not accessible by personal access token"}"#
            )
        );
        assert_eq!(signal.limited_wait(), DEFAULT_LIMITED_WAIT);
    }

    #[test]
    fn github_primary_limit_waits_for_reset_and_ignores_other_quotas() {
        let primary = RateSignal::read(
            &headers(&[("x-ratelimit-remaining", "0"), ("x-ratelimit-reset", "1000000600")]),
            at(1_000_000_000),
        );
        assert!(primary.is_limited(403, ""));
        assert_eq!(primary.limited_wait(), Duration::from_secs(600));
        let search = RateSignal::read(
            &headers(&[
                ("x-ratelimit-remaining", "0"),
                ("x-ratelimit-reset", "1000000020"),
                ("x-ratelimit-resource", "search"),
            ]),
            at(1_000_000_000),
        );
        assert_eq!(search.exhausted_wait(Api::Rest), None);
        assert_eq!(search.exhausted_wait(Api::GraphQl), None);
    }

    /// Regression: only `core` paused a gate after a success, so a spent `graphql` quota paused
    /// nothing and every list beat failed at full cost until the hour was over.
    #[test]
    fn an_exhausted_graphql_quota_pauses_graphql_only() {
        let spent = RateSignal::read(
            &headers(&[
                ("x-ratelimit-limit", "5000"),
                ("x-ratelimit-remaining", "0"),
                ("x-ratelimit-reset", "1000000900"),
                ("x-ratelimit-resource", "graphql"),
            ]),
            at(1_000_000_000),
        );
        assert_eq!(spent.exhausted_wait(Api::GraphQl), Some(Duration::from_mins(15)));
        assert_eq!(spent.exhausted_wait(Api::Rest), None, "REST keeps its own quota");
        let core = RateSignal::read(
            &headers(&[
                ("x-ratelimit-remaining", "0"),
                ("x-ratelimit-reset", "1000000900"),
                ("x-ratelimit-resource", "core"),
            ]),
            at(1_000_000_000),
        );
        assert_eq!(core.exhausted_wait(Api::Rest), Some(Duration::from_mins(15)));
        assert_eq!(core.exhausted_wait(Api::GraphQl), None);
    }

    /// GitHub's secondary limit answers 403 with a message; it is a limit to wait out, never the
    /// permission problem a plain 403 is (which would offer to sign in again).
    #[tokio::test]
    async fn a_github_403_secondary_limit_is_waiting_not_sign_in() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(403).set_body_json(
                json!({ "message": "You have exceeded a secondary rate limit. Please wait." }),
            ))
            .mount(&server)
            .await;
        let origin = server.uri();
        resume(&origin);
        let request = Client::new().get(format!("{origin}/user")).build().expect("request");
        let error =
            without_waiting(execute(&Client::new(), request)).await.expect_err("limited 403");
        assert!(
            matches!(error, ProviderError::RateLimited { retry_after_secs: 60, .. }),
            "{error:?}"
        );
        assert_eq!(error.status(), None, "no status a permission check could read");
        assert!(pause_of(&origin, Api::Rest).is_some(), "the host waits a minute");
        assert!(pause_of(&origin, Api::GraphQl).is_none());
        resume(&origin);
    }

    #[test]
    fn azure_delay_on_success_slows_down() {
        let signal = RateSignal::read(
            &headers(&[("Retry-After", "3"), ("X-RateLimit-Remaining", "0")]),
            at(0),
        );
        assert_eq!(signal.exhausted_wait(Api::Rest), Some(Duration::from_secs(3)));
        let delay = RateSignal::read(&headers(&[("X-RateLimit-Delay", "1.5")]), at(0));
        assert_eq!(delay.exhausted_wait(Api::Rest), Some(Duration::from_millis(1500)));
    }

    #[test]
    fn parses_http_date_retry_after() {
        let now = 1_609_844_400 - 10;
        assert_eq!(
            parse_retry_after("Tue, 05 Jan 2021 11:00:00 GMT", now),
            Some(Duration::from_secs(10))
        );
        assert_eq!(parse_retry_after("soon", now), None);
    }
}
