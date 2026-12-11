//! The host-neutral script of the list hosts: the world they serve (owners, repositories, pull
//! requests, who "me" is, which organisations SSO blocks, which repositories are gone), the rules
//! a test sets by path pattern (a failure, a limit answer, a delay, a hold, a quota reading on the
//! usual answers) and the mutations
//! between two reads (merge, close, push, add). The GitHub and GitLab hosts read the same world
//! and turn it into their own answers; everything here is the same for both.
//!
//! A rule names its requests by pattern ([`super::log::matches`]); a hold sees only the request
//! line ([`super::super::super::relay`] holds answers before the server's body parser), so it
//! names a path, and one hold is open per host at a time. Answers carry an `ETag` of their body
//! where the host sends one ([`conditional`]): a page whose rows did not change answers 304.

use std::collections::BTreeSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use review_core::{PullRequestState, PullRequestSummary, WallTime};
use serde_json::{Value, json};
use time::OffsetDateTime;
use time::format_description::well_known::{Rfc2822, Rfc3339};
use wiremock::{Request, ResponseTemplate};

use super::super::super::relay::Hold;
use super::log::{RequestLog, matches};
use cv_testkit::samples;

/// How much older each next repository's newest pull request is in [`World::generated`].
const REPOSITORY_SPACING: Duration = Duration::from_mins(1);

/// How far a mutation moves the world's activity on, so the mutated row is the newest.
const MUTATION_STEP: Duration = Duration::from_mins(1);

/// One pull request of the world: its summary, the logins asked to review it, and how often its
/// author pushed since it was opened (its head commit follows from that).
#[derive(Clone, Debug)]
pub(crate) struct Row {
    pub summary: PullRequestSummary,
    /// The logins asked for a review that is still pending.
    pub requested: Vec<String>,
    /// The logins whose review is in (an approval): a host's repository listing no longer names
    /// them as requested, its searches name them as reviewers.
    pub reviewed: Vec<String>,
    pub pushes: u32,
}

impl Row {
    /// The head commit: 40 hex digits that change with each push.
    pub(crate) fn head(&self) -> String {
        let short = format!("{:x}{:08x}", self.summary.number, self.pushes);
        format!("{short:0>40}")
    }

    /// The lines it adds and deletes and the files it changes, as a search node reports them: made
    /// up from its number and pushes, so a push moves them.
    pub(crate) fn lines(&self) -> (u64, u64, u64) {
        let size = self.summary.number + u64::from(self.pushes);
        (10 + size, size % 7, 1 + size % 5)
    }

    /// The owner part of the repository key.
    pub(crate) fn owner(&self) -> &str {
        owner_of(&self.summary.repository_key)
    }

    pub(crate) fn author(&self) -> &str {
        self.summary.author.login.as_deref().unwrap_or_default()
    }
}

/// What the hosts serve. Owners are GitHub organisations or GitLab groups; "me" is a user who
/// owns nothing.
#[derive(Debug)]
pub(crate) struct World {
    pub me: String,
    pub owners: Vec<String>,
    pub repositories: Vec<String>,
    pub rows: Vec<Row>,
    /// Organisations whose results GitHub leaves out until the token is authorized for their SSO.
    pub sso_blocked: BTreeSet<String>,
    /// Repositories that were deleted or that the token lost: their listings answer 404.
    pub gone: BTreeSet<String>,
    /// The update time of the generated world's newest pull request: the wall clock's minute
    /// when the world was made, so the app (which reads the real wall time) sees fresh rows
    /// whatever the date.
    pub newest: WallTime,
    /// The newest activity so far; each mutation moves it on.
    activity: WallTime,
}

