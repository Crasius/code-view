//! The units of an Azure DevOps pull request list ([`review_core::listing`]). A list is the set of
//! units the host answers on its own, so one project that fails keeps the other projects' rows,
//! the first rows show after one round trip per project, and a role switch reads the rows the
//! shared project units already hold.
//!
//! Every request is a documented one (\[docs\], REST 7.1):
//!
//! - "Repositories - List", `GET {org}/_apis/git/repositories`: "Retrieve git repositories"; the
//!   project path segment is optional (the page's sample request leaves it out), each
//!   `GitRepository` names its `project`, the scope is `vso.code` (Code: Read, which the token
//!   guide asks for anyway), and no `$top`, `$skip` or continuation is documented
//!   (<https://learn.microsoft.com/en-us/rest/api/azure/devops/git/repositories/list?view=azure-devops-rest-7.1>).
//!   The projects of an organization are the projects of its repositories: a project without a
//!   git repository has no pull request to list. "Projects - List" is not used: it needs
//!   `vso.project`, a scope the token guide does not ask for. One request answers every
//!   repository (\[untested\] whether a host cuts a very long list; nothing names a cut). The
//!   ignored live check `tests/api/lists_live.rs` reads a public organization this way.
//! - "Pull Requests - Get Pull Requests By Project", `GET {org}/{project}/_apis/git/pullrequests`:
//!   "Retrieve all pull requests matching a specified criteria", with `searchCriteria.status`
//!   ("Defaults to Active if unset"), `searchCriteria.creatorId` ("created by this identity"),
//!   `searchCriteria.reviewerId` ("have this identity as a reviewer"), `$top` ("The number of pull
//!   requests to retrieve", no maximum stated) and `$skip` ("to retrieve results 101-150, set top
//!   to 50 and skip to 100"); the project is a required path segment
//!   (<https://learn.microsoft.com/en-us/rest/api/azure/devops/git/pull-requests/get-pull-requests-by-project?view=azure-devops-rest-7.1>).
//!   A list entry carries `createdBy` and `reviewers` (the page's sample); `isDraft` and `labels`
//!   are in the schema, not in the sample (\[untested\] that the list fills them).
//! - "Pull Requests - Get Pull Requests", the same below `git/repositories/{repository}`.
//!
//! The units, each with its request and its row limit (every number here is our own):
//!
//! | Unit id | Request | Kind | Limit |
//! |---|---|---|---|
//! | `projects:{org}:{state}` | "Repositories - List", one request, kept [`PROJECTS_TTL`] | reach | no rows; a `project:` unit per project |
//! | `projects:{org}:{role}:{state}` | the same | reach | no rows; a `project:` unit per project, and a `project:…:{role}` unit per project whose listing was cut or has not answered in this state yet |
//! | `projects:{org}:{role}:each:{state}` | the same | reach | no rows; a `project:…:{role}` unit per project |
//! | `project:{org}/{project}:{state}` | the project's list, `$top=100` | project | one page of [`PAGE_ROWS`] |
//! | `project:{org}/{project}:{role}:{state}` | the same with `creatorId` or `reviewerId` | project | pages of [`PAGE_ROWS`] to [`ROLE_ROWS`] |
//! | `repo:{key}:{state}` | the repository's list, `$top=100` | repository | one page of [`PAGE_ROWS`] |
//! | `repo:{key}:{role}:{state}` | the same with `creatorId` or `reviewerId` | repository | pages of [`PAGE_ROWS`] to [`ROLE_ROWS`] |
//!
//! The recipes ("login" is whether a `connectionData` answer named the signed-in user's login in
//! this process):
//!
//! | List | Filter | Login | Units | Keep |
//! |---|---|---|---|---|
//! | overview | All | any | `projects:{org}` each organization, the projects it found | all |
//! | overview | Created by me, Review requested | known | `projects:{org}:{role}`, the projects (shared with All) and the role units of projects not known whole | authored by, or review requested of, the login |
//! | overview | Created by me, Review requested | unknown | `projects:{org}:{role}:each`, a role unit per project | all |
//! | repository, Favorites | All | any | `repo:{key}` each | all |
//! | repository, Favorites | a role | known | `repo:{key}` each, and `repo:{key}:{role}` for one not known whole | the login's |
//! | repository, Favorites | a role | unknown | `repo:{key}:{role}` each | all |
//!
//! - Roles are derived: a project unit lists every pull request of its state with its author and
//!   reviewers, so "Created by me" keeps the rows the login wrote and "Review requested" the rows
//!   that name it as a reviewer, and a role switch sends nothing. Only where a project or
//!   repository is not known whole (its listing said `Truncated`, or has not answered in this
//!   state in this process) does its role list ask the host with `creatorId` or `reviewerId` as
//!   well, since rows past a cut may hold the user's. So a role list opened before "All" asks
//!   both units of each project on its first load; once a listing answered whole, its role unit
//!   leaves at the reach's next load (a repository's when its card names its units again). A login
//!   is compared without case with the rows' `uniqueName` (\[untested\] that `connectionData`'s
//!   account is the same string; with no login the role units ask the host instead).
//! - A connection lists only the organizations it names; there is no unit outside them.
//! - Cuts. The host names no total and no next page (\[docs\], the response is the array and
//!   `count`), so a full page is the sign of more: a unit whose last page was full says
//!   `Truncated` with no total, also a project with exactly [`PAGE_ROWS`] pull requests, where
//!   nothing is cut (\[untested\] whether the host offers a cheaper sign).
//! - Order. No order is documented; the page's sample lists the newest created first
//!   (\[untested\] as a rule), and the rows are sorted newest created first here either way. A role
//!   unit that walks more than one page may skip a row that moved forward during the walk (a row
//!   before its position left the list), so after such a walk it asks the first page once more;
//!   a row skipped further on comes back at the next load. A row that moved back (one created
//!   during the walk) comes twice and is kept once.
//! - No `ETag` and no changed-since parameter are documented: every answer is `Full`, and the
//!   activity window is not applied (rows carry no update time).
//! - A unit asks nothing beyond its listing; checks and votes of rows on screen come through the
//!   row statuses. The engine keeps at most two project units of a connection in flight
//!   (`cv-runtime`, `policy/cross.rs`); the gate honours `Retry-After` and `X-RateLimit-*`
//!   (\[docs\] <https://learn.microsoft.com/en-us/azure/devops/integrate/concepts/rate-limits?view=azure-devops>:
//!   "Honor the Retry-After header", "track X-RateLimit-Remaining and X-RateLimit-Limit").

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use futures_util::future::join_all;
use review_core::http::Api;
use review_core::listing::{
    Keep, ListAsk, ListUnit, Listed, Rank, Truncated, UnitAnswer, UnitId, UnitKind, UnitRequest,
    UnitRows,
};
use review_core::{ProviderError, PullRequestScope, PullRequestSummary, Result, StateFilter};

