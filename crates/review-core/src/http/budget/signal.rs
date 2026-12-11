//! What one answer says about the host's limits, read from its status, its rate-limit headers and,
//! for GitHub's 403, its message. Apart from the gate because every host spells its limits
//! differently, and each spelling is pinned by a test of its own here.
//!
//! Signals, per the platforms' documentation:
//! - GitLab: `429` with `Retry-After` (seconds) and `RateLimit-Remaining` / `RateLimit-Reset`
//!   (Unix seconds) on API answers. <https://docs.gitlab.com/administration/settings/user_and_ip_rate_limits/>
//! - GitHub REST: primary limit `403`/`429` with `x-ratelimit-remaining: 0` until
//!   `x-ratelimit-reset` (Unix seconds); secondary limits `403`/`429` with `retry-after`, else
//!   "wait for at least one minute before retrying" (documented).
//!   <https://docs.github.com/en/rest/using-the-rest-api/rate-limits-for-the-rest-api>
//! - GitHub GraphQL (documented): "If you exceed your primary rate limit, the response status will still
//!   be `200`, but you will receive an error message, and the value of the `x-ratelimit-remaining`
//!   header will be `0`"; a secondary limit answers `200` or `403`; `x-ratelimit-resource` "For
//!   GraphQL requests, this will always be `graphql`".
//!   <https://docs.github.com/en/graphql/overview/rate-limits-and-query-limits-for-the-graphql-api>
//!   All three (the spent `graphql` quota on a success here, a limited status here, a
//!   `RATE_LIMITED` error in the body through `http::report_limit`) pause the GraphQL gate alike.
//! - Azure DevOps: blocked requests get `429` with `Retry-After`; a delayed one is a `200` with
//!   `Retry-After`: "Honor the Retry-After header: If you receive it in a response, wait the
//!   specified time before sending another request" (documented). `X-RateLimit-Delay` is documented
//!   only as "seconds, ms precision" and asks for no wait, so nothing here reads it. Its
//!   `X-RateLimit-Resource` is for people: "We recommend displaying this string to a human, but
//!   not relying on it for computation" (documented); and `X-RateLimit-Remaining` is 0 "If requests are
//!   already delayed or blocked" (documented), so a `403` with it is a limit only under a GitHub
//!   resource name. A delayed answer carries `Retry-After`, so a `403` with one counts as a limit
//!   only under a GitHub resource name or none (whether Azure DevOps puts it on a `403` is
//!   not checked).
//!   <https://learn.microsoft.com/en-us/azure/devops/integrate/concepts/rate-limits>
//!
//! Reset times and dated `Retry-After` values are measured against the answer's own `Date` where
//! it has one: host time against host time, so a local clock that runs ahead or behind neither
//! shortens nor lengthens a pause. A reset at or before that time says nothing about when the host
//! accepts requests again (the clocks disagree), so it counts as unknown; a dated `Retry-After` at
//! or before it still asks for a wait and takes the default one.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::header::{DATE, HeaderMap, RETRY_AFTER};

use super::Api;

