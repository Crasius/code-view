//! The units of a Bitbucket pull request list ([`review_core::listing`]).
//!
//! | List | Unit ids | Request |
//! |---|---|---|
//! | repository page, repository filter, Favorites | `repo:{key}:{what}:{s}` each | `GET /repositories/{key}/pullrequests` |
//! | overview, All | `mine:created:{s}` (with a token), `reach:all:{s}`, then the `found:{key}:all:{s}` it names | below |
//! | overview, Created by me | `mine:created:{s}` | `GET /workspaces/{w}/pullrequests/{uuid}` per workspace |
//! | overview, Review requested | `reach:review:{s}`, then `found:{key}:review:{s}` | the workspaces' repositories, then one listing each |
//!
//! `{s}` is the state filter, `{what}` the role inside a repository: `all`, `created`
//! (BBQL `author.uuid="{me}"`) or `review` (BBQL `reviewers.uuid="{me}"`, INTRO, Filtering).
//! Bitbucket lists the pull requests a user authored across a workspace
//! (`/workspaces/{workspace}/pullrequests/{selected_user}`) but has no such listing of review
//! requests, so those go per repository. The workspaces are the connection's chosen ones, else
//! every one `GET /user/workspaces` names (`repositories.rs`).
//!
//! - The reach answers no rows and names one `found:` unit per repository: the newest
//!   [`MAX_REACHED`] by update across the workspaces (ours, against Atlassian's documented 1,000
//!   requests an hour per user: each found unit costs one request per load). Its answer is full, so
//!   a repository it no longer names leaves with its rows.
//! - Rows: the newest [`MAX_ROWS`] by update (`sort=-updated_on`), pages of [`PAGE_SIZE`] (both
//!   ours; documented maximum 100), in the states the filter names (`state` repeated: Closed is
//!   `DECLINED` and `SUPERSEDED`). Every listing asks `fields=+values.reviewers,+values.participants`
//!   (INTRO, Partial responses), since a listing leaves the reviewers out, and drops the links,
//!   which the mapping does not read. So every row names every reviewer with its vote
//!   (`WithVotes`) and its author by profile name, and no checks or line counts: those of rows on
//!   screen come through `row_statuses` and `diff_stats`. Both endpoints map through one function
//!   and report alike.
//! - Every answer is the whole unit ([`UnitRows::full`]); a delta load asks the whole unit too.

use futures_util::future::{join_all, try_join_all};
use review_core::http::Api;
use review_core::listing::{
    Keep, ListAsk, ListUnit, Listed, Rank, Reports, ReviewerReport, Truncated, UnitAnswer, UnitId,
    UnitKind, UnitRequest, UnitRows,
};
use review_core::{ProviderError, PullRequestScope, PullRequestSummary, Result, StateFilter};

use crate::client::{BitbucketClient, Head, Pages, RepoKey, bbql_string, encode};
use crate::dto::{PullRequestDto, RepositoryDto};
use crate::mapping;
use crate::repositories;

/// Rows a unit lists at most (per workspace for `mine`): our own number.
pub(crate) const MAX_ROWS: usize = 100;
/// The page size a load starts with: our own number.
pub(crate) const PAGE_SIZE: usize = 50;
/// Repositories a reach names at most: our own number (module doc).
pub(crate) const MAX_REACHED: usize = 25;
/// The `fields` every listing asks (module doc).
pub(crate) const LIST_FIELDS: &str = "+values.reviewers,+values.participants,-values.links";