use crate::client::{Client, RepoKey};
use crate::dto::ValueList;
use crate::dto::pull_request::{PullRequest, state_filter_to_ado};
use crate::dto::repository::Repository;
use crate::identity::CurrentUsers;

/// Rows one page asks for (`$top`), and all a project or repository unit lists: our own number.
pub(crate) const PAGE_ROWS: usize = 100;

/// Rows a role unit of a cut project or repository lists at most: our own number.
pub(crate) const ROLE_ROWS: usize = 1_000;

/// How long an organization's project names are reused before "Repositories - List" is asked
/// again: our own number.
pub(crate) const PROJECTS_TTL: Duration = Duration::from_mins(10);

/// What the provider keeps between loads: each organization's project names with the time they
/// were read, and for each listing that answered in this process whether its last answer was cut.
/// Two loads that need the same names at the same time share one request through the client,
/// which joins identical GETs in flight (`Client::fetch`).
#[derive(Default)]
pub(crate) struct Memory {
    projects: Mutex<HashMap<String, ReadProjects>>,
    cut: Mutex<HashMap<String, bool>>,
}

/// An organization's project names and when they were read.
type ReadProjects = (Instant, Arc<[String]>);

impl Memory {
    /// Whether the role unit of `place` is needed: its listing was cut, or has not answered in
    /// `state` yet, so its rows may not hold all of the user's.
    fn asks_role(&self, place: &Place, state: StateFilter) -> bool {
        lock(&self.cut).get(&cut_key(place, state)).is_none_or(|is_cut| *is_cut)
    }