/// GitHub: "wait for at least one minute before retrying" when a limited answer names no time.
pub(super) const DEFAULT_LIMITED_WAIT: Duration = Duration::from_secs(60);
/// The longest pause a reset time sets (ours): a guard against a broken or skewed header, as long
/// as the window of GitHub's primary limit, one hour (documented).
pub(super) const MAX_WAIT: Duration = Duration::from_hours(1);
/// The longest `Retry-After` honoured (ours): a guard against a broken header only. A wait the
/// host names itself is kept beyond [`MAX_WAIT`] up to this bound.
pub(super) const MAX_RETRY_AFTER: Duration = Duration::from_hours(24);
/// The shortest pause (ours), so a wait of zero still lets the host's window turn.
const MIN_WAIT: Duration = Duration::from_secs(1);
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
    /// The signal in `headers`; `now` is this machine's time, used only when the answer has no
    /// `Date` (module doc).
    pub(crate) fn read(headers: &HeaderMap, now: SystemTime) -> Self {
        let text =
            |name: &str| headers.get(name).and_then(|value| value.to_str().ok()).map(str::trim);
        let number = |names: &[&str]| names.iter().find_map(|name| text(name)?.parse::<u64>().ok());
        let reference = text(DATE.as_str())
            .and_then(http_date)
            .unwrap_or_else(|| now.duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs()));
        let retry_after =
            text(RETRY_AFTER.as_str()).and_then(|value| parse_retry_after(value, reference));
        let reset_in = number(&["ratelimit-reset", "x-ratelimit-reset"]).and_then(|reset| {
            let left =
                if reset < EPOCH_THRESHOLD { reset } else { reset.saturating_sub(reference) };
            (left > 0).then(|| Duration::from_secs(left))
        });
        Self {
            retry_after,
            remaining: number(&["ratelimit-remaining", "x-ratelimit-remaining"]),
            limit: number(&["ratelimit-limit", "x-ratelimit-limit"]),
            reset_in,
            resource: text("x-ratelimit-resource").map(str::to_owned),
        }
    }

    /// 429 always; 403 only when GitHub marks it as a rate limit: a `Retry-After` with no resource
    /// name or a GitHub one, a spent quota under a GitHub resource name, or the message (module
    /// doc). Azure DevOps sends `Retry-After` on delayed answers, so its permission 403 sent while
    /// delayed may carry one; under its resource text the 403 stays a status.
    pub(crate) fn is_limited(&self, status: u16, body: &str) -> bool {
        match status {
            429 => true,
            403 => {
                let is_github = self.resource.is_none() || self.github_resource().is_some();
                (self.retry_after.is_some() && is_github)
                    || (self.remaining == Some(0) && self.github_resource().is_some())
                    || body.to_ascii_lowercase().contains("rate limit")
            }
            _ => false,
        }
    }

    /// How long a limited host wants the app to wait: its `Retry-After`, else its reset time
    /// while the quota is spent, else [`DEFAULT_LIMITED_WAIT`].
    pub(crate) fn limited_wait(&self) -> Duration {
        let until_reset = self.reset_in.filter(|_| self.remaining == Some(0));
        self.asked_wait()
            .or(until_reset.map(|reset| reset.clamp(MIN_WAIT, MAX_WAIT)))
            .unwrap_or(DEFAULT_LIMITED_WAIT)
    }

    /// After a successful answer to a request of `api`: pause when the host asks to slow down
    /// (Azure DevOps' `Retry-After` on a delayed `200`) or the quota that request counted against
    /// is used up until a known reset. GitHub's separate quotas (`search` on REST) pause nothing.
    pub(crate) fn exhausted_wait(&self, api: Api) -> Option<Duration> {
        if let Some(wait) = self.asked_wait() {
            return Some(wait);
        }
        if self.remaining == Some(0) && self.counts_against(api) {
            return self.reset_in.map(|reset| reset.clamp(MIN_WAIT, MAX_WAIT));
        }
        None
    }

    /// The `Retry-After` the host sent, within our bounds.
    fn asked_wait(&self) -> Option<Duration> {
        self.retry_after.map(|wait| wait.clamp(MIN_WAIT, MAX_RETRY_AFTER))
    }

    /// Whether the quota in the headers is the one of `api`'s gate. GitHub names its quota in
    /// `x-ratelimit-resource`: `core` is REST's, `graphql` GraphQL's, any other a quota of its own.
    /// A name that is not GitHub's is Azure DevOps' text for people (module doc), which says
    /// nothing about which quota it is.
    pub(super) fn counts_against(&self, api: Api) -> bool {
        if self.resource.is_none() {
            return true;
        }
        match (self.github_resource(), api) {
            (None, _) => true,
            (Some(resource), Api::Rest) => resource == "core",
            (Some(resource), Api::GraphQl) => resource == "graphql",
        }
    }

    /// `x-ratelimit-resource` when it is a GitHub name: lowercase letters and `_` (`core`,
    /// `graphql`, `search`, `code_search`, ...).
    fn github_resource(&self) -> Option<&str> {
        self.resource.as_deref().filter(|resource| {
            !resource.is_empty() && resource.chars().all(|c| c.is_ascii_lowercase() || c == '_')
        })
    }
}

