//! The units of a GitHub pull request list ([`review_core::listing`]). A list is the set of units a
//! host answers on its own, so the owner's own rows land after one round trip, one owner that
//! fails keeps the others' rows, and a role switch in the overview's state Open reads the rows the
//! shared units already hold (the recipes below say where a role asks the host instead).
//!
//! The units, each with its request, its batch (units one load answers together), its node and
//! its row limit. A search unit in state Open pages to its limit; a search unit in any other state
//! lists the newest [`SETTLED_ROWS`] and no more, since a merged or closed list only grows. A repository
//! unit reads one page in every state ([`REPOSITORY_ROWS`]): a busy repository's first rows show
//! after one round trip, and one REST page of 100 open pull requests of a public repository
//! weighs 2.05 to 2.41 MB (seen by the lead on 2026-12-02). Only its merged or closed list
//! scans further, for its client-side filter. Every number named here is our own.
//!
//! | Unit id | Request | Batch | Node | Limit (Open / other states) |
//! |---|---|---|---|---|
//! | `mine:{role}:{state}` | GraphQL search `involves:@me`, `review-requested:@me` or `author:@me` | 1 | full | [`MAX_SEARCH_RESULTS`] / 100 |
//! | `mine:{role}:{owners}:{state}` | the same with the chosen owners' `org:` and `user:` qualifiers | 1 | full | the same |
//! | `login` | `GET /user`, once per session | 1 | - | no rows |
//! | `reach:{state}` | `GET /user`, every page of `GET /user/orgs`; with chosen owners only the login | 1 | - | no rows, the owner units it finds |
//! | `owner:{name}:{state}` | one search with the batch's `org:` and `user:` qualifiers, rows split by owner | [`SEARCH_BATCH`] | slim | [`OWNER_ROWS`] / 100 for the batch |
//! | `repo:{key}:{state}` | `GET /repos/{o}/{r}/pulls?state&sort=updated&direction=desc&per_page=100` | 1 | REST | [`REPOSITORY_ROWS`], one page / All the same; Merged and Closed 100 kept rows in at most [`SETTLED_SCAN_PAGES`] pages |
//! | `repo:{key}:{role}:{state}` | one search with the role and the batch's `repo:` qualifiers, rows split by repository | [`SEARCH_BATCH`] | full, first page 20 | [`ROLE_BATCH_ROWS`] / 100 for the batch |
//! | `repo:{key}:reviewed-by:{login}:{state}` | the same with `reviewed-by:{login}` (`@me` for the user) in place of the role | [`SEARCH_BATCH`] | full, first page 20 | the same |
//!
//! The recipes: what [`list`] names for a list ("login" is whether an answer named the signed-in
//! user's login in this process, "owners" whether the connection chose owners).
//!
//! | List | Filter | State, login | Owners | Units | Keep |
//! |---|---|---|---|---|---|
//! | overview | All | any | none | `mine:involved`, `mine:review`, `reach`, the owners the reach found | all |
//! | overview | All | any | chosen | `mine:involved:{owners}`, `mine:review:{owners}`, `reach` (login only), each chosen owner | all |
//! | overview | Created by me | Open, known | any | `mine:involved[:{owners}]` | authored by the login |
//! | overview | Created by me | Open, unknown | any | `mine:created[:{owners}]`, `login` | all |
//! | overview | Created by me | any other state | any | `mine:created[:{owners}]` | all |
//! | overview | Review requested | any | any | `mine:review[:{owners}]` | all |
//! | repository, Favorites | All | any | any | `repo:{key}` each | all |
//! | repository page | All, "Reviewed by" a person | any | any | `repo:{key}`, `repo:{key}:reviewed-by:{login}` | all |
//! | repository, Favorites | Created by me, Review requested | any | any | `repo:{key}:{role}` each | all |
//! | any | any, no token | - | any | `repo:{key}` each; the overview `mine:involved`, which fails with the search's refusal without a request | all |
//!
//! "Repository" is the repository page, the overview's repository filter and each starred
//! repository of the Favorites lane alike.
//!
//! - The repository page's "Reviewed by" filter (`ListAsk::reviewed_by`): the REST rows name only
//!   the pending requests, so a pull request whose review is in would match only while some search
//!   happened to name it at its current update time. The page's plan therefore adds the person's
//!   search (documented: `reviewed-by:USERNAME` "finds pull requests reviewed by a particular user"),
//!   whose full node names every reviewer with their vote; the page narrows the rows of both units
//!   to the person on the client. Its unit names the login, so each person is a unit of its own,
//!   and the list plans again when the filter changes (`cv_runtime::lists`,
//!   `ListStore::replan_repository_pages`). "Created by" and "Anyone" add nothing: a REST row names
//!   its author. Without a token the search is closed and the page keeps its REST unit alone.
//!
//! - The roles (documented: searching-issues-and-pull-requests, also on GitHub Enterprise Server: "find
//!   issues and pull requests you have created or have interacted with by following the desired
//!   qualifier with @me"; `involves` is "a logical OR between the author, assignee, mentions, and
//!   commenter qualifiers", `review-requested:USERNAME` "matches pull requests where a specific
//!   person is requested for review"). "Review requested" is `mine:review`, "All" is it,
//!   `mine:involved`, `reach` and the owner units. "Created by me" in state Open keeps the rows of
//!   `mine:involved` its login wrote: that shared unit pages to the host's search cap, so it holds
//!   the user's rows, and a switch from "All" sends nothing. In every other state, and in a
//!   repository in every state, "Created by me" asks the host (`author:@me`): a unit there lists
//!   one cut of everyone's rows (the newest [`SETTLED_ROWS`], or one REST page), and the user's own
//!   rows among them are a part of that cut, not their list.
//! - A connection that chose owners lists nothing outside them: its role searches carry the
//!   owners' qualifiers, and their ids name the owners, so rows of a narrowed and an unnarrowed
//!   search never share a unit.
//! - The login: the keep rule of the overview's "Created by me" in state Open needs it, so until an
//!   answer named it in this process that list asks `author:@me` (`mine:created`) and also names
//!   the `login` unit: one `GET /user` with no rows, failing alone, answered from memory once
//!   known. That plan is not final: it awaits the `login` unit (`Listed::awaits`). Once the login
//!   is known its plan is the shared recipe (`mine:involved` kept by author), and the lists replace
//!   the list's recipe with it once, a list planned before the login included, in the frame after
//!   the `login` unit answered. A recipe a start restored stays until then and takes the `login`
//!   unit beside its own (in memory only: no saved list names it), so a start in "Created by me"
//!   learns the login although its restored recipe is the shared one. Every other plan needs no
//!   login and is final. The login lives in memory only: each start learns it again, and a saved
//!   connection (a new token can be another account's) learns it once more. A stated limit: a
//!   start in the overview's "Created by me" in state Open without a usable saved recipe (a new
//!   connection, the first start after an update that raised the unit files' version) sends the
//!   early search (`author:@me`) once, and drops its answer when the user answers first.
//! - A restored recipe of an earlier build is replaced in the first frame: the lists plan every
//!   restored list once per run (`Planned::Not` in `cv-runtime`), and a final plan replaces it.
//! - "Review requested" inside repositories always searches: the search drops a request once the
//!   review is in (documented: "Requested reviewers are no longer listed in the search results after
//!   they review a pull request") and matches a request through a team (documented: only
//!   `user-review-requested:@me` is the one "directly been asked to review"). The REST rows name no
//!   team member and no reviewer whose review is in, so no keep rule on them can tell it.
//! - Batches. The engine fills one load with up to [`SEARCH_BATCH`] owner or repository role
//!   units, and [`load`] asks each role and state of them as one search. Repeated `org:`, `user:`
//!   and `repo:` qualifiers widen a search to any of them (not tested against github.com: the
//!   search page documents each qualifier alone; the release before the list units grouped
//!   repositories this way). A search refused as a whole with a validation error (a repository or
//!   owner the token cannot see) asks each unit of the batch alone in the same load, so one bad
//!   unit fails alone, and the client keeps the refused unit out of the group: for
//!   `ALONE_TTL` (ten minutes, ours) it answers its refusal without a request, also when the
//!   engine asks a unit that failed in a mixed batch alone once more, then it is asked alone once.
//!   The load after the first is one grouped search for the batch; the first is one grouped
//!   search, one per unit, nothing more. A grouped search with a row no unit owns (a repository or
//!   owner renamed or moved: the host answers with the new name, (not tested)) asks each unit
//!   alone the same way, and the unit whose own rows carry another name is asked alone from then
//!   on, every row its own, until they carry its name again: one search more per load. A batch
//!   cut at its limit makes each of its units say `Truncated` with its own rows and no total; a
//!   unit alone in its search takes all its rows and the search's `issueCount` as its total.
//! - A `mine:` unit with chosen owners looks their kinds up side by side, one lookup per owner
//!   shared with the owner units of the same load. An owner whose lookup fails is left out of the
//!   search (its `owner:` unit, in "All", says why); the unit fails only when no owner is left. A
//!   search refused as a whole asks each owner alone and merges what answered.
//! - Owners. Thirteen owners (twelve organizations and the own account) are two owner searches per
//!   load of the overview (ten and three), each one to three pages and, after more than one, its
//!   first page once more, beside two role searches and the reach's two REST requests: a count per
//!   load that needs no spacing between searches. A search carries the owner units of one batch,
//!   ten owners (`SEARCH_BATCH`); the engine's in-flight bound for owner units (three, `cv-runtime`)
//!   bounds the searches, not their owners: at most three owner searches fly at a time and the next
//!   goes out when one landed. The walkthrough `list_walkthroughs::scale` of `review-app` observes
//!   this with 41 owners: searches of ten owners, at most three in flight. An organization blocked by
//!   single sign-on says so on its own unit (`access`); an organization the search could not name
//!   says so on every unit of its batch. A token that cannot list its organizations (`GET
//!   /user/orgs` answers 403, or an empty list to a fine-grained token, (documented) "List organizations
//!   for the authenticated user") makes the reach say so with the way out (`owners.rs`). Its answer
//!   is then a delta, so the organizations an earlier answer found stay; otherwise it is full, and
//!   the list drops an organization the reach no longer names, with its rows.
//! - Repositories list through the conditional cache (a page answered 304 brings its cached
//!   body). Their rows carry neither checks nor votes: rows on screen get both through
//!   `row_statuses`. A full search unit brings its rows' statuses with them
//!   (`UnitRows::statuses`).
//! - Rows: what a unit's rows report ([`Reports`]) follows its node. The full node (a `mine:` unit,
//!   a repository role or reviewer unit) reports the head commit's rollup, the line counts and
//!   every reviewer with their vote (`mapping::search`: `from_search` over the review requests and
//!   both review lists). The slim node (an owner unit) reports the rollup and the line counts and
//!   no reviewer. A REST row (a `repo:{key}` unit) names only the pending requests
//!   (`requested_reviewers`, `requested_teams`, no reviews: `ReviewerReport::Requested`) and
//!   carries neither a rollup nor line counts (the listing has no `additions`). Both nodes name
//!   the author by the profile name (`identity::actor` reads `name`); a REST row names the account
//!   by login only (its user object has no `name`, `dto::user`), so it does not report the
//!   author's name (`author_name`) and a row both kinds list keeps the searches' author. `login`
//!   and `reach` list no rows.
//! - Whether a unit says `Truncated` is decided by whether the host named a further page when the
//!   walk stopped (a search also by `issueCount` at its limit), never by the row count alone.
//!
//! The ids name kind, owner or repository and state, so a unit always goes through the request
//! it names. Every load answers its units on their own, the independent ones side by side.

