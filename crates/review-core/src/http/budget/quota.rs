//! The quota a host reports on its answers: how many requests are left of how many, and when the
//! window resets. Apart from the pause because it is read on every answer, limited or not, for a
//! guard that slows optional work down before the host refuses anything.
//!
//! Headers (documented): GitHub `x-ratelimit-limit`, `-remaining`, `-reset` (UTC epoch seconds,
//! <https://docs.github.com/en/rest/using-the-rest-api/rate-limits-for-the-rest-api>); GitLab
//! `RateLimit-Limit`, `-Remaining`, `-Reset`
//! (<https://docs.gitlab.com/administration/settings/user_and_ip_rate_limits/>); Azure DevOps
//! `X-RateLimit-Limit`, `-Remaining`, `-Reset` (Unix epoch;
//! <https://learn.microsoft.com/en-us/azure/devops/integrate/concepts/rate-limits>). Header names
//! carry no case, so the two spellings cover the three hosts.

use std::time::Duration;

use tokio::time::Instant;

use super::Api;
use super::signal::RateSignal;

/// What the last answer of a host's [`Api`] said about its quota.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuotaReading {
    /// Requests (GitHub GraphQL: points) left in the window.
    pub remaining: u64,
    /// The window's size, where the host names it.
    pub limit: Option<u64>,
    /// Time until the window resets, where the host names it.
    pub resets_in: Option<Duration>,
}

impl QuotaReading {
    /// The quota in `signal`, when it reports one for `api`'s quota (GitHub's `search` and other
    /// separate quotas are not REST's).
    pub(super) fn of(signal: &RateSignal, api: Api) -> Option<Self> {
        let remaining = signal.remaining?;
        signal.counts_against(api).then_some(Self {
            remaining,
            limit: signal.limit,
            resets_in: signal.reset_in,
        })
    }
}

/// A reading with the moment it was read, so its reset time counts down.
#[derive(Debug, Clone, Copy)]
pub(super) struct Kept {
    reading: QuotaReading,
    at: Instant,
}

impl Kept {
    pub(super) fn new(reading: QuotaReading, at: Instant) -> Self {
        Self { reading, at }
    }

    /// The reading as of `now`; a window that reset since knows no quota any more.
    pub(super) fn at(&self, now: Instant) -> Option<QuotaReading> {
        let elapsed = now.saturating_duration_since(self.at);
        let resets_in = match self.reading.resets_in {
            Some(resets_in) => Some(resets_in.checked_sub(elapsed).filter(|left| !left.is_zero())?),
            None => None,
        };
        Some(QuotaReading { resets_in, ..self.reading })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::time::Instant;

    use super::{Kept, QuotaReading};
    use crate::http::budget::Api;
    use crate::http::budget::signal::RateSignal;
    use crate::http::budget::signal::tests::{at, headers};

    #[tokio::test(start_paused = true)]
    async fn the_quota_is_read_from_each_hosts_headers() {
        let now = at(1_000_000_000);
        let read = |pairs: &[(&str, &str)], api| {
            QuotaReading::of(&RateSignal::read(&headers(pairs), now), api)
        };
        let github = read(
            &[
                ("x-ratelimit-limit", "5000"),
                ("x-ratelimit-remaining", "4990"),
                ("x-ratelimit-reset", "1000000600"),
                ("x-ratelimit-resource", "graphql"),
            ],
            Api::GraphQl,
        );
        let expected = |remaining, limit, resets_in| QuotaReading {
            remaining,
            limit: Some(limit),
            resets_in: Some(Duration::from_secs(resets_in)),
        };
        assert_eq!(github, Some(expected(4990, 5000, 600)));
        let gitlab = read(
            &[
                ("RateLimit-Limit", "2000"),
                ("RateLimit-Remaining", "1500"),
                ("RateLimit-Reset", "1000000060"),
            ],
            Api::Rest,
        );
        assert_eq!(gitlab, Some(expected(1500, 2000, 60)));
        let azure = read(
            &[
                ("X-RateLimit-Resource", "Global Consumption"),
                ("X-RateLimit-Limit", "200"),
                ("X-RateLimit-Remaining", "120"),
                ("X-RateLimit-Reset", "1000000300"),
            ],
            Api::Rest,
        );
        assert_eq!(azure, Some(expected(120, 200, 300)));
        let search =
            read(&[("x-ratelimit-remaining", "3"), ("x-ratelimit-resource", "search")], Api::Rest);
        assert_eq!(search, None, "GitHub's search quota is not REST's");
        assert_eq!(read(&[], Api::Rest), None, "no headers, no quota");

        let kept = Kept::new(expected(4990, 5000, 600), Instant::now());
        tokio::time::advance(Duration::from_secs(100)).await;
        assert_eq!(kept.at(Instant::now()), Some(expected(4990, 5000, 500)), "it counts down");
        tokio::time::advance(Duration::from_secs(500)).await;
        assert_eq!(kept.at(Instant::now()), None, "the window reset");
    }
}
