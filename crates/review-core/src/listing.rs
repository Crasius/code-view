//! The listing contract: a pull request list is a set of units a host answers independently.
//!
//! - A unit ([`ListUnit`]) is one slice of a list that its host answers completely: one search,
//!   one group, one project, one repository. It pages inside one load; nothing pages across time,
//!   because pages fetched at different moments skip or repeat rows. A unit fails alone: the other
//!   units of the list keep their rows.
//! - [`ListAsk`] is what a page shows (scope, state, repository, the repository page's reviewer
//!   filter); the provider answers it
//!   with [`Listed`], the units and a [`Keep`] rule, without a request. A role list may share the
//!   units of "All" and keep only its own rows of them, so a role switch needs no request.
//! - A load asks a [`UnitRequest`] and gets a [`UnitAnswer`]: every row of the unit
//!   ([`AnswerKind::Full`]) or what changed since a time ([`AnswerKind::Delta`]), whether the unit
//!   stopped at its row limit ([`Truncated`]), the page size that passed,
//!   further units the answer found (the owners a reach lookup names; a full answer names all of
//!   them, a delta only adds) and an access problem that hid part of it (an organisation blocked
//!   by single sign-on), and the checks and votes its rows brought ([`ListedStatus`]; GitHub's
//!   full search node), which the list store keeps beside each row under the unit's ask time.
//! - A unit says what its rows report ([`Reports`]): checks, line counts, the reviewers with or
//!   without their votes, and the author's profile name. The list store merges a row by it, so an
//!   empty value a source reports clears what another source brought, and one it leaves out does
//!   not. One pull request in one state is one row whichever unit lists it: a field two kinds of
//!   unit fill in two forms is either mapped alike by the provider or left out of one kind's
//!   report.
//! - [`ErrorKind::of`] sorts a failure by what happens next: a limit waits for the host's time, a
//!   refused token or a missing repository waits for the owner, a network or server failure is
//!   retried.
//!
//! Data only: requests, mapping and paging stay in the provider crates; order, concurrency, retry
//! and the row table are the list store's (`cv_runtime::lists`).

use std::fmt;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::http::Api;
use crate::{
    AccessProblem, ProviderError, PullRequestScope, PullRequestState, PullRequestSummary,
    RowStatus, StateFilter, UserIdentity, WallTime,
};

/// What a page lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListAsk {
    pub scope: PullRequestScope,
    pub state: StateFilter,
    /// The repository of a repository page's list (scope [`PullRequestScope::Repository`]); a
    /// provider reads it under that scope only.
    pub repository: Option<String>,
    /// Repositories the page names on its own (favorites, a repository filter): each becomes a
    /// unit of rank [`Rank::Favorite`], the same unit, field by field, as the repository page's
    /// of that repository under "All".
    pub repositories: Vec<String>,
    /// The person of a repository page's "Reviewed by" filter; a provider reads it under scope
    /// [`PullRequestScope::Repository`] only. A provider whose repository listing names only the
    /// pending review requests (GitHub's REST listing) plans a search of that person's reviews
    /// beside it, so a pull request whose review is in arrives with every reviewer; a provider
    /// whose listing names every reviewer (Azure DevOps, GitLab) leaves it alone. The page's
    /// rows are narrowed to the person on the client either way (`cv_lists`, `person`).
    pub reviewed_by: Option<ReviewedBy>,
}

/// Whom a repository page's "Reviewed by" filter names ([`ListAsk::reviewed_by`]).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ReviewedBy {
    /// The signed-in user of the connection.
    Me,
    /// An account by its login.
    Login(String),
}

/// A provider's answer to a [`ListAsk`], made without a request.
#[derive(Debug, Clone, PartialEq)]
pub struct Listed {
    pub units: Vec<ListUnit>,
    pub keep: Keep,
    /// The units of `units` whose answer the provider waits for before its plan is final: an
    /// answer that changes the plan (GitHub's `login` before it knows the login). Empty for a
    /// final plan ([`Self::is_final`]). The lists keep a list's recipe until a final plan replaces
    /// it, once; a plan that is not final sets a recipe only where none is, and over a held one it
    /// adds only these units, so the answer the provider waits for comes
    /// (`cv_runtime::lists::ListStore::set_recipe`).
    pub awaits: Vec<UnitId>,
}

impl Listed {
    /// The plan holds for the connection as it is configured: it waits for no answer.
    pub fn is_final(&self) -> bool {
        self.awaits.is_empty()
    }
}