mod batch;
mod search;

use futures_util::FutureExt as _;
use futures_util::future::{self, BoxFuture, join_all};
use review_core::http::Api;
use review_core::listing::{
    AnswerKind, Keep, ListAsk, ListUnit, Listed, Rank, Reports, ReviewedBy, ReviewerReport,
    Truncated, UnitAnswer, UnitId, UnitKind, UnitRequest, UnitRows,
};
use review_core::{ProviderError, PullRequestScope, Result, StateFilter};

use self::search::{MAX_SEARCH_RESULTS, Node, Search};
use crate::client::GitHubClient;
use crate::owners;

/// Rows an owner batch lists at most in state Open: our own number.
pub(crate) const OWNER_ROWS: usize = 300;

/// Rows a repository unit lists in every state, the newest: our own number, one REST page, so a
/// busy repository's first rows show after one round trip. Seen by the lead on 2026-12-02:
/// one REST page of 100 open pull requests of a public repository is 2.05 to 2.41 MB.
pub(crate) const REPOSITORY_ROWS: usize = 100;

/// Rows a batch of repository role units lists at most in state Open: our own number.
pub(crate) const ROLE_BATCH_ROWS: usize = 300;

/// Rows a unit lists in any state but Open: the newest ones, our own number.
pub(crate) const SETTLED_ROWS: usize = 100;