#[derive(Debug, Clone, PartialEq, Eq)]
enum Place {
    /// A repository the page names.
    Repository(String),
    /// A repository the overview's reach found.
    Found(String),
    /// The repositories the connection reaches, as units of their own.
    Reach,
    /// The user's own pull requests across the workspaces.
    Mine,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum What {
    All,
    Created,
    Review,
}

impl What {
    const NAMES: [(Self, &'static str); 3] =
        [(Self::All, "all"), (Self::Created, "created"), (Self::Review, "review")];

    fn name(self) -> &'static str {
        Self::NAMES.iter().find(|(what, _)| *what == self).map_or("", |(_, name)| name)
    }

    fn from_name(name: &str) -> Option<Self> {
        Self::NAMES.iter().find(|(_, known)| *known == name).map(|(what, _)| *what)
    }

    fn of(scope: PullRequestScope) -> Self {
        match scope {
            PullRequestScope::Visible | PullRequestScope::Repository => Self::All,
            PullRequestScope::CreatedByMe => Self::Created,
            PullRequestScope::ReviewRequested => Self::Review,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Spec {
    place: Place,
    what: What,
    state: StateFilter,
}

impl Spec {
    fn id(&self) -> UnitId {
        let tail = format!("{}:{}", self.what.name(), self.state.name());
        UnitId::new(&match &self.place {
            Place::Repository(key) => format!("repo:{key}:{tail}"),
            Place::Found(key) => format!("found:{key}:{tail}"),
            Place::Reach => format!("reach:{tail}"),
            Place::Mine => format!("mine:{tail}"),
        })
    }

    /// The spec `id` names; `None` for an id this provider did not make.
    fn parse(id: &UnitId) -> Option<Self> {
        let (kind, rest) = id.as_str().split_once(':')?;
        let mut parts = rest.rsplitn(3, ':');
        let state = StateFilter::from_name(parts.next()?)?;
        let what = What::from_name(parts.next()?)?;
        let place = match (kind, parts.next()) {
            ("repo", Some(key)) if RepoKey::parse(key).is_ok() => Place::Repository(key.to_owned()),
            ("found", Some(key)) if RepoKey::parse(key).is_ok() => Place::Found(key.to_owned()),
            ("reach", None) => Place::Reach,
            ("mine", None) if what == What::Created => Place::Mine,
            _ => return None,
        };
        Some(Self { place, what, state })
    }

    fn unit(&self) -> ListUnit {
        let (label, rank, kind, repository) = match &self.place {
            Place::Repository(key) => {
                (key.clone(), Rank::Favorite, UnitKind::Repository, Some(key.clone()))
            }
            Place::Found(key) => (key.clone(), Rank::Rest, UnitKind::Repository, Some(key.clone())),
            Place::Reach => ("Your repositories".to_owned(), Rank::Mine, UnitKind::Reach, None),
            Place::Mine => ("Created by me".to_owned(), Rank::Mine, UnitKind::Role, None),
        };
        let reports = match self.place {
            Place::Reach => Reports::NOTHING,
            Place::Repository(_) | Place::Found(_) | Place::Mine => ROW_REPORTS,
        };
        ListUnit { id: self.id(), label, rank, api: Api::Rest, kind, repository, batch: 1, reports }
    }
}

/// What every row of every listing reports (module doc).
const ROW_REPORTS: Reports = Reports {
    checks: false,
    line_counts: false,
    reviewers: ReviewerReport::WithVotes,
    author_name: true,
};

/// The units of `ask` (module doc); every plan is final and keeps all rows.
pub(crate) fn list(has_token: bool, ask: &ListAsk) -> Listed {
    let state = ask.state;
    let spec = |place: Place, what: What| Spec { place, what, state };
    let named = match ask.scope {
        _ if !ask.repositories.is_empty() => ask.repositories.as_slice(),
        PullRequestScope::Repository => ask.repository.as_slice(),
        _ => &[],
    };
    let specs: Vec<Spec> = match ask.scope {
        _ if !named.is_empty() || ask.scope == PullRequestScope::Repository => {
            let what = What::of(ask.scope.in_repository());
            named.iter().map(|key| spec(Place::Repository(key.clone()), what)).collect()
        }
        PullRequestScope::Visible => {
            let mine = has_token.then(|| spec(Place::Mine, What::Created));
            mine.into_iter().chain([spec(Place::Reach, What::All)]).collect()
        }
        PullRequestScope::CreatedByMe => vec![spec(Place::Mine, What::Created)],
        _ => vec![spec(Place::Reach, What::Review)],
    };
    Listed { units: specs.iter().map(Spec::unit).collect(), keep: Keep::All, awaits: Vec::new() }
}

/// Answers every unit of `requests` side by side, each on its own, in their order.
pub(crate) async fn load(client: &BitbucketClient, requests: &[UnitRequest]) -> Vec<UnitAnswer> {
    let loads = requests.iter().map(|request| async move {
        let page_size = request.page_size.unwrap_or(PAGE_SIZE).clamp(10, 100);
        let outcome = match Spec::parse(&request.unit.id) {
            Some(spec) => answer(client, &spec, page_size).await,
            None => {
                Err(ProviderError::Local(format!("Bitbucket lists no unit {}.", request.unit.id)))
            }
        };
        UnitAnswer { unit: request.unit.id.clone(), outcome }
    });
    join_all(loads).await
}

async fn answer(client: &BitbucketClient, spec: &Spec, page_size: usize) -> Result<UnitRows> {
    let pages = match &spec.place {
        Place::Reach => return reach(client, spec.what, spec.state).await,
        Place::Mine => mine(client, spec.state, page_size).await?,
        Place::Repository(key) | Place::Found(key) => {
            repository(client, key, spec.what, spec.state, page_size).await?
        }
    };
    let shown = pages.items.len();
    Ok(UnitRows {
        truncated: pages.has_more.then_some(Truncated { shown, total: None }),
        page_size: Some(page_size),
        ..UnitRows::full(pages.items)
    })
}

/// The `state` values of `filter`, each its own parameter.
fn states(filter: StateFilter) -> Vec<(&'static str, String)> {
    let names: &[&str] = match filter {
        StateFilter::Open => &["OPEN"],
        StateFilter::Merged => &["MERGED"],
        StateFilter::Closed => &["DECLINED", "SUPERSEDED"],
        StateFilter::All => &["OPEN", "MERGED", "DECLINED", "SUPERSEDED"],
    };
    names.iter().map(|name| ("state", (*name).to_owned())).collect()
}

/// One repository's rows for `what`.
async fn repository(
    client: &BitbucketClient,
    key: &str,
    what: What,
    state: StateFilter,
    page_size: usize,
) -> Result<Pages<PullRequestSummary>> {
    let repo = RepoKey::parse(key)?;
    let mut query = states(state);
    query.extend([
        ("sort", "-updated_on".to_owned()),
        ("pagelen", page_size.to_string()),
        ("fields", LIST_FIELDS.to_owned()),
    ]);
    let role = match what {
        What::All => None,
        What::Created => Some("author.uuid"),
        What::Review => Some("reviewers.uuid"),
    };
    if let Some(field) = role {
        client.require_token("Listing your pull requests")?;
        query.push(("q", format!("{field} = {}", bbql_string(&client.my_uuid().await?))));
    }
    let path = format!("{}/pullrequests", repo.path());
    let pages = client.pages::<PullRequestDto>(&path, &query, MAX_ROWS).await?;
    Ok(rows(client, pages, Some(key)))
}

/// The user's own rows across the workspaces, newest update first.
async fn mine(
    client: &BitbucketClient,
    state: StateFilter,
    page_size: usize,
) -> Result<Pages<PullRequestSummary>> {
    client.require_token("Listing your pull requests")?;
    let (me, workspaces) = tokio::try_join!(client.my_uuid(), repositories::workspaces(client))?;
    let mut query = states(state);
    query.extend([("pagelen", page_size.to_string()), ("fields", LIST_FIELDS.to_owned())]);
    let paths: Vec<String> = workspaces
        .iter()
        .map(|workspace| format!("/workspaces/{}/pullrequests/{}", encode(workspace), encode(&me)))
        .collect();
    let lists = try_join_all(
        paths.iter().map(|path| client.pages::<PullRequestDto>(path, &query, MAX_ROWS)),
    )
    .await?;
    let has_more = lists.iter().any(|pages| pages.has_more);
    let items = lists.into_iter().flat_map(|pages| pages.items).collect();
    let mut pages = rows(client, Pages { items, has_more }, None);
    pages.items.sort_by_key(|row| std::cmp::Reverse(row.last_activity()));
    Ok(pages)
}

/// Rows mapped alike for every listing, each pull request once, its head kept for its checks.
fn rows(
    client: &BitbucketClient,
    pages: Pages<PullRequestDto>,
    asked: Option<&str>,
) -> Pages<PullRequestSummary> {
    let mut items: Vec<PullRequestSummary> = Vec::new();
    for dto in pages.items {
        let row = mapping::summary(dto, asked, client.web_root());
        let seen = items.iter().any(|known| {
            known.number == row.number
                && known.repository_key.eq_ignore_ascii_case(&row.repository_key)
        });
        if seen {
            continue;
        }
        if let Some(head) = &row.head_sha {
            let head = Head { sha: head.clone(), branch: row.source_branch.clone() };
            client.remember_head(&row.repository_key, row.number, head);
        }
        items.push(row);
    }
    Pages { items, has_more: pages.has_more }
}

/// No rows; one found unit per repository the connection reaches (module doc).
async fn reach(client: &BitbucketClient, what: What, state: StateFilter) -> Result<UnitRows> {
    if what != What::All {
        client.require_token("Listing your pull requests")?;
    }
    let workspaces = repositories::workspaces(client).await?;
    let lists = try_join_all(
        workspaces
            .iter()
            .map(|workspace| repositories::of_workspace(client, workspace, None, MAX_REACHED)),
    )
    .await?;
    let mut reached: Vec<RepositoryDto> = lists.into_iter().flatten().collect();
    reached.sort_by_key(|repository| std::cmp::Reverse(repository.updated_on));
    let found = reached
        .into_iter()
        .take(MAX_REACHED)
        .map(|repository| Spec { place: Place::Found(repository.full_name), what, state }.unit())
        .collect();
    Ok(UnitRows { found, ..UnitRows::full(Vec::new()) })
}

#[cfg(test)]
mod tests {
    use review_core::listing::{ListAsk, Rank, UnitId};
    use review_core::{PullRequestScope, StateFilter};

    use super::{Place, Spec, What, list};

    fn ask(scope: PullRequestScope, repository: Option<&str>, starred: &[&str]) -> ListAsk {
        ListAsk {
            scope,
            state: StateFilter::Open,
            repository: repository.map(str::to_owned),
            repositories: starred.iter().map(|key| (*key).to_owned()).collect(),
            reviewed_by: None,
        }
    }

    fn ids(has_token: bool, ask: &ListAsk) -> Vec<String> {
        list(has_token, ask).units.iter().map(|unit| unit.id.to_string()).collect()
    }

    #[test]
    fn each_list_names_its_units() {
        use PullRequestScope::{CreatedByMe, Repository, ReviewRequested, Visible};
        let cases: [(bool, ListAsk, &[&str]); 7] = [
            (true, ask(Visible, None, &[]), &["mine:created:open", "reach:all:open"]),
            (false, ask(Visible, None, &[]), &["reach:all:open"]),
            (true, ask(CreatedByMe, None, &[]), &["mine:created:open"]),
            (true, ask(ReviewRequested, None, &[]), &["reach:review:open"]),
            (true, ask(Repository, Some("acme/app"), &[]), &["repo:acme/app:all:open"]),
            (
                true,
                ask(ReviewRequested, None, &["acme/app", "octo/site"]),
                &["repo:acme/app:review:open", "repo:octo/site:review:open"],
            ),
            (true, ask(Repository, None, &[]), &[]),
        ];
        for (has_token, ask, expected) in cases {
            assert_eq!(ids(has_token, &ask), expected, "{ask:?}");
        }
    }

    #[test]
    fn unit_ids_round_trip_and_foreign_ones_are_refused() {
        let specs = [
            Spec {
                place: Place::Repository("acme/app".into()),
                what: What::All,
                state: StateFilter::All,
            },
            Spec {
                place: Place::Found("acme/app".into()),
                what: What::Review,
                state: StateFilter::Merged,
            },
            Spec { place: Place::Reach, what: What::Created, state: StateFilter::Closed },
            Spec { place: Place::Mine, what: What::Created, state: StateFilter::Open },
        ];
        for spec in specs {
            assert_eq!(Spec::parse(&spec.id()), Some(spec.clone()), "{}", spec.id());
        }
        for id in
            ["repo::all:open", "repo:acme:all:open", "mine:all:open", "other:acme/app:all:open"]
        {
            assert_eq!(Spec::parse(&UnitId::new(id)), None, "{id}");
        }
    }

    /// One unit id has one description: the repository page and a star plan it alike, and no ask
    /// plans `Named`.
    #[test]
    fn the_page_and_a_star_plan_one_unit_alike_and_none_is_named() {
        use PullRequestScope::{CreatedByMe, Repository, ReviewRequested, Visible};
        for state in [StateFilter::Open, StateFilter::Merged, StateFilter::Closed, StateFilter::All]
        {
            let page = ListAsk { state, ..ask(Repository, Some("acme/app"), &[]) };
            let star = ListAsk { state, ..ask(Visible, None, &["acme/app"]) };
            assert_eq!(list(true, &page).units, list(true, &star).units, "{state:?}");
            for scope in [Visible, CreatedByMe, ReviewRequested, Repository] {
                for has_token in [true, false] {
                    let asked = ListAsk { state, ..ask(scope, Some("acme/app"), &[]) };
                    for unit in list(has_token, &asked).units {
                        assert_ne!(unit.rank, Rank::Named, "{}", unit.id);
                    }
                }
            }
        }
    }
}