impl World {
    /// `owners` owners with `repositories` repositories each and `pull_requests` open pull
    /// requests in each ([`samples`]); "me" is Ada. Repository `i` (in order) has its newest pull
    /// request `i` minutes before [`Self::newest`], now floored to the minute; each row asks the
    /// next author in [`samples::AUTHORS`] to review it, so Ada reviews the rows Edsger wrote.
    pub(crate) fn generated(owners: usize, repositories: usize, pull_requests: usize) -> Self {
        let newest = now();
        let newest = WallTime::from_unix_millis(
            newest.unix_millis() - newest.unix_millis().rem_euclid(MINUTE_MILLIS),
        );
        let owners = samples::owners(owners);
        let repositories: Vec<String> =
            owners.iter().flat_map(|owner| samples::repositories(owner, repositories)).collect();
        let spacing = i64::try_from(REPOSITORY_SPACING.as_millis()).expect("a minute fits");
        let rows = repositories
            .iter()
            .zip(0_i64..)
            .flat_map(|(repository, index)| {
                let first = WallTime::from_unix_millis(newest.unix_millis() - index * spacing);
                samples::pull_requests(repository, pull_requests, first)
            })
            .map(|summary| {
                let author = samples::AUTHORS
                    .iter()
                    .position(|(login, _)| summary.author.login.as_deref() == Some(*login));
                let next = (author.unwrap_or_default() + 1) % samples::AUTHORS.len();
                let reviewer = samples::AUTHORS[next].0;
                Row {
                    summary,
                    requested: vec![reviewer.to_owned()],
                    reviewed: Vec::new(),
                    pushes: 0,
                }
            })
            .collect();
        Self {
            me: samples::AUTHORS[0].0.to_owned(),
            owners,
            repositories,
            rows,
            sso_blocked: BTreeSet::new(),
            gone: BTreeSet::new(),
            newest,
            activity: newest,
        }
    }

    /// The rows of repositories that are not gone, newest update first.
    pub(crate) fn listed(&self) -> Vec<&Row> {
        let mut rows: Vec<&Row> = self
            .rows
            .iter()
            .filter(|row| !self.gone.contains(&row.summary.repository_key))
            .collect();
        rows.sort_by_key(|row| std::cmp::Reverse(row.summary.updated_at));
        rows
    }

    /// The number a host gives `owner` (an organisation's id), from 100 on; `None` for no owner.
    pub(crate) fn owner_id(&self, owner: &str) -> Option<u64> {
        let index = self.owners.iter().position(|known| known.eq_ignore_ascii_case(owner))?;
        Some(100 + u64::try_from(index).ok()?)
    }

    /// The number a host gives `repository` (a GitLab project id), from 1000 on.
    pub(crate) fn repository_id(&self, repository: &str) -> Option<u64> {
        let index = self.repositories.iter().position(|known| known == repository)?;
        Some(1000 + u64::try_from(index).ok()?)
    }

    /// Whether `repository` exists and is not gone.
    pub(crate) fn has_repository(&self, repository: &str) -> bool {
        self.repositories.iter().any(|known| known == repository) && !self.gone.contains(repository)
    }

    /// The pull request is merged on the host: it leaves the open lists.
    pub(crate) fn merge(&mut self, repository: &str, number: u64) {
        self.change(repository, number, |row| row.summary.state = PullRequestState::Merged);
    }

    /// The pull request is closed without a merge.
    pub(crate) fn close(&mut self, repository: &str, number: u64) {
        self.change(repository, number, |row| row.summary.state = PullRequestState::Closed);
    }

    /// The author pushed: a new head, and the pull request is the newest activity.
    pub(crate) fn push(&mut self, repository: &str, number: u64) {
        self.change(repository, number, |row| row.pushes += 1);
    }

    /// A new pull request: open, asking nobody, the newest activity. Its repository must exist.
    pub(crate) fn add(&mut self, summary: PullRequestSummary) {
        assert!(self.has_repository(&summary.repository_key), "{} exists", summary.repository_key);
        let at = self.touch();
        let row = Row {
            summary: PullRequestSummary {
                state: PullRequestState::Open,
                updated_at: Some(at),
                ..summary
            },
            requested: Vec::new(),
            reviewed: Vec::new(),
            pushes: 0,
        };
        self.rows.push(row);
    }

    fn change(&mut self, repository: &str, number: u64, change: impl FnOnce(&mut Row)) {
        let at = self.touch();
        let row = self
            .rows
            .iter_mut()
            .find(|row| row.summary.repository_key == repository && row.summary.number == number)
            .unwrap_or_else(|| panic!("{repository}#{number} is in the world"));
        change(row);
        row.summary.updated_at = Some(at);
    }