/// Pages a repository unit scans at most for its client-side merged or closed filter: our own.
pub(crate) const SETTLED_SCAN_PAGES: usize = 5;

/// Owner or repository role units one load answers with one search: our own number.
pub(crate) const SEARCH_BATCH: usize = 10;

/// What a unit's id names.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Spec {
    /// `mine:{role}`: the owner's role across the host, or across the chosen `owners`.
    Mine {
        role: Role,
        owners: Vec<String>,
        state: StateFilter,
    },
    /// The signed-in user's login alone.
    Login,
    Reach {
        state: StateFilter,
    },
    Owner {
        name: String,
        state: StateFilter,
    },
    /// A repository's own list through REST.
    Repository {
        key: String,
        state: StateFilter,
    },
    /// The owner's role inside one repository, searched.
    RepositoryRole {
        key: String,
        role: PullRequestScope,
        state: StateFilter,
    },
    /// The pull requests of one repository a person reviewed (`login`, `@me` for the user),
    /// searched: the repository page's "Reviewed by" filter.
    RepositoryReviewedBy {
        key: String,
        login: String,
        state: StateFilter,
    },
}

/// What a reviewed-by unit's id names between its repository and its login.
const REVIEWED_BY: &str = ":reviewed-by:";

/// The roles a `mine:` unit searches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    Involved,
    Review,
    Created,
}

