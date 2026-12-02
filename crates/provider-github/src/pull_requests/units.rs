//! The units of a GitHub pull request list ([`review_core::listing`]). A list is the set of units a
//! host answers on its own, so the owner's own rows land after one round trip, one owner that
//! fails keeps the others' rows, and a role switch reads the rows the shared units already hold.
//!
//! - `mine:involved:{state}`: `is:pr involves:@me` and `mine:review:{state}`:
//!   `is:pr review-requested:@me` (GraphQL search, full node). (docs: "find issues and pull
//!   requests you have created or have interacted with by following the desired qualifier with
//!   @me" and "Any qualifier that works with a username allows you to limit your search" to your
//!   own; `involves` is "a logical OR between the author, assignee, mentions, and commenter
//!   qualifiers", `review-requested:USERNAME` "matches pull requests where a specific person is
//!   requested for review"; searching-issues-and-pull-requests, also on GitHub Enterprise Server.)
//!   Every page to the end, at most 1,000 rows (docs: the search maximum). "Created by me" keeps
//!   the rows of `mine:involved` its login wrote (`Keep::AuthoredBy`), "Review requested" is
//!   `mine:review`, "All" is both, `reach` and the owner units: a role switch sends nothing.
//!   Before any answer named the login in this process, "Created by me" asks `author:@me`
//!   (`mine:created:{state}`) and a role inside repositories searches each one
//!   (`repo:{key}:{role}:{state}`), since a keep rule needs the login.
//! - `reach:{state}`: `GET /user` and every page of `GET /user/orgs`; no rows, the owner units it
//!   finds (`found`). Reused for [`owners::REACH_TTL`], also while an organization is blocked by
//!   single sign-on. With chosen owners it only learns the login.
//! - `owner:{name}:{state}`: `is:pr org:{name}` or `user:{name}` (slim node), with
//!   `updated:>={date}` when the load carries a window, which the answer names; at most
//!   [`OWNER_ROWS`] rows. An organization single sign-on hides answers with its access problem.
//! - `repo:{key}:{state}`: `GET /repos/{o}/{r}/pulls?state&sort=updated&direction=desc&per_page=100`
//!   through the conditional cache (a page answered 304 brings its cached body), at most
//!   [`REPOSITORY_ROWS`] rows. Without a token only these are named; an overview without a token
//!   names `mine:involved`, which fails with the search's refusal without a request.
//!
//! The ids name kind, owner or repository and state, so a unit always goes through the request
//! it names. Every unit of a load answers on its own, the independent ones side by side.

mod search;

use futures_util::future::join_all;
use review_core::http::Api;
use review_core::listing::{
    Keep, ListAsk, ListUnit, Listed, Rank, Truncated, UnitAnswer, UnitId, UnitKind, UnitRequest,
    UnitRows,
};
use review_core::{ProviderError, PullRequestScope, Result, StateFilter};

use self::search::{MAX_SEARCH_RESULTS, Node, Search};
use crate::client::GitHubClient;
use crate::owners;
use crate::sso;

/// Rows an owner unit lists at most: our own number.
pub(crate) const OWNER_ROWS: usize = 300;

/// Rows a repository unit lists at most: our own number (ten pages of 100).
pub(crate) const REPOSITORY_ROWS: usize = 1000;

/// What a unit's id names.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Spec {
    /// `mine:involved`, `mine:review` or `mine:created`: the owner's role across the host.
    Mine {
        role: Role,
        state: StateFilter,
    },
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
    /// The owner's role inside one repository, searched while the login is unknown.
    RepositoryRole {
        key: String,
        role: PullRequestScope,
        state: StateFilter,
    },
}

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

impl Spec {
    fn id(&self) -> UnitId {
        let id = match self {
            Self::Mine { role, state } => format!("mine:{}:{}", role.name(), state.name()),
            Self::Reach { state } => format!("reach:{}", state.name()),
            Self::Owner { name, state } => format!("owner:{name}:{}", state.name()),
            Self::Repository { key, state } => format!("repo:{key}:{}", state.name()),
            Self::RepositoryRole { key, role, state } => {
                format!("repo:{key}:{}:{}", role.name(), state.name())
            }
        };
        UnitId::new(&id)
    }