    /// Moves the activity on by [`MUTATION_STEP`], at least to now, and returns it: a mutated row
    /// is newer than any time the app listed at before, so a listing by update time names it first.
    fn touch(&mut self) -> OffsetDateTime {
        self.activity = self.activity.plus(MUTATION_STEP).max(now());
        self.activity.to_date_time().expect("a time in range")
    }
}

/// Milliseconds in a minute, the grain of [`World::newest`].
const MINUTE_MILLIS: i64 = 60_000;

/// Now on the wall clock, the clock the app dates its lists by.
fn now() -> WallTime {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    WallTime::from_unix_millis(i64::try_from(since.as_millis()).unwrap_or(i64::MAX))
}

/// A person's id on both hosts: their place in [`samples::AUTHORS`] from 1; 0 for anyone else.
pub(crate) fn id_of(login: &str) -> u64 {
    let index = samples::AUTHORS.iter().position(|(person, _)| *person == login);
    index.map_or(0, |index| u64::try_from(index + 1).unwrap_or_default())
}

/// The owner part of a repository key (`org-01` of `org-01/repo-02`).
pub(crate) fn owner_of(repository: &str) -> &str {
    repository.split_once('/').map_or(repository, |(owner, _)| owner)
}

/// A host's documented answer to a client over its limit.
#[derive(Clone, Copy, Debug)]
pub(crate) enum LimitAnswer {
    /// GitHub's primary limit: `status` (403 or 429) with `x-ratelimit-remaining: 0`,
    /// `x-ratelimit-reset` `reset_in` from now (Unix seconds) and `x-ratelimit-resource`.
    GitHubPrimary { status: u16, reset_in: Duration, resource: &'static str },
    /// GitHub's secondary limit: `status` (403 or 429) with `retry-after` in seconds.
    GitHubSecondary { status: u16, retry_after: Duration },
    /// GitHub GraphQL's spent quota: 200 without data and with a `RATE_LIMITED` error, and the
    /// `x-ratelimit-*` headers of the `graphql` resource with `x-ratelimit-reset` `reset_in` on.
    GraphQlRateLimited { reset_in: Duration },
    /// GitLab: 429 with `Retry-After` and `RateLimit-Limit`, `-Observed`, `-Remaining: 0`,
    /// `-Reset` (Unix seconds) and `-ResetTime` (an HTTP date).
    GitLab { retry_after: Duration },
    /// Azure DevOps blocking a request: 429 with `Retry-After` (seconds), `X-RateLimit-Resource`,
    /// `-Remaining: 0` and its TF400733 message, as the provider's own tests answer
    /// (`provider-azure/tests/api/rate_limits.rs`), and `-Limit` and `-Reset` (Unix seconds) as
    /// Azure DevOps' documentation of its rate limits names them.
    AzureDevOps { retry_after: Duration },
}

impl LimitAnswer {
    fn answer(self) -> ResponseTemplate {
        match self {
            Self::GitHubPrimary { status, reset_in, resource } => {
                spent_quota(ResponseTemplate::new(status), reset_in, resource)
                    .set_body_json(json!({ "message": "API rate limit exceeded" }))
            }
            Self::GitHubSecondary { status, retry_after } => ResponseTemplate::new(status)
                .insert_header("retry-after", retry_after.as_secs().to_string())
                .set_body_json(json!({ "message": "You have exceeded a secondary rate limit." })),
            Self::GraphQlRateLimited { reset_in } => {
                spent_quota(ResponseTemplate::new(200), reset_in, "graphql").set_body_json(json!({
                    "data": null,
                    "errors": [{ "type": "RATE_LIMITED", "message": "API rate limit exceeded" }]
                }))
            }
            Self::GitLab { retry_after } => {
                let reset = unix_seconds(retry_after);
                let reset_time = OffsetDateTime::from_unix_timestamp(reset)
                    .ok()
                    .and_then(|at| at.format(&Rfc2822).ok())
                    .unwrap_or_default()
                    .replace("+0000", "GMT");
                ResponseTemplate::new(429)
                    .insert_header("Retry-After", retry_after.as_secs().to_string())
                    .insert_header("RateLimit-Limit", "2000")
                    .insert_header("RateLimit-Observed", "2000")
                    .insert_header("RateLimit-Remaining", "0")
                    .insert_header("RateLimit-Reset", reset.to_string())
                    .insert_header("RateLimit-ResetTime", reset_time)
                    .set_body_string("Retry later")
            }
            Self::AzureDevOps { retry_after } => ResponseTemplate::new(429)
                .insert_header("Retry-After", retry_after.as_secs().to_string())
                .insert_header("X-RateLimit-Resource", "Core")
                .insert_header("X-RateLimit-Limit", "200")
                .insert_header("X-RateLimit-Remaining", "0")
                .insert_header("X-RateLimit-Reset", unix_seconds(retry_after).to_string())
                .set_body_json(json!({ "message": "TF400733: The request has been canceled: Request was blocked due to exceeding usage of resource 'Core'." })),
        }
    }
}

/// GitLab's quota headers on an answer the host gave as usual: `limit` requests, `remaining` of
/// them left, reset `reset_in` from now (`RateLimit-*`, Unix seconds) (documented).
#[derive(Clone, Copy, Debug)]
struct GitLabQuota {
    limit: u64,
    remaining: u64,
    reset_in: Duration,
}

impl GitLabQuota {
    fn on(self, answer: ResponseTemplate) -> ResponseTemplate {
        answer
            .insert_header("RateLimit-Limit", self.limit.to_string())
            .insert_header("RateLimit-Remaining", self.remaining.to_string())
            .insert_header("RateLimit-Reset", unix_seconds(self.reset_in).to_string())
    }
}

/// GitHub's headers of a spent `resource` quota that resets `reset_in` from now.
fn spent_quota(answer: ResponseTemplate, reset_in: Duration, resource: &str) -> ResponseTemplate {
    answer
        .insert_header("x-ratelimit-limit", "5000")
        .insert_header("x-ratelimit-used", "5000")
        .insert_header("x-ratelimit-remaining", "0")
        .insert_header("x-ratelimit-reset", unix_seconds(reset_in).to_string())
        .insert_header("x-ratelimit-resource", resource)
}

/// Unix seconds `after` from now.
fn unix_seconds(after: Duration) -> i64 {
    let at = SystemTime::now() + after;
    let seconds = at.duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs());
    i64::try_from(seconds).unwrap_or(i64::MAX)
}