impl Role {
    const NAMES: [(Self, &'static str); 3] =
        [(Self::Involved, "involved"), (Self::Review, "review"), (Self::Created, "created")];

    fn name(self) -> &'static str {
        Self::NAMES.iter().find(|(role, _)| *role == self).map_or("", |(_, name)| name)
    }

    fn from_name(name: &str) -> Option<Self> {
        Self::NAMES.iter().find(|(_, known)| *known == name).map(|(role, _)| *role)
    }

    fn qualifier(self) -> &'static str {
        match self {
            Self::Involved => "involves:@me",
            Self::Review => "review-requested:@me",
            Self::Created => "author:@me",
        }
    }
}

/// The qualifier of a role inside a repository; nothing for the repository's whole list.
fn role_qualifier(role: PullRequestScope) -> &'static str {
    match role {
        PullRequestScope::CreatedByMe => Role::Created.qualifier(),
        PullRequestScope::ReviewRequested => Role::Review.qualifier(),
        PullRequestScope::Visible | PullRequestScope::Repository => "",
    }
}

/// The search qualifier of the pull requests `login` reviewed (documented: `reviewed-by:USERNAME`).
fn reviewed_by_qualifier(login: &str) -> String {
    format!("reviewed-by:{login}")
}

/// The login a search names `person` by: `@me` for the signed-in user.
fn login_of(person: &ReviewedBy) -> &str {
    match person {
        ReviewedBy::Me => "@me",
        ReviewedBy::Login(login) => login,
    }
}

/// The rows a unit in `state` lists at most when it lists `open` rows in Open.
fn limit(state: StateFilter, open: usize) -> usize {
    if state == StateFilter::Open { open } else { SETTLED_ROWS }
}

