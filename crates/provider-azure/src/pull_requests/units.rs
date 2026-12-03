//! The units of an Azure DevOps pull request list ([`review_core::listing`]). A role is the
//! host's answer by identity id, never a filter here: every recipe keeps all rows
//! ([`Keep::All`]), and [`list`] reads only the ask, the organizations and whether a token is set.
//!
//! The requests, each with its claim label:
//!
//! - Q1 `GET {org}/_apis/git/pullrequests` with `searchCriteria.status`, `$top=100`, `$skip=0`:
//!   \[observed\], sent since the app's start; not \[docs\]: the reference names the project as a
//!   required path segment ("Pull Requests - Get Pull Requests By Project",
//!   <https://learn.microsoft.com/en-us/rest/api/azure/devops/git/pull-requests/get-pull-requests-by-project?view=azure-devops-rest-7.1>).
//!   \[observed\] without a token on a public organization (2026-12-02): a 302 to the sign-in page,
//!   which is the sign-in state here, never a 404 (`Client::list_page`).
//! - Q2 the same with `searchCriteria.creatorId` or `searchCriteria.reviewerId`: the parameters
//!   are \[docs\] on the project page ("If set, search for pull requests that were created by this
//!   identity", "... that have this identity as a reviewer"). \[observed\] on this route by the
//!   lead on 2026-12-02, read-only, on an organization on dev.azure.com:
//!   `searchCriteria.status=all&searchCriteria.creatorId=<identity id>` with `$top=3` and `$skip`
//!   0, 3 and 100 gave three rows each, ids descending without overlap, every row created by that
//!   identity; `searchCriteria.reviewerId=<identity id>` with `$top=3` and `$skip` 0 and 3 gave
//!   three rows each, without overlap, every row naming that identity among its reviewers.
//! - Q3 the same with `$skip` > 0: \[observed\] by the lead on 2026-12-02, read-only, on an
//!   organization on dev.azure.com: with `searchCriteria.status=all`, `$top=5&$skip=5` gave the
//!   five pull requests after those of `$skip=0`, and `$top=100&$skip=100` the hundred after the
//!   first hundred, newest created first; with `searchCriteria.status=active`, `$top=2` and `$skip`
//!   0, 2, 4 and 6 gave two, two, one and no rows, every row active, no id twice (a status filter
//!   pages by `$skip`; the list ends with a short page, then an empty one); with a role, as in Q2.
//!   Not observed (the organization had too few such rows): a role criterion together with
//!   `searchCriteria.status=active` past the first page, the walk of a role unit in Open:
//!   \[untested\] on this route, \[docs\] on the project route (Q4), whose reference lists both
//!   parameters and `$skip` on one operation.
//! - Q4 `GET {org}/{project}/_apis/git/pullrequests`, the same parameters: \[docs\] "Pull Requests -
//!   Get Pull Requests By Project" (above); \[observed\] anonymous on a public project: 200 with
//!   JSON.
//! - Q5 `GET {org}/_apis/git/repositories`: \[docs\] "Repositories - List", the project segment
//!   optional, scope `vso.code`, no paging parameter
//!   (<https://learn.microsoft.com/en-us/rest/api/azure/devops/git/repositories/list?view=azure-devops-rest-7.1>);
//!   that one answer holds every repository is \[untested\].
//! - Q6 `GET {org}/{project}/_apis/git/repositories/{name}/pullrequests`: the operation is \[docs\]
//!   "Pull Requests - Get Pull Requests"
//!   (<https://learn.microsoft.com/en-us/rest/api/azure/devops/git/pull-requests/get-pull-requests?view=azure-devops-rest-7.1>);
//!   the repository's name where the page defines `repositoryId` ("The repository ID") is
//!   \[observed\], as the app always sent it, not \[docs\].
//! - Q7 `GET {org}/_apis/connectionData?api-version=7.1-preview`: \[observed\], no reference page;
//!   sent only by a unit that asks by role, once per organization and process.
//!
//! The units (every number is our own):
//!
//! | Unit | Requests | Rows | Rank | Kind |
//! |---|---|---|---|---|
//! | `org:{o}:all:{s}` | Q1, one | [`PAGE_ROWS`]. Open: a full page finds `org:{o}:deep:open` and says no `Truncated`; other states: a full page says `Truncated` | Mine | Owner |
//! | `org:{o}:deep:open` | Q1, then Q3 (Walks) | [`WALK_ROWS`] | Rest | Owner |
//! | `org:{o}:{role}:{s}` | Q7, then Q2: Open walks, other states one page | [`WALK_ROWS`] in Open, [`PAGE_ROWS`] otherwise | Mine | Role |
//! | `repo:{key}:repository:{s}` | Q6, one | [`PAGE_ROWS`] | Favorite | Repository |
//! | `repo:{key}:{role}:{s}` | Q7, then Q6 with `creatorId` or `reviewerId`, one | [`PAGE_ROWS`] | Favorite | Repository |
//! | `project:{o}/{p}:{what}:{s}`, behind a 404 only | Q7 for a role, then Q4, one | [`PAGE_ROWS`] | Mine for a role, so the user's own rows come first; Rest for `all` | Project |
//!
//! `{role}` is `created` or `review`, `{what}` is `all` or a role, `{s}` the state.
//!
//! The recipes, per organization of the connection:
//!
//! | List | Filter | State | Units |
//! |---|---|---|---|
//! | overview | All | Open | `org:{o}:created:open`, `org:{o}:review:open` (with a token), `org:{o}:all:open`; found when its page is full: `org:{o}:deep:open` |
//! | overview | All | other | `org:{o}:created:{s}`, `org:{o}:review:{s}` (with a token), `org:{o}:all:{s}` |
//! | overview | a role | any | `org:{o}:{role}:{s}` |
//! | repository, repository filter, Favorites | All | any | `repo:{key}:repository:{s}` each |
//! | the same | a role | any | `repo:{key}:{role}:{s}` each |
//!
//! - "All" names the role units too, so the user's own rows land first and a switch to a role
//!   sends nothing while they are fresh. Without a token "All" is the page unit (and the deep
//!   unit) alone; a role unit fails with the token requirement and sends nothing.
//! - A recipe never names a unit one of its units finds (the store keeps no found pair for an id
//!   the recipe names): the deep unit and the project units are only found.
//! - Walks. A page has [`PAGE_ROWS`] rows; a walk asks pages by `$skip` until a short or empty
//!   page, a full page that brings no new pull request (then it says `Truncated`: a host that
//!   ignored `$skip`), or its limit (then it says `Truncated`). After a walk of more than one page
//!   that ended so, the first page is read once more: a row that moved forward during the walk is
//!   not lost. Each pull request is kept once; the rows are sorted newest created first here (the
//!   host's order is \[observed\] on Q3 only).
//! - A pause. A request after the walk's first that the gate refuses because the host asked for a
//!   pause ends the walk: the unit answers the rows it read as `Delta` with `Truncated` (they are
//!   added and updated, none leaves, and the list says it is cut), so no answered request is
//!   thrown away. The host asked for less: there is no sleep and no retry here, and the next load
//!   walks again after the pause, by the engine's rule. A host's own 429 on a later request ends
//!   the walk the same way. A refused re-read of the first page after a walk that reached its end
//!   says cut too, although every page was read: rows created during the walk may be missing. A
//!   refusal of the first request is the unit's failure.
//! - Cuts. The host names no total and no next page, so a full page is the sign of more; a unit
//!   with exactly [`PAGE_ROWS`] pull requests says `Truncated` too.
//! - Behind a 404. Only the first request of a page or role unit decides: when it answers 404
//!   (\[untested\] that a host without the route answers so), the same `org:` unit answers no rows
//!   and finds one project unit per project of Q5 (kept [`fallback::PROJECTS_TTL`]). The 404 is
//!   remembered per organization for the process, never saved, so the next load sends nothing to
//!   Q1. Q5 answering 404 too fails the unit (no such organization) and remembers nothing; a
//!   project unit answering 404 drops the kept project names. The `org:` unit answers `Full` with
//!   its project units only when Q5 answered; otherwise it fails whole. A 404 from a later request
//!   of a walk is the unit's failure. The deep unit answers nothing and finds nothing only once
//!   the organization is remembered without the route; before that a 404 is its failure.
//! - No `ETag` and no changed-since parameter are documented: every answer but a walk's that a
//!   pause ended is `Full`, and the
//!   activity window is not applied. A row names every reviewer with their vote and carries no
//!   checks and no line counts ([`Reports`]); checks and votes of rows on screen come through the
//!   row statuses. The gate honours `Retry-After` and `X-RateLimit-*` (\[docs\]
//!   <https://learn.microsoft.com/en-us/azure/devops/integrate/concepts/rate-limits?view=azure-devops>).