    fn note_cut(&self, place: &Place, state: StateFilter, is_cut: bool) {
        lock(&self.cut).insert(cut_key(place, state), is_cut);
    }

    /// `organization`'s project names, read again once [`PROJECTS_TTL`] passed.
    async fn projects(&self, client: &Client, organization: &str) -> Result<Arc<[String]>> {
        let kept = lock(&self.projects).get(organization).cloned();
        if let Some((_, names)) = kept.filter(|(read, _)| read.elapsed() < PROJECTS_TTL) {
            return Ok(names);
        }
        let names = list_projects(client, organization).await?;
        lock(&self.projects).insert(organization.to_owned(), (Instant::now(), Arc::clone(&names)));
        Ok(names)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn cut_key(place: &Place, state: StateFilter) -> String {
    let place = match place {
        Place::Project { organization, project } => format!("project:{organization}/{project}"),
        Place::Repository(key) => format!("repo:{key}"),
    };
    format!("{place}:{}", state.name())
}

/// The projects that hold a git repository in `organization`, in the host's order, each once:
/// one "Repositories - List" (module doc).
async fn list_projects(client: &Client, organization: &str) -> Result<Arc<[String]>> {
    let url = client.organization_api(organization, "git/repositories");
    let answer: ValueList<Repository> = client.get(&url, &[]).await?;
    let mut seen = HashSet::new();
    let names: Vec<String> = answer
        .value
        .into_iter()
        .map(|repository| repository.project.name)
        .filter(|name| !name.is_empty() && seen.insert(name.clone()))
        .collect();
    Ok(names.into())
}

/// Where a listing lists.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Place {
    Project { organization: String, project: String },
    Repository(String),
}

/// What a unit's id names.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Spec {
    /// An organization's projects; with a role, the role units a role list needs.
    Projects {
        organization: String,
        role: Option<PullRequestScope>,
        each: bool,
        state: StateFilter,
    },
    /// Every pull request of a project or repository in `state`, one page.
    Listing { place: Place, state: StateFilter },
    /// The user's part of a project or repository, asked of the host.
    Role { place: Place, role: PullRequestScope, state: StateFilter },
}

impl Spec {
    fn id(&self) -> UnitId {
        let place = |place: &Place| match place {
            Place::Project { organization, project } => format!("project:{organization}/{project}"),
            Place::Repository(key) => format!("repo:{key}"),
        };
        let id = match self {
            Self::Projects { organization, role: None, state, .. } => {
                format!("projects:{organization}:{}", state.name())
            }
            Self::Projects { organization, role: Some(role), each, state } => {
                let each = if *each { ":each" } else { "" };
                format!("projects:{organization}:{}{each}:{}", role.name(), state.name())
            }
            Self::Listing { place: at, state } => format!("{}:{}", place(at), state.name()),
            Self::Role { place: at, role, state } => {
                format!("{}:{}:{}", place(at), role.name(), state.name())
            }
        };
        UnitId::new(&id)
    }

    /// The spec `id` names; `None` for an id this provider did not make.
    fn parse(id: &UnitId) -> Option<Self> {
        let (kind, rest) = id.as_str().split_once(':')?;
        let (rest, state) = rest.rsplit_once(':')?;
        let state = StateFilter::from_name(state)?;
        let role = |name: &str| PullRequestScope::from_name(name).filter(|role| is_role(*role));
        if kind == "projects" {
            let mut parts = rest.split(':');
            let organization = parts.next().filter(|name| !name.is_empty())?.to_owned();
            return match (parts.next(), parts.next(), parts.next()) {
                (None, ..) => Some(Self::Projects { organization, role: None, each: false, state }),
                (Some(name), each, None) if each.is_none_or(|each| each == "each") => {
                    let each = each.is_some();
                    Some(Self::Projects { organization, role: Some(role(name)?), each, state })
                }
                _ => None,
            };
        }
        let (rest, role) = match rest.rsplit_once(':') {
            Some((rest, name)) => (rest, Some(role(name)?)),
            None => (rest, None),
        };
        let place = match kind {
            "project" => {
                let (organization, project) = rest.split_once('/')?;
                let is_named = !organization.is_empty() && !project.is_empty();
                is_named.then(|| Place::Project {
                    organization: organization.to_owned(),
                    project: project.to_owned(),
                })?
            }
            "repo" => Place::Repository(RepoKey::parse(rest).ok().map(|_| rest.to_owned())?),
            _ => return None,
        };
        Some(match role {
            Some(role) => Self::Role { place, role, state },
            None => Self::Listing { place, state },
        })
    }

