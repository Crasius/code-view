//! The per-host request budget: who may send now, and how long a host that signalled a rate limit
//! is left alone. This module is its surface: the kinds of API a host meters apart ([`Api`]), the
//! classes of what asks ([`Class`]), the task-local scopes that carry both, and [`execute`], which
//! sends one request through its host's gate. The parts live in children: `gate` (slots, rooms,
//! queue, pause, probe), `probe` (the ticket, what a request carries, the GraphQL answer's
//! verdict), `signal` (what an answer says about limits) and `quota` (the quota the headers
//! report).
//!
//! A limited answer pauses the host's [`Api`] it came from: every request of that kind waits until
//! the reset, then the limited request is sent once more. "Retry now" sends one probe through the
//! pause ([`probe()`]), and only the probe's success ends it; a GraphQL probe succeeds only once its
//! body was read without a limit ([`ProbeAnswer`]). Requests inside [`without_waiting`] fail at
//! once instead of waiting. [`pause_of`] and [`quota()`] read a gate for the screens.
//!
//! GraphQL is metered apart from REST: GitHub keeps a separate `graphql` quota, and gitlab.com
//! answered anonymous GraphQL with 429 (`RateLimit-Name: unauthenticated_traffic_per_ip`, a
//! `Retry-After` until the next full hour) while its REST answers still had room under
//! `throttle_unauthenticated_api`. A GraphQL limit therefore never holds back REST requests.

mod gate;
mod probe;
mod quota;
mod signal;
#[cfg(test)]
mod test_host;

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

use reqwest::{Client, Request, Response, StatusCode, Url};

use self::gate::Pass;
use self::probe::{Probing, Ticket};
use self::signal::{DEFAULT_LIMITED_WAIT, RateSignal};
use super::traffic::{self, Endpoint};
use crate::error::{ProviderError, Result};

pub(crate) use self::probe::ProbeAnswer;
pub use self::quota::QuotaReading;

tokio::task_local! {
    static WITHOUT_WAITING: ();
    static PRIORITY: Priority;
}

/// Runs `future` with its requests failing at once with [`ProviderError::RateLimited`] where they
/// would wait out a rate-limit pause: for optional extras that must not hold back the data they
/// add to. A limited answer still pauses the host for everyone else.
pub async fn without_waiting<F: Future>(future: F) -> F::Output {
    WITHOUT_WAITING.scope((), future).await
}

/// False inside [`without_waiting`].
pub(crate) fn may_wait() -> bool {
    WITHOUT_WAITING.try_with(|()| ()).is_err()
}

/// What asks for a request, for the order at a host's gate: what the user waits for goes before
/// what nobody looks at yet. Declared from the lowest class up, so `User` is the greatest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Class {
    /// Read-ahead, line counts: nobody waits for them yet.
    Background,
    /// Lists kept for a page the user is likely to go back to.
    Soon,
    /// What is on screen: a shown card, the rows' checks and votes.
    Visible,
    /// What the user asked for just now; also every request nobody tagged.
    User,
}

impl Class {
    pub(crate) const COUNT: usize = 4;
    pub(crate) const ALL: [Self; Self::COUNT] =
        [Self::Background, Self::Soon, Self::Visible, Self::User];

    pub(crate) fn rank(self) -> usize {
        self as usize
    }

    fn of_rank(rank: u8) -> Self {
        Self::ALL.get(usize::from(rank)).copied().unwrap_or(Self::User)
    }
}

/// The class of one request on its way, shared by everyone waiting for its answer: a caller that
/// joins it ([`super::cache`]) raises it, also while it still waits in a gate's queue. A request
/// shared that way gets a `Priority` of its own ([`Self::new`]), so the raise stays with it and
/// never reaches the other requests of the scope it came from.
#[derive(Debug, Clone)]
pub(crate) struct Priority(Arc<AtomicU8>);

impl Priority {
    pub(crate) fn new(class: Class) -> Self {
        Self(Arc::new(AtomicU8::new(class as u8)))
    }

    pub(crate) fn class(&self) -> Class {
        Class::of_rank(self.0.load(Ordering::SeqCst))
    }

    /// Raises the class to `class` when that is higher; a queued request may fit a room now.
    pub(crate) fn raise(&self, class: Class) {
        if self.0.fetch_max(class as u8, Ordering::SeqCst) < class as u8 {
            for gate in gate::all() {
                gate.dispatch();
            }
        }
    }
}

/// Runs `future` with its requests in `class` at the host's gate. Requests outside any class run
/// as [`Class::User`].
pub async fn in_class<F: Future>(class: Class, future: F) -> F::Output {
    PRIORITY.scope(Priority::new(class), future).await
}