/// What a rule answers instead of the host.
#[derive(Clone, Copy)]
enum Ruled {
    Fail(u16),
    Limit(LimitAnswer),
}

struct Rule {
    pattern: String,
    answer: Ruled,
    left: usize,
}

#[derive(Default)]
struct Rules {
    answers: Vec<Rule>,
    /// (pattern, delay), the newest first.
    delays: Vec<(String, Duration)>,
    /// (pattern, quota), the newest first.
    quotas: Vec<(String, GitLabQuota)>,
}

/// The script a host answers by: its world, the rules, the hold and the request log. Shared
/// between the test and the host's server thread.
pub(crate) struct Script {
    world: Mutex<World>,
    rules: Mutex<Rules>,
    holds: Arc<Holds>,
    log: RequestLog,
}

impl Script {
    pub(super) fn new(world: World) -> Arc<Self> {
        Arc::new(Self {
            world: Mutex::new(world),
            rules: Mutex::new(Rules::default()),
            holds: Arc::new(Holds::default()),
            log: RequestLog::default(),
        })
    }

    /// What `read` takes from the world. The host answers under the same lock, so the world is
    /// lent to a closure only: no guard outlives the statement and blocks the host's answers.
    pub(crate) fn read<T>(&self, read: impl FnOnce(&World) -> T) -> T {
        read(&self.world())
    }

    /// Changes the world between two reads ([`World::merge`], [`World::add`] and the like).
    pub(crate) fn change<T>(&self, change: impl FnOnce(&mut World) -> T) -> T {
        change(&mut self.world())
    }

    fn world(&self) -> MutexGuard<'_, World> {
        self.world.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn log(&self) -> &RequestLog {
        &self.log
    }

    /// The next `times` requests `pattern` names fail with `status`.
    pub(crate) fn fail(&self, pattern: &str, status: u16, times: usize) {
        self.add_rule(pattern, Ruled::Fail(status), times);
    }