    fn unit(&self, rank: Rank) -> ListUnit {
        let (label, kind, repository) = match self {
            Self::Projects { organization, .. } => {
                (format!("{organization} projects"), UnitKind::Reach, None)
            }
            Self::Listing { place, .. } | Self::Role { place, .. } => match place {
                Place::Project { organization, project } => {
                    (format!("{organization}/{project}"), UnitKind::Project, None)
                }
                Place::Repository(key) => (key.clone(), UnitKind::Repository, Some(key.clone())),
            },
        };
        ListUnit { id: self.id(), label, rank, api: Api::Rest, kind, repository, batch: 1 }
    }
}

fn is_role(scope: PullRequestScope) -> bool {
    matches!(scope, PullRequestScope::CreatedByMe | PullRequestScope::ReviewRequested)
}

/// The keep rule of `role` for `login`.
fn keep_of(role: PullRequestScope, login: &str) -> Keep {
    match role {
        PullRequestScope::CreatedByMe => Keep::AuthoredBy(login.to_owned()),
        PullRequestScope::ReviewRequested => Keep::ReviewRequestedOf(login.to_owned()),
        PullRequestScope::Visible | PullRequestScope::Repository => Keep::All,
    }
}

/// The signed-in user's login, when a `connectionData` answer named it in this process.
fn known_login(client: &Client, users: &CurrentUsers) -> Option<String> {
    if !client.has_token() {
        return None;
    }
    let organizations = client.organizations().unwrap_or_default();
    organizations.iter().find_map(|organization| users.cached(organization)?.login)
}

/// The units of `ask` on `client`'s connection, without a request (see the module doc).
pub(crate) fn list(
    client: &Client,
    users: &CurrentUsers,
    memory: &Memory,
    ask: &ListAsk,
) -> Listed {
    let state = ask.state;
    let login = known_login(client, users);
    if !ask.repositories.is_empty() {
        let role = ask.scope.in_repository();
        return in_repositories(&ask.repositories, Rank::Favorite, role, state, login, memory);
    }
    match (ask.scope, &ask.repository) {
        (PullRequestScope::Repository, None) => Listed { units: Vec::new(), keep: Keep::All },
        (PullRequestScope::Visible, _) => {
            let organizations = client.organizations().unwrap_or_default();
            let reach = organizations.iter().map(|organization| {
                let spec = Spec::Projects {
                    organization: organization.clone(),
                    role: None,
                    each: false,
                    state,
                };
                spec.unit(Rank::Mine)
            });
            Listed { units: reach.collect(), keep: Keep::All }
        }
        (role, Some(key)) => {
            in_repositories(std::slice::from_ref(key), Rank::Named, role, state, login, memory)
        }
        (role, None) => {
            let keep = login.as_deref().map_or(Keep::All, |login| keep_of(role, login));
            let organizations = client.organizations().unwrap_or_default();
            let reach = organizations.iter().map(|organization| {
                let organization = organization.clone();
                let each = login.is_none();
                Spec::Projects { organization, role: Some(role), each, state }.unit(Rank::Mine)
            });
            Listed { units: reach.collect(), keep }
        }
    }
}