/// Which rows of its units a list keeps: a role list that shares the units of "All" keeps only
/// the rows of its role.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Keep {
    All,
    /// Rows whose author has this login.
    AuthoredBy(String),
    /// Rows that name a reviewer with this login.
    ReviewRequestedOf(String),
}

impl Keep {
    /// Whether the list keeps `row`. Logins compare without case, as the hosts treat them.
    pub fn keeps(&self, row: &PullRequestSummary) -> bool {
        let is = |identity: &UserIdentity, login: &str| {
            identity.login.as_deref().is_some_and(|own| own.eq_ignore_ascii_case(login))
        };
        match self {
            Keep::All => true,
            Keep::AuthoredBy(login) => is(&row.author, login),
            Keep::ReviewRequestedOf(login) => {
                row.reviewers.iter().any(|reviewer| is(&reviewer.identity, login))
            }
        }
    }
}

/// A unit's name, chosen by its provider; it names one host listing completely
/// (`repo:acme/site`, `owner:acme`, `mine:review`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct UnitId(Arc<str>);

impl UnitId {
    pub fn new(id: &str) -> Self {
        Self(Arc::from(id))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for UnitId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// One slice of a list that its host answers on its own.
#[derive(Debug, Clone, PartialEq)]
pub struct ListUnit {
    pub id: UnitId,
    /// What a message calls it: "acme/site", "Review requested", "Group infra".
    pub label: String,
    pub rank: Rank,
    /// The API kind its requests go to, whose pause and quota it shares.
    pub api: Api,
    pub kind: UnitKind,
    /// The repository the unit lists alone ("acme/site"), so a lease that names repositories
    /// reaches it without reading the provider's id; `None` for a unit that spans repositories.
    pub repository: Option<String>,
    /// How many units of this kind one request may answer together (one search for several
    /// repositories); 1 answers each alone. A failed batch is retried unit by unit.
    pub batch: usize,
    /// What its rows report, so the list store can tell an empty value that is the host's answer
    /// from one the source leaves out.
    pub reports: Reports,
}

/// What the rows of a unit report. The provider sets it per unit from what the unit's mapping
/// fills; the list store's row merge reads it (`cv_runtime::lists`, `rows/merge.rs`): a value a
/// unit reports stands as answered, an empty one included, and a value it does not report keeps
/// what another source brought.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reports {
    /// True: a row carries its head commit's check result, and a row without one has none.
    /// False: a row without one says nothing about the checks.
    pub checks: bool,
    /// True: a row carries its line counts, and a row without them has none known to the host.
    /// False: a row without them says nothing about them.
    pub line_counts: bool,
    /// What a row's reviewer list means, an empty one included ([`ReviewerReport`]).
    pub reviewers: ReviewerReport,
    /// True: a row names its author by the profile name where the account has one (GitHub's
    /// searches, GitLab, Azure DevOps). False: a row's author is the account alone, named by its
    /// id and login, with the login as its display name and the listing's own avatar address
    /// (GitHub's REST repository listing, whose user objects carry no profile name): the list
    /// store keeps the author it held while the row names the same account.
    pub author_name: bool,
}

impl Reports {
    /// A unit whose rows report none of it (no rows at all, or a source that leaves all out).
    pub const NOTHING: Self = Self {
        checks: false,
        line_counts: false,
        reviewers: ReviewerReport::Unreported,
        author_name: false,
    };
}

/// What a unit's rows say about the reviewers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewerReport {
    /// The rows leave the reviewers out (GitHub's slim search node): an empty list says nothing,
    /// and the list store keeps the reviewers it held.
    Unreported,
    /// The rows name every reviewer, without votes (GitLab's listings): an empty list means there
    /// is no reviewer. The list store takes the list as it is; votes come with the row statuses.
    Asked,
    /// The rows name only the pending review requests (GitHub's REST repository listing): an
    /// empty list means no request is pending, and a reviewer missing from it may still be one by
    /// a review or a comment the rows leave out. The list store keeps the reviewers it held while
    /// the row names the update time a full report named them for, and takes the requests as the
    /// reviewers once it names another or none (`cv_runtime::lists`, `rows/merge.rs`).
    Requested,
    /// The rows name every reviewer with their vote (GitHub's full search node, Azure DevOps): an
    /// empty list means there is no reviewer.
    WithVotes,
}