/// Runs `future` with its requests sharing `priority` (the task that sends a shared request).
pub(crate) async fn with_priority<F: Future>(priority: Priority, future: F) -> F::Output {
    PRIORITY.scope(priority, future).await
}

/// The priority of the current task's requests, shared with the scope: a request that others may
/// join takes `Priority::new(priority().class())` instead.
pub(crate) fn priority() -> Priority {
    PRIORITY.try_with(Priority::clone).unwrap_or_else(|_| Priority::new(Class::User))
}

/// The kind of API a request goes to; each host keeps one budget per kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Api {
    Rest,
    /// `/api/graphql` (GitLab, GitHub Enterprise Server) or `/graphql` (api.github.com).
    GraphQl,
}

impl Api {
    pub(crate) fn of(url: &Url) -> Self {
        if url.path().trim_end_matches('/').ends_with("/graphql") {
            Self::GraphQl
        } else {
            Self::Rest
        }
    }
}

/// Characters of an error answer's body kept in [`ProviderError::Status`].
const MAX_ERROR_BODY_CHARS: usize = 600;

/// A host that currently pauses this app's requests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RateLimitNotice {
    /// `scheme://host[:port]`.
    pub origin: String,
    /// The requests that wait; the host's other kind goes on.
    pub api: Api,
    /// Connections whose requests ran into the limit (connection ids from [`super::for_connection`]).
    pub connection_ids: Vec<String>,
    pub resumes_in: Duration,
}

/// Hosts paused right now, soonest resume first.
pub fn rate_limits() -> Vec<RateLimitNotice> {
    let mut notices: Vec<RateLimitNotice> = gate::all()
        .iter()
        .filter_map(|gate| {
            let pause = gate.pause_reading()?;
            Some(RateLimitNotice {
                origin: gate.origin.clone(),
                api: gate.api,
                connection_ids: pause.connections,
                resumes_in: pause.resumes_in,
            })
        })
        .collect();
    notices.sort_by_key(|notice| notice.resumes_in);
    notices
}

/// A pause in force at a host's [`Api`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pause {
    /// Until the host's time is up.
    pub resumes_in: Duration,
    /// Where "Retry now"'s probe stands.
    pub probe: ProbeState,
}

/// The probe of a pause: what "Retry now" set going (`gate.rs`, the probe's life).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeState {
    /// None asked for, or the last one was answered without ending the pause.
    None,
    /// Armed: the next request to the host goes out as the probe; none has yet.
    Armed,
    /// A request went out as the probe and its answer is not in.
    Out,
}

/// The pause of `origin`'s `api`, if one is in force.
pub fn pause_of(origin: &str, api: Api) -> Option<Pause> {
    let pause = gate::existing(origin, api)?.pause_reading()?;
    Some(Pause { resumes_in: pause.resumes_in, probe: pause.probe })
}

/// What the last answer of `origin`'s `api` to `connection`'s requests said about its quota,
/// counted down to now (`None`: requests outside any connection, [`super::for_connection`]). The
/// reading belongs to the connection that got it: two tokens on one host have two quotas. The
/// pause stays one per host and API, since a host's limit answer may be per address.
pub fn quota(origin: &str, api: Api, connection: Option<&str>) -> Option<QuotaReading> {
    gate::existing(origin, api)?.quota(connection)
}

/// The slots of a host's [`Api`] right now, for tests that wait on the gate (theirs and other
/// crates').
#[cfg(any(test, feature = "test-support"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Slots {
    /// Slots held by requests waiting for an answer, by [`Class`] from `Background` up.
    pub held: [usize; 4],
    /// Requests waiting for a slot.
    pub queued: usize,
    /// Requests waiting for a slot, by [`Class`] from `Background` up ([`Self::queued_in`]).
    pub queued_by_class: [usize; 4],
    /// Requests waiting out the pause.
    pub waiting_open: usize,
}

#[cfg(any(test, feature = "test-support"))]
impl Slots {
    /// The requests of `class` waiting for a slot.
    pub fn queued_in(&self, class: Class) -> usize {
        self.queued_by_class.get(class.rank()).copied().unwrap_or_default()
    }
}

/// The slots of `origin`'s `api`; none held before its first request.
#[cfg(any(test, feature = "test-support"))]
pub fn slots(origin: &str, api: Api) -> Slots {
    gate::existing(origin, api).map(|gate| gate.slots()).unwrap_or_default()
}