    /// The spec `id` names; `None` for an id this provider did not make.
    fn parse(id: &UnitId) -> Option<Self> {
        let (kind, rest) = id.as_str().split_once(':')?;
        let (rest, state) = rest.rsplit_once(':').unwrap_or(("", rest));
        let state = StateFilter::from_name(state)?;
        match kind {
            "mine" => Some(Self::Mine { role: Role::from_name(rest)?, state }),
            "reach" if rest.is_empty() => Some(Self::Reach { state }),
            "owner" if !rest.is_empty() => Some(Self::Owner { name: rest.to_owned(), state }),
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
        let (label, api, kind, repository) = match self {
            Self::Mine { role, .. } => {
                let label = match role {
                    Role::Involved => "Involving you",
                    Role::Review => "Review requested",
                    Role::Created => "Created by me",
                };
                (label.to_owned(), Api::GraphQl, UnitKind::Role, None)
            }
            Self::Reach { .. } => {
                ("Your organizations".to_owned(), Api::Rest, UnitKind::Reach, None)
            }
            Self::Owner { name, .. } => (name.clone(), Api::GraphQl, UnitKind::Owner, None),
            Self::Repository { key, .. } => {
                (key.clone(), Api::Rest, UnitKind::Repository, Some(key.clone()))
            }
            Self::RepositoryRole { key, .. } => {
                (key.clone(), Api::GraphQl, UnitKind::Repository, Some(key.clone()))
            }
        };
        ListUnit { id: self.id(), label, rank, api, kind, repository, batch: 1 }
    }
}

/// The units of `ask` on `client`'s connection, without a request (see the module doc).
pub(crate) fn list(client: &GitHubClient, ask: &ListAsk) -> Listed {
    let state = ask.state;
    let has_token = client.has_token();
    let login = client.login();
    if !ask.repositories.is_empty() || ask.scope == PullRequestScope::Repository {
        let (repositories, rank) = if ask.repositories.is_empty() {
            (ask.repository.iter().cloned().collect::<Vec<_>>(), Rank::Named)
        } else {
            (ask.repositories.clone(), Rank::Favorite)
        };
        return in_repositories(&repositories, rank, ask.scope, state, has_token, login.as_deref());
    }
    if !has_token {
        // The search needs a token: the overview's unit fails with its refusal, sending nothing.
        let mine = Spec::Mine { role: Role::Involved, state };
        return Listed { units: vec![mine.unit(Rank::Mine)], keep: Keep::All };
    }
    match (ask.scope, &ask.repository, login) {
        (PullRequestScope::CreatedByMe | PullRequestScope::ReviewRequested, Some(key), login) => {
            in_repositories(
                std::slice::from_ref(key),
                Rank::Named,
                ask.scope,
                state,
                true,
                login.as_deref(),
            )
        }
        (PullRequestScope::CreatedByMe, None, Some(login)) => Listed {
            units: vec![Spec::Mine { role: Role::Involved, state }.unit(Rank::Mine)],
            keep: Keep::AuthoredBy(login),
        },
        (PullRequestScope::CreatedByMe, None, None) => Listed {
            units: vec![Spec::Mine { role: Role::Created, state }.unit(Rank::Mine)],
            keep: Keep::All,
        },
        (PullRequestScope::ReviewRequested, None, _) => Listed {
            units: vec![Spec::Mine { role: Role::Review, state }.unit(Rank::Mine)],
            keep: Keep::All,
        },
        // "All", also beside a repository: the roles, the reach and the chosen owners.
        _ => {
            let fixed = [
                Spec::Mine { role: Role::Involved, state },
                Spec::Mine { role: Role::Review, state },
                Spec::Reach { state },
            ];
            let chosen = chosen_owners(client).map(|name| Spec::Owner { name, state });
            let units = fixed.into_iter().map(|spec| spec.unit(Rank::Mine));
            let owners = chosen.map(|spec| spec.unit(Rank::Rest));
            Listed { units: units.chain(owners).collect(), keep: Keep::All }
        }
    }
}

/// The units of `repositories`: each one's REST list, kept to the owner's `role` by login. While
/// the login is unknown, a role searches each repository instead; without a token the role is
/// not applied (the search is closed, REST cannot tell it).
fn in_repositories(
    repositories: &[String],
    rank: Rank,
    role: PullRequestScope,
    state: StateFilter,
    has_token: bool,
    login: Option<&str>,
) -> Listed {
    let keep = match (role, login) {
        (PullRequestScope::CreatedByMe, Some(login)) if has_token => Keep::AuthoredBy(login.into()),
        (PullRequestScope::ReviewRequested, Some(login)) if has_token => {
            Keep::ReviewRequestedOf(login.into())
        }
        _ => Keep::All,
    };
    let searches = has_token && keep == Keep::All && !role_qualifier(role).is_empty();
    let spec = |key: &String| {
        if searches {
            Spec::RepositoryRole { key: key.clone(), role, state }
        } else {
            Spec::Repository { key: key.clone(), state }
        }
    };
    Listed { units: repositories.iter().map(|key| spec(key).unit(rank)).collect(), keep }
}

/// The owners the connection chose ("Everything this token can see" chooses none).
fn chosen_owners(client: &GitHubClient) -> impl Iterator<Item = String> + '_ {
    let chosen = client.connection().organizations.iter().map(|owner| owner.trim());
    chosen.filter(|owner| !owner.is_empty()).map(str::to_owned)
}

/// Answers every unit of `requests` in their order, each on its own and side by side.
pub(crate) async fn load(client: &GitHubClient, requests: &[UnitRequest]) -> Vec<UnitAnswer> {
    join_all(requests.iter().map(|request| async move {
        let outcome = match Spec::parse(&request.unit.id) {
            Some(spec) => answer(client, spec, request).await,
            None => Err(ProviderError::Local(format!("GitHub lists no unit {}.", request.unit.id))),
        };
        UnitAnswer { unit: request.unit.id.clone(), outcome }
    }))
    .await
}