impl Spec {
    fn id(&self) -> UnitId {
        let id = match self {
            Self::Mine { role, owners, state } if owners.is_empty() => {
                format!("mine:{}:{}", role.name(), state.name())
            }
            Self::Mine { role, owners, state } => {
                format!("mine:{}:{}:{}", role.name(), owners.join(","), state.name())
            }
            Self::Login => "login".to_owned(),
            Self::Reach { state } => format!("reach:{}", state.name()),
            Self::Owner { name, state } => format!("owner:{name}:{}", state.name()),
            Self::Repository { key, state } => format!("repo:{key}:{}", state.name()),
            Self::RepositoryRole { key, role, state } => {
                format!("repo:{key}:{}:{}", role.name(), state.name())
            }
            Self::RepositoryReviewedBy { key, login, state } => {
                format!("repo:{key}{REVIEWED_BY}{login}:{}", state.name())
            }
        };
        UnitId::new(&id)
    }

    /// The spec `id` names; `None` for an id this provider did not make.
    fn parse(id: &UnitId) -> Option<Self> {
        if id.as_str() == "login" {
            return Some(Self::Login);
        }
        let (kind, rest) = id.as_str().split_once(':')?;
        let (rest, state) = rest.rsplit_once(':').unwrap_or(("", rest));
        let state = StateFilter::from_name(state)?;
        match kind {
            "mine" => {
                let (role, owners) = rest.split_once(':').unwrap_or((rest, ""));
                let owners: Vec<String> = owners.split(',').map(str::to_owned).collect();
                let owners = if owners == [""] { Vec::new() } else { owners };
                if owners.iter().any(String::is_empty) {
                    return None;
                }
                Some(Self::Mine { role: Role::from_name(role)?, owners, state })
            }
            "reach" if rest.is_empty() => Some(Self::Reach { state }),
            "owner" if !rest.is_empty() => Some(Self::Owner { name: rest.to_owned(), state }),
            "repo" if rest.contains(REVIEWED_BY) => {
                let (key, login) = rest.split_once(REVIEWED_BY)?;
                let is_named = !key.is_empty() && !login.is_empty() && !login.contains(':');
                is_named.then(|| Self::RepositoryReviewedBy {
                    key: key.to_owned(),
                    login: login.to_owned(),
                    state,
                })
            }
            "repo" => match rest.rsplit_once(':') {
                Some((key, role)) => {
                    let role = PullRequestScope::from_name(role)?;
                    Some(Self::RepositoryRole { key: key.to_owned(), role, state })
                }
                None if !rest.is_empty() => Some(Self::Repository { key: rest.to_owned(), state }),
                None => None,
            },
            _ => None,
        }
    }

    fn unit(&self, rank: Rank) -> ListUnit {
        let (label, api, kind, repository, batch) = match self {
            Self::Mine { role, .. } => {
                let label = match role {
                    Role::Involved => "Involving you",
                    Role::Review => "Review requested",
                    Role::Created => "Created by me",
                };
                (label.to_owned(), Api::GraphQl, UnitKind::Role, None, 1)
            }
            Self::Login => ("Your account".to_owned(), Api::Rest, UnitKind::Reach, None, 1),
            Self::Reach { .. } => {
                ("Your organizations".to_owned(), Api::Rest, UnitKind::Reach, None, 1)
            }
            Self::Owner { name, .. } => {
                (name.clone(), Api::GraphQl, UnitKind::Owner, None, SEARCH_BATCH)
            }
            Self::Repository { key, .. } => {
                (key.clone(), Api::Rest, UnitKind::Repository, Some(key.clone()), 1)
            }
            Self::RepositoryRole { key, .. } | Self::RepositoryReviewedBy { key, .. } => {
                (key.clone(), Api::GraphQl, UnitKind::Repository, Some(key.clone()), SEARCH_BATCH)
            }
        };
        ListUnit {
            id: self.id(),
            label,
            rank,
            api,
            kind,
            repository,
            batch,
            reports: self.reports(),
        }
    }