mod fallback;
mod walk;

use futures_util::future::join_all;
use review_core::http::Api;
use review_core::listing::{
    Keep, ListAsk, ListUnit, Listed, Rank, Reports, ReviewerReport, UnitAnswer, UnitId, UnitKind,
    UnitRequest, UnitRows,
};
use review_core::{ProviderError, PullRequestScope, Result, StateFilter};

use crate::client::{Client, RepoKey};
use crate::dto::pull_request::state_filter_to_ado;
use crate::identity::CurrentUsers;
pub(crate) use fallback::Memory;

/// Rows one page asks for (`$top`), and all a one-page unit lists: our own number.
pub(crate) const PAGE_ROWS: usize = 100;

/// Rows a walking unit (the deep unit, a role unit in Open) lists at most: our own number.
pub(crate) const WALK_ROWS: usize = 1_000;

/// Where a unit lists.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Place {
    Organization(String),
    Project { organization: String, project: String },
    Repository(String),
}

/// Which part of its place a unit lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    /// Every pull request: the newest page, or a repository's or project's one page.
    All,
    /// An organization's pull requests past the newest page.
    Deep,
    Created,
    Review,
}

/// What a unit's id names.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Spec {
    place: Place,
    part: Part,
    state: StateFilter,
}

impl Spec {
    fn id(&self) -> UnitId {
        let part = match (self.part, &self.place) {
            (Part::All, Place::Repository(_)) => "repository",
            (Part::All, _) => "all",
            (Part::Deep, _) => "deep",
            (Part::Created, _) => "created",
            (Part::Review, _) => "review",
        };
        let place = match &self.place {
            Place::Organization(name) => format!("org:{name}"),
            Place::Project { organization, project } => format!("project:{organization}/{project}"),
            Place::Repository(key) => format!("repo:{key}"),
        };
        UnitId::new(&format!("{place}:{part}:{}", self.state.name()))
    }