    /// The next `times` requests `pattern` names get `answer`.
    pub(crate) fn limit(&self, pattern: &str, answer: LimitAnswer, times: usize) {
        self.add_rule(pattern, Ruled::Limit(answer), times);
    }

    /// The answers to the requests `pattern` names go out `delay` late, from now until the next
    /// delay of the same pattern (`Duration::ZERO` ends it).
    pub(crate) fn delay(&self, pattern: &str, delay: Duration) {
        let mut rules = self.rules();
        rules.delays.retain(|(known, _)| known != pattern);
        if !delay.is_zero() {
            rules.delays.insert(0, (pattern.to_owned(), delay));
        }
    }

    /// From now on the answers the host gives as usual to the requests `pattern` names carry
    /// GitLab's quota headers: `limit` requests an hour, `remaining` left, reset `reset_in` from
    /// now. A host's quota is otherwise only ever seen spent ([`LimitAnswer`]); a low reading on a
    /// normal answer is what holds a list back by our own budget. The answers of a rule
    /// ([`Self::fail`], [`Self::limit`]) carry their own headers.
    pub(crate) fn gitlab_quota(
        &self,
        pattern: &str,
        limit: u64,
        remaining: u64,
        reset_in: Duration,
    ) {
        let mut rules = self.rules();
        rules.quotas.retain(|(known, _)| known != pattern);
        rules.quotas.insert(0, (pattern.to_owned(), GitLabQuota { limit, remaining, reset_in }));
    }

    /// From now on the answers to the requests to paths `pattern` names wait until the returned
    /// [`Held`] is released or dropped. One hold at a time; the pattern names a path, no unit.
    pub(crate) fn hold(&self, pattern: &str) -> Held {
        assert!(!pattern.contains('#'), "a hold sees the request line only: {pattern}");
        let gate = Arc::new(Gate::default());
        let mut current = self.holds.current();
        let is_free = current.as_ref().is_none_or(|(_, gate)| gate.is_open());
        assert!(is_free, "one hold at a time; release the one before");
        *current = Some((pattern.to_owned(), Arc::clone(&gate)));
        Held { holds: Arc::clone(&self.holds), gate }
    }

    /// What the host's relay holds by ([`Self::hold`]).
    pub(super) fn holds(&self) -> Arc<dyn Hold> {
        Arc::clone(&self.holds) as Arc<dyn Hold>
    }

    /// Logs the request `ask` (as `unit`, empty for REST), then answers it by the first rule that
    /// names it, else by `answer` on the world, late by the delay that names it.
    pub(super) fn respond(
        &self,
        ask: &Ask<'_>,
        unit: &str,
        answer: impl FnOnce(&World) -> ResponseTemplate,
    ) -> ResponseTemplate {
        let method = ask.request.method.as_str();
        self.log.record(method, ask.path, ask.query_text(), unit);
        let (ruled, delay, quota) = {
            let mut rules = self.rules();
            let ruled = rules
                .answers
                .iter_mut()
                .find(|rule| rule.left > 0 && matches(&rule.pattern, ask.path, unit))
                .map(|rule| {
                    rule.left -= 1;
                    rule.answer
                });
            let named = |pattern: &String| matches(pattern, ask.path, unit);
            let delay = rules.delays.iter().find(|(pattern, _)| named(pattern)).map(|rule| rule.1);
            let quota = rules.quotas.iter().find(|(pattern, _)| named(pattern)).map(|rule| rule.1);
            (ruled, delay, quota)
        };
        let template = match ruled {
            Some(Ruled::Fail(status)) => ResponseTemplate::new(status)
                .set_body_json(json!({ "message": format!("{status} scripted failure") })),
            Some(Ruled::Limit(limit)) => limit.answer(),
            None => {
                let answer = answer(&self.world());
                match quota {
                    Some(quota) => quota.on(answer),
                    None => answer,
                }
            }
        };
        template.set_delay(delay.unwrap_or_default())
    }

    fn add_rule(&self, pattern: &str, answer: Ruled, left: usize) {
        self.rules().answers.push(Rule { pattern: pattern.to_owned(), answer, left });
    }