    /// What the unit's rows report (module doc, Rows).
    fn reports(&self) -> Reports {
        match self {
            Self::Mine { .. } | Self::RepositoryRole { .. } | Self::RepositoryReviewedBy { .. } => {
                Reports {
                    checks: true,
                    line_counts: true,
                    reviewers: ReviewerReport::WithVotes,
                    author_name: true,
                }
            }
            Self::Owner { .. } => Reports {
                checks: true,
                line_counts: true,
                reviewers: ReviewerReport::Unreported,
                author_name: true,
            },
            Self::Repository { .. } => {
                Reports { reviewers: ReviewerReport::Requested, ..Reports::NOTHING }
            }
            Self::Login | Self::Reach { .. } => Reports::NOTHING,
        }
    }
}

/// The units of `ask` on `client`'s connection, without a request (see the module doc). Only the
/// overview's "Created by me" in state Open names the `login` unit while the login is unknown, and
/// awaits it: once the login is known its plan is the shared one, and the lists take it once
/// (`Listed::awaits`). Every other plan is final.
pub(crate) fn list(client: &GitHubClient, ask: &ListAsk) -> Listed {
    let state = ask.state;
    let has_token = client.has_token();
    if !ask.repositories.is_empty() || ask.scope == PullRequestScope::Repository {
        let repositories = if ask.repositories.is_empty() {
            ask.repository.iter().cloned().collect::<Vec<_>>()
        } else {
            ask.repositories.clone()
        };
        let mut units = in_repositories(&repositories, ask.scope, state, has_token);
        // The repository page's "Reviewed by": the person's search, which needs a token.
        let is_page = has_token && ask.scope == PullRequestScope::Repository;
        if let Some(person) = ask.reviewed_by.as_ref().filter(|_| is_page) {
            let login = login_of(person);
            units.extend(repositories.iter().map(|key| {
                let spec =
                    Spec::RepositoryReviewedBy { key: key.clone(), login: login.to_owned(), state };
                spec.unit(Rank::Favorite)
            }));
        }
        return Listed { units, keep: Keep::All, awaits: Vec::new() };
    }
    if !has_token {
        // The search needs a token: the overview's unit fails with its refusal, sending nothing.
        let mine = Spec::Mine { role: Role::Involved, owners: Vec::new(), state };
        return Listed { units: vec![mine.unit(Rank::Mine)], keep: Keep::All, awaits: Vec::new() };
    }
    let login = client.login();
    let needs_login =
        ask.scope == PullRequestScope::CreatedByMe && state == StateFilter::Open && login.is_none();
    let (mut units, keep) = overview(client, ask, login);
    let mut awaits = Vec::new();
    if needs_login {
        units.push(Spec::Login.unit(Rank::Mine));
        awaits.push(Spec::Login.id());
    }
    Listed { units, keep, awaits }
}

/// The overview's units with a token, and what the list keeps of their rows.
fn overview(client: &GitHubClient, ask: &ListAsk, login: Option<String>) -> (Vec<ListUnit>, Keep) {
    let state = ask.state;
    let owners: Vec<String> = chosen_owners(client).collect();
    let mine = |role: Role| Spec::Mine { role, owners: owners.clone(), state }.unit(Rank::Mine);
    match (ask.scope, login) {
        (PullRequestScope::CreatedByMe, Some(login)) if state == StateFilter::Open => {
            (vec![mine(Role::Involved)], Keep::AuthoredBy(login))
        }
        (PullRequestScope::CreatedByMe, _) => (vec![mine(Role::Created)], Keep::All),
        (PullRequestScope::ReviewRequested, _) => (vec![mine(Role::Review)], Keep::All),
        // "All": the roles, the reach and the chosen owners.
        _ => {
            let roles = [mine(Role::Involved), mine(Role::Review)];
            let reach = Spec::Reach { state }.unit(Rank::Mine);
            let chosen = owners.iter().map(|name| Spec::Owner { name: name.clone(), state });
            let units = roles.into_iter().chain([reach]);
            (units.chain(chosen.map(|spec| spec.unit(Rank::Rest))).collect(), Keep::All)
        }
    }
}