async fn answer(client: &GitHubClient, spec: Spec, request: &UnitRequest) -> Result<UnitRows> {
    match spec {
        Spec::Mine { role, state } => {
            let query = search::query(state, &[role.qualifier()]);
            role_search(client, &query, request).await
        }
        Spec::RepositoryRole { key, role, state } => {
            let repository = format!("repo:{key}");
            let query = search::query(state, &[role_qualifier(role), &repository]);
            role_search(client, &query, request).await
        }
        Spec::Reach { state } => reach(client, state).await,
        Spec::Owner { name, state } => owner(client, &name, state, request).await,
        Spec::Repository { key, state } => {
            let rows = super::list_repository(client, &key, state, REPOSITORY_ROWS).await?;
            Ok(UnitRows::full(rows).cut_at(REPOSITORY_ROWS))
        }
    }
}

/// A role search: the full node, every page to the search maximum.
async fn role_search(
    client: &GitHubClient,
    query: &str,
    request: &UnitRequest,
) -> Result<UnitRows> {
    client.require_token("Listing pull requests across repositories")?;
    let search = Search {
        query,
        node: Node::Full,
        limit: MAX_SEARCH_RESULTS,
        page_size: request.page_size,
        is_spaced: false,
    };
    Ok(rows_of(search::pages(client, search).await?))
}

/// An owner's search: the slim node, the asked window, at most [`OWNER_ROWS`] rows.
async fn owner(
    client: &GitHubClient,
    name: &str,
    state: StateFilter,
    request: &UnitRequest,
) -> Result<UnitRows> {
    client.require_token("Listing pull requests across repositories")?;
    let qualifier = owners::owner_kind(client, name).await?.search_qualifier(name);
    let since = request.window.map(search::updated_since);
    let terms: Vec<&str> = std::iter::once(qualifier.as_str()).chain(since.as_deref()).collect();
    let query = search::query(state, &terms);
    let search = Search {
        query: &query,
        node: Node::Slim,
        limit: OWNER_ROWS,
        page_size: request.page_size,
        is_spaced: true,
    };
    Ok(UnitRows { window: request.window, ..rows_of(search::pages(client, search).await?) })
}

fn rows_of(found: search::Searched) -> UnitRows {
    let shown = found.rows.len();
    UnitRows {
        truncated: found.has_more.then_some(Truncated { shown, total: None }),
        page_size: found.page_size,
        access: found.access,
        ..UnitRows::full(found.rows)
    }
}

/// The owners the token reaches as units of `state`; with chosen owners only the login.
async fn reach(client: &GitHubClient, state: StateFilter) -> Result<UnitRows> {
    client.require_token("Listing your organizations")?;
    if chosen_owners(client).next().is_some() {
        owners::login(client).await?;
        return Ok(UnitRows::full(Vec::new()));
    }
    let reach = owners::reach(client).await?;
    let named = reach.blocked.iter().filter_map(|blocked| blocked.login.clone());
    let names = std::iter::once(reach.login.clone()).chain(reach.organizations).chain(named);
    let found = names.map(|name| Spec::Owner { name, state }.unit(Rank::Rest)).collect();
    // An organization that could not be named has no unit of its own: the reach says it.
    let unnamed: Vec<sso::Blocked> =
        reach.blocked.into_iter().filter(|blocked| blocked.login.is_none()).collect();
    Ok(UnitRows {
        found,
        access: sso::problem(client.connection(), &unnamed),
        ..UnitRows::full(Vec::new())
    })
}

#[cfg(test)]
mod tests {
    use review_core::listing::UnitId;
    use review_core::{PullRequestScope, StateFilter};

    use super::{Role, Spec};

    #[test]
    fn unit_ids_name_their_request() {
        let open = StateFilter::Open;
        let specs = [
            Spec::Mine { role: Role::Involved, state: open },
            Spec::Mine { role: Role::Review, state: StateFilter::Merged },
            Spec::Reach { state: open },
            Spec::Owner { name: "acme".into(), state: StateFilter::All },
            Spec::Repository { key: "acme/site".into(), state: StateFilter::Closed },
            Spec::RepositoryRole {
                key: "acme/site".into(),
                role: PullRequestScope::CreatedByMe,
                state: open,
            },
        ];
        let ids: Vec<String> = specs.iter().map(|spec| spec.id().to_string()).collect();
        assert_eq!(
            ids,
            [
                "mine:involved:open",
                "mine:review:merged",
                "reach:open",
                "owner:acme:all",
                "repo:acme/site:closed",
                format!("repo:acme/site:{}:open", PullRequestScope::CreatedByMe.name()).as_str(),
            ]
        );
        for spec in specs {
            assert_eq!(Spec::parse(&spec.id()), Some(spec));
        }
        for unknown in ["all:visible:open", "reach", "owner::open", "mine:nobody:open"] {
            assert_eq!(Spec::parse(&UnitId::new(unknown)), None, "{unknown}");
        }
    }
}