/// Waits until the slots of `origin`'s `api` meet `is_met`, looking again at every change of the
/// gate. A test seam: how a test knows that its requests queue, wait out a pause or hold a slot.
#[cfg(any(test, feature = "test-support"))]
pub async fn slots_when(origin: &str, api: Api, is_met: impl Fn(&Slots) -> bool) -> Slots {
    let gate = gate::of(origin, api);
    let mut changes = gate.changed.subscribe();
    loop {
        changes.borrow_and_update();
        let slots = gate.slots();
        if is_met(&slots) {
            return slots;
        }
        // The sender lives in the gate held here, so the wait ends only by a change.
        let _changed = changes.changed().await;
    }
}

/// Sets how long a request at `origin`'s `api` waits before it goes first inside its own room
/// (`gate.rs`, the aging; 10 s by default), also before the first request; `Duration::MAX`
/// switches the aging off. A test seam: a test whose order of classes must hold whatever real time
/// passes takes it out. No shipped code calls it. The gate is the process's: the setting lasts for
/// the process and is never reset: a later host of the same process on a reused loopback port
/// inherits it. No walkthrough asserts the aging, so such a host loses nothing a test checks.
#[cfg(any(test, feature = "test-support"))]
pub fn set_aging(origin: &str, api: Api, aging: Duration) {
    gate::of(origin, api).set_aging(aging);
}

/// "Retry now": arms one probe through each paused [`Api`] of `origin`. The next request there
/// passes although the pause holds; its success ends the pause, a limit answer keeps or renews
/// the host's time.
pub fn probe(origin: &str) {
    for gate in gate::all().iter().filter(|gate| gate.origin == origin) {
        gate.probe();
    }
}

/// Ends a host's pauses now; waiting requests go out immediately. A probe's success ends a pause
/// through the gate itself, and tests reset an origin with it. No screen calls it: "Retry now" is
/// [`probe()`].
pub fn resume(origin: &str) {
    for gate in gate::all().iter().filter(|gate| gate.origin == origin) {
        gate.resume();
    }
}

/// An answer to a request to `url` said the host's quota is spent although its status did not
/// (GitHub GraphQL: a `200` with a `RATE_LIMITED` error): pauses that gate and returns the error
/// the caller fails with, naming the wait in force. The answer's headers were read before its
/// body: a reset they named (`x-ratelimit-remaining: 0` with `x-ratelimit-reset`, (documented)) already
/// paused the gate, and that pause stands as the host named it, also when it is shorter than our
/// default. Only a pause that names no time ahead gets the minute GitHub asks for when no header
/// names one (documented). The rule for every case, a probe's answer through an older pause included,
/// is `Gate::report_limit`'s (`gate.rs`). A reader that fails with this error inside
/// [`super::read_checked`] also spends the probe that got the answer.
pub fn report_limit(url: &str) -> ProviderError {
    let Ok(parsed) = Url::parse(url) else {
        return rate_limited(url, DEFAULT_LIMITED_WAIT);
    };
    let origin = super::origin(&parsed);
    let gate = gate::of(&origin, Api::of(&parsed));
    let connection = traffic::current_connection();
    traffic::record_limited(connection.as_deref().unwrap_or(&origin));
    let wait = gate.report_limit(connection.as_deref());
    rate_limited(parsed.host_str().unwrap_or_default(), wait)
}

/// Sends one request within the host's budget for its [`Api`]. Non-success answers become errors;
/// a limited answer pauses that budget and the request is sent once more after the pause (inside
/// [`without_waiting`] it fails instead, as does a request that finds the budget paused).
pub(crate) async fn execute(client: &Client, request: Request) -> Result<Response> {
    execute_with(client, request, |status| {
        status.is_success() || status == StatusCode::NOT_MODIFIED
    })
    .await
}