/// `Retry-After` is either seconds or an HTTP date (`Tue, 05 Jan 2021 11:00:00 GMT`), the latter
/// measured from `reference` (Unix seconds). A date at or before `reference` (the clocks disagree)
/// still asks for a wait, of unknown length: [`DEFAULT_LIMITED_WAIT`], not a second.
fn parse_retry_after(value: &str, reference: u64) -> Option<Duration> {
    if let Ok(seconds) = value.parse::<u64>() {
        return Some(Duration::from_secs(seconds));
    }
    let left = http_date(value)?.saturating_sub(reference);
    Some(if left == 0 { DEFAULT_LIMITED_WAIT } else { Duration::from_secs(left) })
}

/// An HTTP date (`Tue, 05 Jan 2021 11:00:00 GMT`) in Unix seconds.
fn http_date(value: &str) -> Option<u64> {
    let format = time::macros::format_description!(
        "[weekday repr:short], [day] [month repr:short] [year] [hour]:[minute]:[second] GMT"
    );
    let at = time::PrimitiveDateTime::parse(value, &format).ok()?.assume_utc().unix_timestamp();
    u64::try_from(at).ok()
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
            &headers(&[
                ("x-ratelimit-remaining", "0"),
                ("x-ratelimit-reset", "1000000600"),
                ("x-ratelimit-resource", "core"),
            ]),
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
    fn azure_retry_after_on_success_slows_down() {
        let signal = RateSignal::read(
            &headers(&[("Retry-After", "3"), ("X-RateLimit-Remaining", "0")]),
            at(0),
        );
        assert_eq!(signal.exhausted_wait(Api::Rest), Some(Duration::from_secs(3)));
    }

    /// Regression: `X-RateLimit-Delay` was read as a wait to impose, through a parse that panicked
    /// on a negative, non-finite or huge value (an abort in the shipped build), and it turned
    /// Azure DevOps' permission 403 into a rate limit. Azure documents it only as "seconds, ms
    /// precision": whatever its value, it is no signal.
    #[test]
    fn a_delay_header_is_no_signal() {
        for delay in ["1.5", "-1", "NaN", "inf", "-inf", "1e30", "1e300"] {
            let signal = RateSignal::read(
                &headers(&[
                    ("X-RateLimit-Delay", delay),
                    ("X-RateLimit-Remaining", "0"),
                    ("X-RateLimit-Resource", "Core  (user)"),
                ]),
                at(0),
            );
            assert_eq!(signal.exhausted_wait(Api::Rest), None, "{delay}");
            assert_eq!(signal.limited_wait(), DEFAULT_LIMITED_WAIT, "{delay}");
            assert!(!signal.is_limited(403, r#"{"message":"TF401027"}"#), "{delay}");
        }
    }

    /// Regression: a reset time was measured against this machine's clock, so a clock 120 s ahead
    /// of the host cut the pause by 120 s, and one far enough ahead cut it to a second.
    #[test]
    fn a_reset_time_is_measured_against_the_answers_date() {
        let spent = [
            ("x-ratelimit-remaining", "0"),
            ("x-ratelimit-reset", "1609845000"),
            ("x-ratelimit-resource", "core"),
        ];
        let dated = [spent.as_slice(), &[("Date", "Tue, 05 Jan 2021 11:00:00 GMT")]].concat();
        let ahead = RateSignal::read(&headers(&dated), at(1_609_844_520));
        assert_eq!(ahead.limited_wait(), Duration::from_mins(10));
        assert_eq!(ahead.exhausted_wait(Api::Rest), Some(Duration::from_mins(10)));
        let behind = RateSignal::read(&headers(&dated), at(1_609_844_000));
        assert_eq!(behind.limited_wait(), Duration::from_mins(10), "a clock behind as well");
        let undated = RateSignal::read(&headers(&spent), at(1_609_844_520));
        assert_eq!(undated.limited_wait(), Duration::from_secs(480), "no Date: the local clock");
        let retry_at = [
            ("Retry-After", "Tue, 05 Jan 2021 11:05:00 GMT"),
            ("Date", "Tue, 05 Jan 2021 11:00:00 GMT"),
        ];
        let retry = RateSignal::read(&headers(&retry_at), at(1_609_844_520));
        assert_eq!(retry.limited_wait(), Duration::from_mins(5));
    }

    /// Regression: a reset at or before the answer's time (the clocks disagree) paused for one
    /// second, so the app asked a limited host once a second until its real reset.
    #[test]
    fn a_reset_in_the_past_is_unknown() {
        let past = [
            ("x-ratelimit-remaining", "0"),
            ("x-ratelimit-reset", "1000000600"),
            ("x-ratelimit-resource", "core"),
        ];
        let signal = RateSignal::read(&headers(&past), at(1_000_000_900));
        assert_eq!(signal.limited_wait(), DEFAULT_LIMITED_WAIT);
        assert_eq!(signal.reset_in, None);
        assert_eq!(signal.exhausted_wait(Api::Rest), None, "no time to pause until");
        let at_reset = RateSignal::read(&headers(&past), at(1_000_000_600));
        assert_eq!(at_reset.limited_wait(), DEFAULT_LIMITED_WAIT);
        // A dated `Retry-After` at or before the reference: no `Date`, the local clock ahead.
        for local in [1_609_844_400, 1_609_844_700] {
            let retry = [("Retry-After", "Tue, 05 Jan 2021 11:00:00 GMT")];
            let signal = RateSignal::read(&headers(&retry), at(local));
            assert_eq!(signal.limited_wait(), DEFAULT_LIMITED_WAIT, "{local}");
            assert_eq!(signal.exhausted_wait(Api::Rest), Some(DEFAULT_LIMITED_WAIT), "{local}");
        }
    }

    /// Regression: every wait was cut to one hour, also a `Retry-After` the host named, so the
    /// app asked again while the host still refused. A wait from a reset time keeps that bound.
    #[test]
    fn a_hosts_retry_after_is_kept_beyond_an_hour() {
        let signal = RateSignal::read(&headers(&[("Retry-After", "5400")]), at(0));
        assert_eq!(signal.limited_wait(), Duration::from_mins(90));
        assert_eq!(signal.exhausted_wait(Api::Rest), Some(Duration::from_mins(90)));
        let broken = RateSignal::read(&headers(&[("Retry-After", "999999999")]), at(0));
        assert_eq!(broken.limited_wait(), MAX_RETRY_AFTER, "our own bound for a broken header");
        let far_reset = RateSignal::read(
            &headers(&[("RateLimit-Remaining", "0"), ("RateLimit-Reset", "7200")]),
            at(0),
        );
        assert_eq!(far_reset.limited_wait(), MAX_WAIT);
    }

    /// Regression: an Azure DevOps 403 for a missing permission, sent while the user's requests
    /// were delayed, came back as a rate limit: the gate paused and the screen offered to wait
    /// instead of the permission's fix. Delayed answers carry `Retry-After` too (documented), so the
    /// second case sends one as well.
    #[tokio::test]
    async fn an_azure_permission_403_while_delayed_is_a_status() {
        for retry_after in [None, Some("3")] {
            let server = MockServer::start().await;
            let mut answer = ResponseTemplate::new(403)
                .insert_header("X-RateLimit-Delay", "2.5")
                .insert_header("X-RateLimit-Remaining", "0")
                .insert_header("X-RateLimit-Resource", "Core  (user)")
                .set_body_json(json!({
                    "message": "TF401027: You need the Git 'GenericRead' permission"
                }));
            if let Some(seconds) = retry_after {
                answer = answer.insert_header("Retry-After", seconds);
            }
            Mock::given(method("GET")).respond_with(answer).mount(&server).await;
            let origin = server.uri();
            resume(&origin);
            let request =
                Client::new().get(format!("{origin}/_apis/git")).build().expect("request");
            let error = without_waiting(execute(&Client::new(), request)).await.expect_err("403");
            assert!(
                matches!(error, ProviderError::Status { status: 403, .. }),
                "{retry_after:?}: {error:?}"
            );
            assert!(pause_of(&origin, Api::Rest).is_none(), "{retry_after:?}: nothing pauses");
        }
    }

    /// GitHub's secondary limit may answer 403 with only a `Retry-After`, under its resource name
    /// or none: still a limit.
    #[test]
    fn a_github_403_with_retry_after_is_a_limit() {
        for pairs in [
            &[("Retry-After", "30")][..],
            &[("Retry-After", "30"), ("x-ratelimit-resource", "core")],
        ] {
            let signal = RateSignal::read(&headers(pairs), at(0));
            assert!(signal.is_limited(403, ""), "{pairs:?}");
            assert_eq!(signal.limited_wait(), Duration::from_secs(30), "{pairs:?}");
        }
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