    /// The spec `id` names; `None` for an id this provider does not make.
    fn parse(id: &UnitId) -> Option<Self> {
        let (kind, rest) = id.as_str().split_once(':')?;
        let mut parts = rest.rsplitn(3, ':');
        let state = StateFilter::from_name(parts.next()?)?;
        let part_name = parts.next()?;
        let name = parts.next().filter(|name| !name.is_empty())?;
        let part = match part_name {
            "all" | "repository" => Part::All,
            "deep" => Part::Deep,
            "created" => Part::Created,
            "review" => Part::Review,
            _ => return None,
        };
        let place = match (kind, part_name) {
            ("org", "all" | "deep" | "created" | "review") => Place::Organization(name.to_owned()),
            ("project", "all" | "created" | "review") => {
                let (organization, project) = name.split_once('/')?;
                let is_named = !organization.is_empty() && !project.is_empty();
                is_named.then(|| Place::Project {
                    organization: organization.to_owned(),
                    project: project.to_owned(),
                })?
            }
            ("repo", "repository" | "created" | "review") => {
                RepoKey::parse(name).ok()?;
                Place::Repository(name.to_owned())
            }
            _ => return None,
        };
        let is_deep_open = part != Part::Deep || state == StateFilter::Open;
        is_deep_open.then_some(Self { place, part, state })
    }

    fn unit(&self, rank: Rank) -> ListUnit {
        let role = match self.part {
            Part::All => "",
            Part::Deep => " (older)",
            Part::Created => " (created by me)",
            Part::Review => " (review requested)",
        };
        let (name, kind, repository) = match &self.place {
            Place::Organization(name) => {
                let kind = if self.part.is_role() { UnitKind::Role } else { UnitKind::Owner };
                (name.clone(), kind, None)
            }
            Place::Project { organization, project } => {
                (format!("{organization}/{project}"), UnitKind::Project, None)
            }
            Place::Repository(key) => (key.clone(), UnitKind::Repository, Some(key.clone())),
        };
        let label = format!("{name}{role}");
        // Every listing names each reviewer with their vote and its author by name and carries no
        // checks and no line counts (`PullRequestDto::summary`).
        let reports =
            Reports { reviewers: ReviewerReport::WithVotes, author_name: true, ..Reports::NOTHING };
        ListUnit { id: self.id(), label, rank, api: Api::Rest, kind, repository, batch: 1, reports }
    }
}

impl Part {
    fn is_role(self) -> bool {
        matches!(self, Self::Created | Self::Review)
    }

    /// The part a list of `scope` asks for: a role's, or everything.
    fn of_role(scope: PullRequestScope) -> Self {
        match scope {
            PullRequestScope::CreatedByMe => Self::Created,
            PullRequestScope::ReviewRequested => Self::Review,
            PullRequestScope::Visible | PullRequestScope::Repository => Self::All,
        }
    }

    /// The search criterion of a role.
    fn criterion(self) -> Option<&'static str> {
        match self {
            Self::Created => Some("searchCriteria.creatorId"),
            Self::Review => Some("searchCriteria.reviewerId"),
            Self::All | Self::Deep => None,
        }
    }
}