/// The units of `repositories`: each one's list, a role kept to the login's rows, beside the
/// role unit of a repository not known whole; a role while the login is unknown asks the host
/// only.
fn in_repositories(
    repositories: &[String],
    rank: Rank,
    role: PullRequestScope,
    state: StateFilter,
    login: Option<String>,
    memory: &Memory,
) -> Listed {
    let places = repositories.iter().map(|key| Place::Repository(key.clone()));
    let (keep, units) = match login.filter(|_| is_role(role)) {
        Some(login) => {
            let units = places.flat_map(|place| {
                let role_unit = memory
                    .asks_role(&place, state)
                    .then(|| Spec::Role { place: place.clone(), role, state }.unit(rank));
                std::iter::once(Spec::Listing { place, state }.unit(rank)).chain(role_unit)
            });
            (keep_of(role, &login), units.collect())
        }
        None if is_role(role) => {
            (Keep::All, places.map(|place| Spec::Role { place, role, state }.unit(rank)).collect())
        }
        None => {
            (Keep::All, places.map(|place| Spec::Listing { place, state }.unit(rank)).collect())
        }
    };
    Listed { units, keep }
}

/// Answers every unit of `requests` at the same time, on the calling task (not spawned, so the
/// connection's scopes stay in force), one answer each in their order.
pub(crate) async fn load(
    client: &Client,
    users: &CurrentUsers,
    memory: &Memory,
    requests: &[UnitRequest],
) -> Vec<UnitAnswer> {
    let answers = requests.iter().map(|request| async {
        let outcome = match Spec::parse(&request.unit.id) {
            Some(spec) => answer(client, users, memory, spec).await,
            None => Err(ProviderError::Local(format!(
                "Azure DevOps lists no unit {}.",
                request.unit.id
            ))),
        };
        UnitAnswer { unit: request.unit.id.clone(), outcome }
    });
    join_all(answers).await
}

async fn answer(
    client: &Client,
    users: &CurrentUsers,
    memory: &Memory,
    spec: Spec,
) -> Result<UnitRows> {
    match spec {
        Spec::Projects { organization, role, each, state } => {
            projects(client, users, memory, &organization, role.map(|role| (role, each)), state)
                .await
        }
        Spec::Listing { place, state } => {
            let rows = listing(client, &place, &[status(state)], PAGE_ROWS).await?;
            let is_cut = rows.is_full;
            memory.note_cut(&place, state, is_cut);
            Ok(rows.answer())
        }
        Spec::Role { place, role, state } => {
            client.require_token("Listing your pull requests")?;
            let organization = match &place {
                Place::Project { organization, .. } => organization.as_str(),
                Place::Repository(key) => RepoKey::parse(key)?.organization,
            };
            let me = users.get(client, organization).await?.id;
            let criterion = match role {
                PullRequestScope::CreatedByMe => "searchCriteria.creatorId",
                _ => "searchCriteria.reviewerId",
            };
            let query = [status(state), (criterion, me)];
            Ok(listing(client, &place, &query, ROLE_ROWS).await?.answer())
        }
    }
}

/// The reach of an organization: its projects as units. With a token "All" also reads the
/// signed-in user once, at the same time, so a later role list keeps the shared rows; that read
/// failing changes nothing here.
async fn projects(
    client: &Client,
    users: &CurrentUsers,
    memory: &Memory,
    organization: &str,
    role: Option<(PullRequestScope, bool)>,
    state: StateFilter,
) -> Result<UnitRows> {
    let learn = async {
        if role.is_none() && client.has_token() {
            let _learned = users.get(client, organization).await;
        }
    };
    let ((), names) = tokio::join!(learn, memory.projects(client, organization));
    let names = names?;
    let mut found = Vec::new();
    for project in names.iter() {
        let place =
            Place::Project { organization: organization.to_owned(), project: project.clone() };
        match role {
            None => found.push(Spec::Listing { place, state }.unit(Rank::Rest)),
            Some((role, true)) => found.push(Spec::Role { place, role, state }.unit(Rank::Rest)),
            Some((role, false)) => {
                let asks_role = memory.asks_role(&place, state);
                found.push(Spec::Listing { place: place.clone(), state }.unit(Rank::Rest));
                if asks_role {
                    found.push(Spec::Role { place, role, state }.unit(Rank::Rest));
                }
            }
        }
    }
    Ok(UnitRows { found, ..UnitRows::full(Vec::new()) })
}

fn status(state: StateFilter) -> (&'static str, String) {
    ("searchCriteria.status", state_filter_to_ado(state).to_owned())
}