    fn rules(&self) -> MutexGuard<'_, Rules> {
        self.rules.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// One request as a host's routes read it: the path below the origin, the URL's parameters and
/// a GraphQL request's body.
pub(crate) struct Ask<'a> {
    pub request: &'a Request,
    /// The host's origin as the client reaches it (the relay's), for links in answers.
    pub origin: &'a str,
    pub path: &'a str,
    pub body: Value,
}

impl<'a> Ask<'a> {
    pub(super) fn new(request: &'a Request, origin: &'a str) -> Self {
        let body = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
        Self { request, origin, path: request.url.path(), body }
    }

    /// The URL parameter `name`, decoded.
    pub(crate) fn param(&self, name: &str) -> Option<String> {
        self.request
            .url
            .query_pairs()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.into_owned())
    }

    /// The GraphQL document, empty for REST.
    pub(crate) fn document(&self) -> &str {
        self.body["query"].as_str().unwrap_or_default()
    }

    /// What the log keeps of the request beside its path: a GraphQL search's string, else the
    /// GraphQL variables, else the URL's query.
    fn query_text(&self) -> String {
        let variables = &self.body["variables"];
        match (variables["q"].as_str(), variables.is_null()) {
            (Some(search), _) => search.to_owned(),
            (None, false) => variables.to_string(),
            (None, true) => self.request.url.query().unwrap_or_default().to_owned(),
        }
    }

    /// The page the request asks for (`page`, from 1) and its size (`per_page`, else `default`).
    pub(crate) fn paging(&self, default: usize) -> (usize, usize) {
        let number = |name: &str| self.param(name).and_then(|value| value.parse().ok());
        (number("page").unwrap_or(1).max(1), number("per_page").unwrap_or(default).max(1))
    }

    /// The `Link` header value that points at page `next` of this request.
    pub(crate) fn next_link(&self, next: usize) -> String {
        let mut url = self.request.url.clone();
        let kept: Vec<(String, String)> = url
            .query_pairs()
            .filter(|(key, _)| key != "page")
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect();
        url.query_pairs_mut().clear().extend_pairs(kept).append_pair("page", &next.to_string());
        let query = url.query().unwrap_or_default();
        format!("<{}{}?{query}>; rel=\"next\"", self.origin, self.path)
    }
}

/// Page `page` (from 1) of `rows` at `per_page`, and whether a page follows.
pub(crate) fn page<T: Clone>(rows: &[T], page: usize, per_page: usize) -> (Vec<T>, bool) {
    let start = (page - 1).saturating_mul(per_page);
    let slice: Vec<T> = rows.iter().skip(start).take(per_page).cloned().collect();
    (slice, start.saturating_add(per_page) < rows.len())
}

/// 200 with `body` and an `ETag` of it, or 304 with that `ETag` when the request sent it as
/// `If-None-Match`: a page whose rows did not change answers 304, a changed one 200.
pub(crate) fn conditional(ask: &Ask<'_>, body: &Value) -> ResponseTemplate {
    let mut hasher = DefaultHasher::new();
    body.to_string().hash(&mut hasher);
    let tag = format!("\"{:016x}\"", hasher.finish());
    let sent = ask.request.headers.get("if-none-match").and_then(|value| value.to_str().ok());
    let answer = if sent == Some(tag.as_str()) {
        ResponseTemplate::new(304)
    } else {
        ResponseTemplate::new(200).set_body_json(body)
    };
    answer.insert_header("etag", tag)
}

/// `at` as RFC 3339, how both hosts write times.
pub(crate) fn rfc3339(at: OffsetDateTime) -> String {
    at.format(&Rfc3339).expect("a time in range formats")
}

/// The answer to a request no route takes.
pub(crate) fn not_found() -> ResponseTemplate {
    ResponseTemplate::new(404).set_body_json(json!({ "message": "404 Not Found" }))
}

/// The hold of a host: the open pattern and its gate, and the gate the relay held an answer for
/// last.
#[derive(Default)]
struct Holds {
    current: Mutex<Option<(String, Arc<Gate>)>>,
    last: Mutex<Option<Arc<Gate>>>,
}