/// The units of `ask` on `client`'s connection, without a request (the recipes in the module
/// doc). A repository unit is `Favorite` for the repository page as for a star: one unit id, one
/// description (`Rank`); the store counts it `Named` while a shown lease names its repository.
pub(crate) fn list(client: &Client, ask: &ListAsk) -> Listed {
    let state = ask.state;
    let organizations = client.organizations().unwrap_or_default();
    let spec = |place: Place, part: Part| Spec { place, part, state };
    let repositories = match ask.scope {
        _ if !ask.repositories.is_empty() => ask.repositories.as_slice(),
        PullRequestScope::Repository => ask.repository.as_slice(),
        _ => &[],
    };
    let units = match ask.scope {
        // A repository's list without a repository lists nothing.
        _ if !repositories.is_empty() || ask.scope == PullRequestScope::Repository => {
            let part = Part::of_role(ask.scope);
            repositories
                .iter()
                .map(|key| spec(Place::Repository(key.clone()), part).unit(Rank::Favorite))
                .collect()
        }
        PullRequestScope::Visible => {
            let roles: &[Part] =
                if client.has_token() { &[Part::Created, Part::Review] } else { &[] };
            organizations
                .iter()
                .flat_map(|name| {
                    let place = Place::Organization(name.clone());
                    let parts = roles.iter().copied().chain([Part::All]);
                    parts.map(move |part| spec(place.clone(), part).unit(Rank::Mine))
                })
                .collect()
        }
        role => organizations
            .iter()
            .map(|name| spec(Place::Organization(name.clone()), Part::of_role(role)))
            .map(|spec| spec.unit(Rank::Mine))
            .collect(),
    };
    Listed { units, keep: Keep::All }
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
            Some(spec) => answer(client, users, memory, &spec).await,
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
    spec: &Spec,
) -> Result<UnitRows> {
    if spec.part.is_role() {
        client.require_token("Listing your pull requests")?;
    }
    match &spec.place {
        Place::Organization(organization) => {
            organization_unit(client, users, memory, organization, spec).await
        }
        Place::Project { organization, project } => {
            let key = RepoKey { organization, project, repository: "" };
            let url = client.project_api(key, "git/pullrequests");
            let query = query(client, users, organization, spec).await?;
            let read = walk::walk(client, organization, &url, &query, PAGE_ROWS).await;
            if read.as_ref().err().and_then(|failed| failed.error.status()) == Some(404) {
                memory.forget_projects(organization);
            }
            Ok(read?.answer())
        }
        Place::Repository(key) => {
            let repo = RepoKey::parse(key)?;
            let url = client.repository_api(repo, "pullrequests");
            let query = query(client, users, repo.organization, spec).await?;
            Ok(walk::walk(client, repo.organization, &url, &query, PAGE_ROWS).await?.answer())
        }
    }
}

/// The query of `spec`'s listing in `organization`: its state, and for a role the signed-in user
/// of the organization (Q7).
async fn query(
    client: &Client,
    users: &CurrentUsers,
    organization: &str,
    spec: &Spec,
) -> Result<Vec<(&'static str, String)>> {
    let mut query = vec![("searchCriteria.status", state_filter_to_ado(spec.state).to_owned())];
    if let Some(criterion) = spec.part.criterion() {
        query.push((criterion, users.get(client, organization).await?.id));
    }
    Ok(query)
}

/// A unit of the organization route (Q1 to Q3), or behind its 404 the project units it finds.
async fn organization_unit(
    client: &Client,
    users: &CurrentUsers,
    memory: &Memory,
    organization: &str,
    spec: &Spec,
) -> Result<UnitRows> {
    if memory.lacks_route(organization) {
        return fallback::per_project(client, memory, organization, spec).await;
    }
    let query = query(client, users, organization, spec).await?;
    let url = client.organization_api(organization, "git/pullrequests");
    let walks = spec.part == Part::Deep || (spec.part.is_role() && spec.state == StateFilter::Open);
    let limit = if walks { WALK_ROWS } else { PAGE_ROWS };
    let read = match walk::walk(client, organization, &url, &query, limit).await {
        // Only a page or role unit's first request says the route is missing (Behind a 404).
        Err(failed)
            if failed.is_first && failed.error.status() == Some(404) && spec.part != Part::Deep =>
        {
            return fallback::per_project(client, memory, organization, spec).await;
        }
        Err(failed) if failed.error.status() == Some(401) && !client.has_token() => {
            return Err(needs_token(failed.error));
        }
        read => read?,
    };
    let is_open_page = spec.part == Part::All && spec.state == StateFilter::Open;
    if is_open_page && read.is_cut {
        // The deep unit lists the rest; its own cut speaks for the list.
        let deep = Spec { part: Part::Deep, ..spec.clone() }.unit(Rank::Rest);
        return Ok(UnitRows { found: vec![deep], ..UnitRows::full(read.rows) });
    }
    Ok(read.answer())
}

/// The sign-in state of an organization route read without a token, with its way out.
fn needs_token(error: ProviderError) -> ProviderError {
    match error {
        ProviderError::Status { status, path, .. } => ProviderError::Status {
            status,
            path,
            body: "This organization needs a token to list its pull requests.".to_owned(),
        },
        other => other,
    }
}

#[cfg(test)]
mod tests;