/// The units of `repositories`, all rows kept: each one's REST list, or under a role its search
/// (batched), since a role's rows among one REST page of everyone's are a cut, not the role's
/// list. Without a token the role is not applied (the search is closed, REST cannot tell it).
/// Every one is `Favorite`, for the repository page as for a star: one unit id, one description
/// (`Rank`); the store counts it `Named` while a shown lease names its repository.
fn in_repositories(
    repositories: &[String],
    role: PullRequestScope,
    state: StateFilter,
    has_token: bool,
) -> Vec<ListUnit> {
    let searches = has_token && !role_qualifier(role).is_empty();
    let spec = |key: &String| {
        if searches {
            Spec::RepositoryRole { key: key.clone(), role, state }
        } else {
            Spec::Repository { key: key.clone(), state }
        }
    };
    repositories.iter().map(|key| spec(key).unit(Rank::Favorite)).collect()
}

/// The owners the connection chose ("Everything this token can see" chooses none).
fn chosen_owners(client: &GitHubClient) -> impl Iterator<Item = String> + '_ {
    let chosen = client.connection().organizations.iter().map(|owner| owner.trim());
    chosen.filter(|owner| !owner.is_empty()).map(str::to_owned)
}

/// Answers every unit of `requests` in their order: owner and repository role units of one role
/// and state as one search each, every other unit on its own, all side by side.
pub(crate) async fn load(client: &GitHubClient, requests: &[UnitRequest]) -> Vec<UnitAnswer> {
    let mut alone: Vec<(&UnitRequest, BoxFuture<'_, Result<UnitRows>>)> = Vec::new();
    let mut groups: Vec<batch::Group> = Vec::new();
    let mut group = |key: batch::Key, scope: String, request| {
        if let Some(group) = groups.iter_mut().find(|group| group.key == key) {
            group.add(scope, request);
        } else {
            let mut group = batch::Group::new(key);
            group.add(scope, request);
            groups.push(group);
        }
    };
    for request in requests {
        let Some(spec) = Spec::parse(&request.unit.id) else {
            alone.push((request, future::ready(Err(unknown(request))).boxed()));
            continue;
        };
        let single = match spec {
            Spec::Mine { role, owners, state } => {
                mine(client, role, owners, state, request).boxed()
            }
            Spec::Login => login(client).boxed(),
            Spec::Reach { state } => reach(client, state).boxed(),
            Spec::Repository { key, state } => repository(client, key, state).boxed(),
            Spec::Owner { name, state } => {
                group(batch::Key::Owners { state }, name, request);
                continue;
            }
            Spec::RepositoryRole { key, role, state } => {
                let qualifier = role_qualifier(role).to_owned();
                group(batch::Key::Repositories { qualifier, state }, key, request);
                continue;
            }
            Spec::RepositoryReviewedBy { key, login, state } => {
                let qualifier = reviewed_by_qualifier(&login);
                group(batch::Key::Repositories { qualifier, state }, key, request);
                continue;
            }
        };
        alone.push((request, single));
    }
    let singles = join_all(alone.into_iter().map(|(request, single)| async move {
        UnitAnswer { unit: request.unit.id.clone(), outcome: single.await }
    }));
    let grouped = join_all(groups.iter().map(|group| group.answer(client)));
    let (singles, grouped) = future::join(singles, grouped).await;
    let mut answers: Vec<UnitAnswer> =
        singles.into_iter().chain(grouped.into_iter().flatten()).collect();
    let order = |answer: &UnitAnswer| {
        requests.iter().position(|request| request.unit.id == answer.unit).unwrap_or(usize::MAX)
    };
    answers.sort_by_key(order);
    answers
}

/// A `mine:` unit: its role across the host, or across the chosen owners whose kind is known. An
/// owner whose lookup failed is left out (its own `owner:` unit says why); the unit fails only
/// when no owner is left. A search the host refuses as a whole for one of several owners asks
/// each owner alone and merges what answered.
async fn mine(
    client: &GitHubClient,
    role: Role,
    owners: Vec<String>,
    state: StateFilter,
    request: &UnitRequest,
) -> Result<UnitRows> {
    client.require_token("Listing pull requests across repositories")?;
    let kinds = join_all(owners.iter().map(|owner| owners::owner_kind(client, owner))).await;
    let mut qualifiers = Vec::new();
    let mut lookup_error = None;
    for (owner, kind) in owners.iter().zip(kinds) {
        match kind {
            Ok(kind) => qualifiers.push(kind.search_qualifier(owner)),
            Err(error) => lookup_error = lookup_error.or(Some(error)),
        }
    }
    if let Some(error) = lookup_error.filter(|_| qualifiers.is_empty()) {
        return Err(error);
    }
    let search = |qualifiers: Vec<String>| async move {
        let terms: Vec<&str> = std::iter::once(role.qualifier())
            .chain(qualifiers.iter().map(String::as_str))
            .collect();
        let query = search::query(state, &terms);
        let search = Search {
            query: &query,
            node: Node::Full,
            limit: limit(state, MAX_SEARCH_RESULTS),
            first_page: None,
            page_size: request.page_size,
        };
        search::pages(client, search).await
    };
    let found = match search(qualifiers.clone()).await {
        Err(error) if search::is_refused_as_a_whole(&error) && qualifiers.len() > 1 => {
            let each = join_all(qualifiers.into_iter().map(|one| search(vec![one]))).await;
            let (answered, refused): (Vec<_>, Vec<_>) = each.into_iter().partition(Result::is_ok);
            if answered.is_empty() {
                return Err(refused.into_iter().find_map(Result::err).unwrap_or(error));
            }
            search::merge(answered.into_iter().filter_map(Result::ok).collect())
        }
        found => found?,
    };
    let access = found.access(client);
    let shown = found.rows.len();
    Ok(UnitRows {
        truncated: found.has_more.then_some(Truncated { shown, total: found.matched }),
        page_size: found.page_size,
        access,
        statuses: found.statuses,
        ..UnitRows::full(found.rows)
    })
}

/// The `login` unit: no rows, the login learned.
async fn login(client: &GitHubClient) -> Result<UnitRows> {
    client.require_token("Reading your account")?;
    owners::login(client).await?;
    Ok(UnitRows::full(Vec::new()))
}

/// A `repo:{key}` unit: the repository's REST list.
async fn repository(client: &GitHubClient, key: String, state: StateFilter) -> Result<UnitRows> {
    let walk = super::list_repository(client, &key, state).await?;
    let shown = walk.items.len();
    Ok(UnitRows {
        truncated: walk.has_more.then_some(Truncated { shown, total: None }),
        ..UnitRows::full(walk.items)
    })
}

fn unknown(request: &UnitRequest) -> ProviderError {
    ProviderError::Local(format!("GitHub lists no unit {}.", request.unit.id))
}

/// The owners the token reaches as units of `state`; with chosen owners only the login. A full
/// answer names every owner, so the list store drops an organization it no longer names. When the
/// organizations could not be listed (`owners::Unlisted`) the answer is a delta: the own account is
/// added and the organizations found before stay, since a token that cannot list them can often
/// still search them; the access problem says what to do. The same holds when single sign-on hid an
/// organization whose name could not be looked up: it is in no unit the answer names. The page
/// bound of `owners::organizations` (5,000 organizations, our own number) is not reported, so a
/// list cut there still answers in full.
async fn reach(client: &GitHubClient, state: StateFilter) -> Result<UnitRows> {
    client.require_token("Listing your organizations")?;
    if chosen_owners(client).next().is_some() {
        owners::login(client).await?;
        return Ok(UnitRows::full(Vec::new()));
    }
    let reach = owners::reach(client).await?;
    let named = reach.blocked.iter().filter_map(|blocked| blocked.login.clone());
    let names =
        std::iter::once(reach.login.clone()).chain(reach.organizations.clone()).chain(named);
    let found = names.map(|name| Spec::Owner { name, state }.unit(Rank::Rest)).collect();
    let unnamed = reach.blocked.iter().any(|blocked| blocked.login.is_none());
    let kind =
        if reach.unlisted.is_some() || unnamed { AnswerKind::Delta } else { AnswerKind::Full };
    Ok(UnitRows { found, kind, access: reach.problem(client), ..UnitRows::full(Vec::new()) })
}

#[cfg(test)]
mod tests;