/// [`execute`] with `is_answer` deciding which statuses come back as answers rather than errors
/// (redirects, for requests that follow them by hand).
pub(crate) async fn execute_with(
    client: &Client,
    request: Request,
    is_answer: fn(StatusCode) -> bool,
) -> Result<Response> {
    super::refuse_plain_credentials(&request)?;
    let origin = super::origin(request.url());
    let host = request.url().host_str().unwrap_or_default().to_owned();
    let api = Api::of(request.url());
    let gate = gate::of(&origin, api);
    let connection = traffic::current_connection();
    let label = connection.clone().unwrap_or_else(|| origin.clone());
    let endpoint = Endpoint::of(request.method(), request.url());
    let priority = priority();
    let may_wait = may_wait();
    let mut spare = if may_wait { request.try_clone() } else { None };
    let mut current = request;
    loop {
        let pass = if may_wait {
            gate.wait_open().await
        } else {
            gate.pass_without_waiting().map_err(|remaining| rate_limited(&host, remaining))?
        };
        let mut probing = Probing(match pass {
            Pass::Probe(number) => Some(Ticket { gate: gate.clone(), number }),
            Pass::Open => None,
        });
        // Held until a limit in the answer is recorded (`gate.rs`, the pause decided twice).
        let slot = gate.slot(&priority).await;
        if let Err(remaining) = gate.still_open(pass) {
            drop(slot);
            if may_wait {
                continue;
            }
            return Err(rate_limited(&host, remaining));
        }
        traffic::record_sent(&label, &endpoint);
        let sent = client.execute(current).await;
        let mut response = match sent {
            Ok(response) => response,
            Err(error) => {
                probing.unanswered();
                return Err(error.into());
            }
        };
        let status = response.status();
        let signal = RateSignal::read(response.headers(), crate::clock::system_now());
        if let Some(reading) = QuotaReading::of(&signal, api) {
            gate.keep_quota(connection.as_deref(), reading);
        }
        if is_answer(status) {
            if let Some(wait) = signal.exhausted_wait(api) {
                gate.pause_named(wait, connection.as_deref());
                probing.limited();
            }
            probing.succeeded(&mut response, api);
            return Ok(response);
        }
        if !matches!(status, StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS) {
            // Only a 403 or a 429 may be a limit by its body; any other error frees its slot
            // before a slow body is read.
            drop(slot);
        }
        let path = response.url().path().to_owned();
        let body: String =
            response.text().await.unwrap_or_default().chars().take(MAX_ERROR_BODY_CHARS).collect();
        if !signal.is_limited(status.as_u16(), &body) {
            probing.unanswered();
            return Err(ProviderError::Status { status: status.as_u16(), path, body });
        }
        let wait = signal.limited_wait();
        traffic::record_limited(&label);
        gate.pause(wait, connection.as_deref());
        probing.limited();
        match spare.take() {
            Some(again) => current = again,
            None => return Err(rate_limited(&host, wait)),
        }
    }
}

fn rate_limited(host: &str, wait: Duration) -> ProviderError {
    ProviderError::RateLimited { host: host.to_owned(), retry_after_secs: wait.as_secs().max(1) }
}

/// Takes a slot of `class` at `origin`'s `api` gate until the returned value drops.
#[cfg(test)]
pub(crate) async fn take_slot(origin: &str, api: Api, class: Class) -> Box<dyn Send> {
    Box::new(gate::of(origin, api).slot(&Priority::new(class)).await)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use reqwest::{Client, Url};

    use super::*;

    #[test]
    fn graphql_has_its_own_budget() {
        let url = |text: &str| Url::parse(text).expect("url");
        assert_eq!(Api::of(&url("https://gitlab.com/api/graphql")), Api::GraphQl);
        assert_eq!(Api::of(&url("https://api.github.com/graphql")), Api::GraphQl);
        assert_eq!(Api::of(&url("https://ghe.example.com/api/graphql/")), Api::GraphQl);
        assert_eq!(
            Api::of(&url("https://gitlab.com/api/v4/projects/1/pipelines/2/jobs")),
            Api::Rest
        );
        assert_eq!(Api::of(&url("https://gitlab.com/api/v4/projects/graphql-tools")), Api::Rest);
    }

    /// An optional request does not wait out a pause: it fails before anything is sent.
    #[tokio::test]
    async fn without_waiting_fails_at_a_paused_budget_at_once() {
        let origin = "http://without-waiting.test";
        gate::of(origin, Api::GraphQl).pause(Duration::from_mins(40), None);
        let request = Client::new().post(format!("{origin}/api/graphql")).build().expect("request");
        let error = without_waiting(execute(&Client::new(), request)).await.expect_err("paused");
        assert!(
            matches!(error, ProviderError::RateLimited { retry_after_secs: 2390..=2400, .. }),
            "{error:?}"
        );
        let notice = rate_limits()
            .into_iter()
            .find(|notice| notice.origin == origin)
            .expect("still paused for the others");
        assert_eq!(notice.api, Api::GraphQl);
        assert_eq!(pause_of(origin, Api::GraphQl).map(|pause| pause.probe), Some(ProbeState::None));
        resume(origin);
        assert!(
            rate_limits().iter().all(|notice| notice.origin != origin),
            "resume ends every pause of the host"
        );
    }

    /// A GraphQL body that says the quota is spent pauses the GraphQL gate only, for the minute
    /// GitHub asks for when no header names a time.
    #[test]
    fn a_reported_limit_pauses_its_gate() {
        let origin = "https://reported-limit.test";
        let error = report_limit(&format!("{origin}/api/graphql"));
        assert!(
            matches!(error, ProviderError::RateLimited { retry_after_secs: 59..=60, .. }),
            "{error:?}"
        );
        assert!(pause_of(origin, Api::GraphQl).is_some());
        assert!(pause_of(origin, Api::Rest).is_none());
        resume(origin);
    }
}