impl Holds {
    fn current(&self) -> MutexGuard<'_, Option<(String, Arc<Gate>)>> {
        self.current.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Holds the answer to a request whose request line (`GET /path?query HTTP/1.1`) names a path the
/// open hold's pattern names; header lines pass.
impl Hold for Holds {
    fn holds(&self, line: &[u8]) -> bool {
        let line = String::from_utf8_lossy(line);
        let mut parts = line.split(' ');
        let (Some(_method), Some(target), Some(version)) =
            (parts.next(), parts.next(), parts.next())
        else {
            return false;
        };
        let path = target.split_once('?').map_or(target, |(path, _)| path);
        let current = self.current();
        let Some((pattern, gate)) = current.as_ref() else {
            return false;
        };
        let is_held = version.starts_with("HTTP/") && !gate.is_open() && matches(pattern, path, "");
        if is_held {
            *self.last.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(gate));
        }
        is_held
    }

    fn release(&self) {
        let gate = self.last.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if let Some(gate) = gate {
            gate.wait();
        }
    }
}

/// A hold of [`Script::hold`]; released by [`Self::release`] or when dropped, so a failing test
/// never leaves an answer hanging.
pub(crate) struct Held {
    holds: Arc<Holds>,
    gate: Arc<Gate>,
}

impl Held {
    /// Lets every held answer go out, and the later ones at once.
    pub(crate) fn release(&self) {
        self.gate.open();
    }

    /// Lets one held answer go out, whichever the relay's threads wake first; the others keep
    /// waiting. An answer must wait: a release with none held would let the next one pass.
    pub(crate) fn release_one(&self) {
        self.gate.release_one();
    }

    /// How many answers wait right now.
    pub(crate) fn waiting(&self) -> usize {
        self.gate.state().waiting
    }

    /// The most answers that waited at one time since the hold began: how many requests of the
    /// paths it names were in flight together.
    pub(crate) fn most_waiting(&self) -> usize {
        self.gate.state().most_waiting
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        self.gate.open();
        let mut current = self.holds.current();
        if current.as_ref().is_some_and(|(_, gate)| Arc::ptr_eq(gate, &self.gate)) {
            *current = None;
        }
    }
}

/// Closed until [`Gate::open`]; [`Gate::wait`] blocks the relay's thread until then, or until a
/// permit of [`Gate::release_one`] lets it pass.
#[derive(Default)]
struct Gate {
    state: Mutex<GateState>,
    changed: Condvar,
}

#[derive(Default)]
struct GateState {
    is_open: bool,
    /// Relay threads blocked in [`Gate::wait`].
    waiting: usize,
    /// The most threads blocked at one time.
    most_waiting: usize,
    /// Threads [`Gate::release_one`] let pass that have not passed yet.
    permits: usize,
}

impl Gate {
    fn state(&self) -> MutexGuard<'_, GateState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn is_open(&self) -> bool {
        self.state().is_open
    }

    fn open(&self) {
        self.state().is_open = true;
        self.changed.notify_all();
    }

    fn release_one(&self) {
        let mut state = self.state();
        assert!(state.waiting > state.permits, "no held answer to release");
        state.permits += 1;
        self.changed.notify_all();
    }

    fn wait(&self) {
        let mut state = self.state();
        state.waiting += 1;
        state.most_waiting = state.most_waiting.max(state.waiting);
        while !state.is_open && state.permits == 0 {
            state = self.changed.wait(state).unwrap_or_else(PoisonError::into_inner);
        }
        if !state.is_open {
            state.permits -= 1;
        }
        state.waiting -= 1;
    }
}

/// A release past the held answers is refused: with one answer held, a second `release_one` would
/// leave a permit that lets the next request through unheld (`Held::release_one`).
#[test]
fn a_release_past_the_held_answers_is_refused() {
    let gate = Gate::default();
    gate.state().waiting = 1;
    gate.release_one();
    assert_eq!(gate.state().permits, 1, "the release of the one held answer is taken");
    let past = std::panic::catch_unwind(|| gate.release_one());
    let message = past.expect_err("a second release is refused");
    let message = message.downcast_ref::<&str>().copied().unwrap_or_default();
    assert_eq!(message, "no held answer to release");
    assert_eq!(gate.state().permits, 1, "the refused release leaves no permit");
}