/// Order of loads inside one request class, the first the most relevant.
///
/// One unit id has one description: a provider plans a unit id with the same [`ListUnit`],
/// field by field, whatever ask names it, so two recipes that share a unit never rewrite its
/// record. No provider plans [`Rank::Named`]: the list store gives it to the unit of a repository
/// a shown lease names, while that lease holds (`cv_runtime::lists`, `store/facts.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Rank {
    /// The owner's own pull requests and review requests.
    Mine,
    /// A repository a shown page names (the repository filter, the open repository page): given
    /// by the list store alone, never planned. A repository page the owner left, held only by a
    /// kept lease that names nothing, ranks as [`Rank::Favorite`] like any other repository: it
    /// keeps its request class, and its interval stretches only when the connection's hourly room
    /// binds.
    Named,
    /// A repository's own unit, starred or the repository page's.
    Favorite,
    Rest,
}

/// What a unit lists; the list engine bounds the loads in flight per kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum UnitKind {
    /// The owner's role: created by, review requested, involved.
    Role,
    /// The lookup of what the token reaches: answers no rows, only further units.
    Reach,
    Owner,
    Group,
    Project,
    Repository,
}

/// One load of one unit.
#[derive(Debug, Clone, PartialEq)]
pub struct UnitRequest {
    pub unit: ListUnit,
    pub mode: Mode,
    /// The page size that passed last time (after a gateway timeout); `None` starts at the
    /// provider's own.
    pub page_size: Option<usize>,
}

impl UnitRequest {
    /// A load of every row of `unit` at the provider's page size.
    pub fn full(unit: ListUnit) -> Self {
        Self { unit, mode: Mode::Full, page_size: None }
    }
}

/// Every row of the unit, or what changed on the host since a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Full,
    Delta { since: WallTime },
}

/// A unit's answer: its rows or its failure.
#[derive(Debug, Clone)]
pub struct UnitAnswer {
    pub unit: UnitId,
    pub outcome: Result<UnitRows, ProviderError>,
}

/// What a unit's load found.
#[derive(Debug, Clone, PartialEq)]
pub struct UnitRows {
    /// In the host's order.
    pub rows: Vec<PullRequestSummary>,
    pub kind: AnswerKind,
    /// The unit stopped at its row limit.
    pub truncated: Option<Truncated>,
    /// The page size that passed, to start the next load with.
    pub page_size: Option<usize>,
    /// Further units the answer names (the owners a reach lookup found). A [`AnswerKind::Full`]
    /// answer names every unit its unit finds: the list store drops the units it found before and
    /// no longer names, with their rows. A unit that cannot name them all fails or answers
    /// [`AnswerKind::Delta`], which only adds.
    pub found: Vec<ListUnit>,
    /// Part of the unit the token could not see (an organisation blocked by single sign-on).
    pub access: Option<AccessProblem>,
    /// The checks and votes the answer brought for its own rows: empty for every unit but
    /// GitHub's full-node searches.
    pub statuses: Vec<ListedStatus>,
}

/// The checks and votes a listing brought for one of its rows, as a status request would answer
/// them (GitHub's full search node asks them with the row).
#[derive(Debug, Clone, PartialEq)]
pub struct ListedStatus {
    pub repository_key: String,
    pub number: u64,
    pub status: RowStatus,
}

impl UnitRows {
    /// Every row of a unit, in the host's order.
    pub fn full(rows: Vec<PullRequestSummary>) -> Self {
        Self {
            rows,
            kind: AnswerKind::Full,
            truncated: None,
            page_size: None,
            found: Vec::new(),
            access: None,
            statuses: Vec::new(),
        }
    }

    /// The answer of a load that asked for at most `limit` rows: when it reached `limit` it says
    /// so ([`Truncated`]). The unit may have had more; a load that stops at its limit cannot tell
    /// whether a further row exists.
    #[must_use]
    pub fn cut_at(self, limit: usize) -> Self {
        let shown = self.rows.len();
        let truncated = (shown >= limit).then_some(Truncated { shown, total: None });
        Self { truncated, ..self }
    }
}

/// Whether an answer lists the whole unit or only what changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AnswerKind {
    /// Every row of the unit: rows the answer leaves out left the unit.
    Full,
    /// Rows that changed since the asked time: they are added or updated, none leaves.
    Delta,
}

/// A unit that stopped at its row limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Truncated {
    pub shown: usize,
    /// All rows the host has, where it says.
    pub total: Option<u64>,
}

/// A failure sorted by what happens next.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorKind {
    /// The host asks to wait: retried at the host's time, never counted as a failure.
    RateLimited,
    /// No answer (DNS, TLS, timeout, reset): retried.
    Network,
    /// 5xx or 408: retried.
    Server,
    /// 401, or a 403 that is no limit: the token is refused; the owner fixes it.
    Access,
    /// 404: the listing is gone or hidden from this token; the owner removes or fixes it.
    NotFound,
    /// The connection cannot list this (no token, a feature the host lacks, a request the host
    /// rejects, a local failure): tried again when the owner asks.
    Unsupported,
    /// The answer arrived whole and did not have the expected shape: asked again at the unit's
    /// interval, so a proxy's page in place of the list heals without a click.
    Decode,
}