/// What a listing read: its rows newest created first, and whether its last page was full.
struct Read {
    rows: Vec<PullRequestSummary>,
    is_full: bool,
}

impl Read {
    fn answer(self) -> UnitRows {
        let shown = self.rows.len();
        UnitRows {
            truncated: self.is_full.then_some(Truncated { shown, total: None }),
            ..UnitRows::full(self.rows)
        }
    }
}

/// The pull requests at `place` that `query` asks for: pages of [`PAGE_ROWS`] until a short page
/// or `limit` rows; after more than one page the first page once more (module doc, Order).
async fn listing(
    client: &Client,
    place: &Place,
    query: &[(&'static str, String)],
    limit: usize,
) -> Result<Read> {
    let (organization, url) = match place {
        Place::Project { organization, project } => {
            let key = RepoKey { organization, project, repository: "" };
            (organization.as_str(), client.project_api(key, "git/pullrequests"))
        }
        Place::Repository(key) => {
            let repo = RepoKey::parse(key)?;
            (repo.organization, client.repository_api(repo, "pullrequests"))
        }
    };
    let page = |skip: usize| {
        let mut query = query.to_vec();
        query.push(("$top", PAGE_ROWS.to_string()));
        query.push(("$skip", skip.to_string()));
        let url = &url;
        async move { client.get::<ValueList<PullRequest>>(url, &query).await.map(|page| page.value) }
    };
    // Each pull request once, also when the walk met it on two pages (module doc, Order).
    let mut rows: Vec<PullRequest> = Vec::new();
    let mut known: HashSet<u64> = HashSet::new();
    let mut keep_new = |page: Vec<PullRequest>| {
        rows.extend(page.into_iter().filter(|row| known.insert(row.pull_request_id)));
    };
    let (mut asked, mut pages) = (0, 0);
    let is_full = loop {
        let received = page(asked).await?;
        pages += 1;
        asked += received.len();
        let is_full = received.len() >= PAGE_ROWS;
        keep_new(received);
        if !is_full || asked >= limit {
            break is_full;
        }
    };
    if pages > 1 {
        keep_new(page(0).await?);
    }
    let mut summaries: Vec<PullRequestSummary> = rows
        .iter()
        .map(|row| {
            row.to_summary(organization, |key, number| client.pull_request_web_url(key, number))
        })
        .collect();
    summaries.sort_by(|a, b| b.created_at.cmp(&a.created_at).then_with(|| b.number.cmp(&a.number)));
    Ok(Read { rows: summaries, is_full })
}

#[cfg(test)]
mod tests {
    use review_core::{PullRequestScope, StateFilter};

    use super::{Place, Spec};

    #[test]
    fn unit_ids_name_their_listing() {
        let project = || Place::Project { organization: "north".into(), project: "Web".into() };
        let specs = [
            Spec::Projects {
                organization: "north".into(),
                role: None,
                each: false,
                state: StateFilter::Open,
            },
            Spec::Projects {
                organization: "north".into(),
                role: Some(PullRequestScope::CreatedByMe),
                each: true,
                state: StateFilter::All,
            },
            Spec::Listing { place: project(), state: StateFilter::Merged },
            Spec::Role {
                place: project(),
                role: PullRequestScope::ReviewRequested,
                state: StateFilter::Open,
            },
            Spec::Listing {
                place: Place::Repository("north/Web/site".into()),
                state: StateFilter::Open,
            },
        ];
        let ids: Vec<String> = specs.iter().map(|spec| spec.id().to_string()).collect();
        assert_eq!(
            ids,
            [
                "projects:north:open",
                "projects:north:created:each:all",
                "project:north/Web:merged",
                "project:north/Web:review:open",
                "repo:north/Web/site:open",
            ]
        );
        for spec in specs {
            assert_eq!(Spec::parse(&spec.id()), Some(spec));
        }
        for foreign in
            ["org:north:all:open", "project:north:open", "repo:a/b:open", "projects::open"]
        {
            assert_eq!(Spec::parse(&review_core::listing::UnitId::new(foreign)), None, "{foreign}");
        }
    }
}