impl ErrorKind {
    /// The kind of `error`. A limit is judged first: the gate turns a 429 and GitHub's limit 403s
    /// into [`ProviderError::RateLimited`], so a 403 left as a status is a refusal.
    pub fn of(error: &ProviderError) -> Self {
        match error {
            ProviderError::RateLimited { .. } | ProviderError::Status { status: 429, .. } => {
                ErrorKind::RateLimited
            }
            ProviderError::Status { status: 401 | 403, .. } => ErrorKind::Access,
            ProviderError::Status { status: 404, .. } => ErrorKind::NotFound,
            ProviderError::Status { status: 408 | 500..=599, .. } => ErrorKind::Server,
            ProviderError::Status { .. }
            | ProviderError::Unsupported(_)
            | ProviderError::Local(_)
            | ProviderError::HeadMoved => ErrorKind::Unsupported,
            ProviderError::Network(_) => ErrorKind::Network,
            ProviderError::Decode(_) => ErrorKind::Decode,
        }
    }
}

impl StateFilter {
    const NAMES: [(Self, &'static str); 4] = [
        (Self::Open, "open"),
        (Self::Merged, "merged"),
        (Self::Closed, "closed"),
        (Self::All, "all"),
    ];

    /// The short name a provider's unit ids carry ("open", "merged", "closed", "all").
    pub fn name(self) -> &'static str {
        Self::NAMES.iter().find(|(state, _)| *state == self).map_or("", |(_, name)| name)
    }

    /// The filter [`Self::name`] names.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::NAMES.iter().find(|(_, known)| *known == name).map(|(state, _)| *state)
    }

    /// Whether a list filtered by `self` lists a pull request in `state`.
    pub fn lists(self, state: PullRequestState) -> bool {
        match self {
            StateFilter::All => true,
            StateFilter::Open => state == PullRequestState::Open,
            StateFilter::Merged => state == PullRequestState::Merged,
            StateFilter::Closed => state == PullRequestState::Closed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ErrorKind;
    use crate::{ProviderError, PullRequestState, StateFilter};

    fn status(status: u16) -> ProviderError {
        ProviderError::Status { status, path: "/search".into(), body: String::new() }
    }

    /// A limit waits for the host's time; only a refusal asks the owner to sign in again.
    #[test]
    fn a_rate_limit_error_is_waiting_not_sign_in() {
        let limited =
            ProviderError::RateLimited { host: "github.com".into(), retry_after_secs: 60 };
        assert_eq!(ErrorKind::of(&limited), ErrorKind::RateLimited);
        assert_eq!(ErrorKind::of(&status(429)), ErrorKind::RateLimited);
        assert_eq!(ErrorKind::of(&status(403)), ErrorKind::Access, "a 403 the gate left alone");
        assert_eq!(ErrorKind::of(&status(401)), ErrorKind::Access);
        assert_eq!(ErrorKind::of(&status(404)), ErrorKind::NotFound);
        assert_eq!(ErrorKind::of(&status(408)), ErrorKind::Server);
        assert_eq!(ErrorKind::of(&status(502)), ErrorKind::Server);
        assert_eq!(ErrorKind::of(&status(422)), ErrorKind::Unsupported);
        assert_eq!(ErrorKind::of(&ProviderError::Network("reset".into())), ErrorKind::Network);
        assert_eq!(ErrorKind::of(&ProviderError::Decode("shape".into())), ErrorKind::Decode);
        let no_token = ProviderError::requires_token("Listing");
        assert_eq!(ErrorKind::of(&no_token), ErrorKind::Unsupported);
    }

    #[test]
    fn state_filters_list_their_states() {
        use PullRequestState::{Closed, Merged, Open};
        let listed = |filter: StateFilter| {
            [Open, Merged, Closed]
                .into_iter()
                .filter(|&state| filter.lists(state))
                .collect::<Vec<_>>()
        };
        assert_eq!(listed(StateFilter::Open), [Open]);
        assert_eq!(listed(StateFilter::Merged), [Merged]);
        assert_eq!(listed(StateFilter::Closed), [Closed]);
        assert_eq!(listed(StateFilter::All), [Open, Merged, Closed]);
    }
}
