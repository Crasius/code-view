//! The units of an Azure DevOps pull request list ([`review_core::listing`]), each answered by
//! the request it took before units:
//!
//! - `org:{name}:{role}:{state}`: one organization's pull requests through the organization-level
//!   list (`{org}/_apis/git/pullrequests`, the project segment left out). That level is not
//!   documented; the documented project-level list replaces it in a later wave (`prl-azure`).
//! - `repo:{key}:{role}:{state}`: one repository's list.
//!
//! The units of one [`load`] are asked at the same time, each answering or failing alone.

use futures_util::future::join_all;
use review_core::http::Api;
use review_core::listing::{
    Keep, ListAsk, ListUnit, Listed, Rank, UnitAnswer, UnitId, UnitKind, UnitRequest, UnitRows,
};
use review_core::{ProviderError, PullRequestScope, Result, StateFilter};

use crate::client::{Client, RepoKey};
use crate::identity::CurrentUsers;

/// Rows one unit lists at most: the page size every list asked for before units. A unit that
/// reached it is marked truncated ([`UnitRows::cut_at`]): it may have had more, or exactly this
/// many.
const TOP: usize = 100;

/// Where a unit lists.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Place {
    Organization(String),
    Repository(String),
}

/// What a unit's id names.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Spec {
    place: Place,
    role: PullRequestScope,
    state: StateFilter,
}

impl Spec {
    fn id(&self) -> UnitId {
        let tail = format!("{}:{}", self.role.name(), self.state.name());
        UnitId::new(&match &self.place {
            Place::Organization(name) => format!("org:{name}:{tail}"),
            Place::Repository(key) => format!("repo:{key}:{tail}"),
        })
    }

    /// The spec `id` names; `None` for an id this provider did not make.
    fn parse(id: &UnitId) -> Option<Self> {
        let (kind, rest) = id.as_str().split_once(':')?;
        let mut parts = rest.rsplitn(3, ':');
        let state = StateFilter::from_name(parts.next()?)?;
        let role = PullRequestScope::from_name(parts.next()?)?;
        let place = match (kind, parts.next()?) {
            ("org", name) => Place::Organization(name.to_owned()),
            ("repo", key) => Place::Repository(key.to_owned()),
            _ => return None,
        };
        Some(Self { place, role, state })
    }

    fn unit(&self, rank: Rank) -> ListUnit {
        let (label, kind, repository) = match &self.place {
            Place::Organization(name) => (name.clone(), UnitKind::Owner, None),
            Place::Repository(key) => (key.clone(), UnitKind::Repository, Some(key.clone())),
        };
        ListUnit { id: self.id(), label, rank, api: Api::Rest, kind, repository, batch: 1 }
    }
}

/// The units of `ask` on a connection to `organizations`: its repositories (starred) one unit
/// each; a repository's list or the user's part of it; else one unit per organization.
pub(crate) fn list(organizations: &[String], ask: &ListAsk) -> Listed {
    let state = ask.state;
    let spec = |place: Place, role: PullRequestScope| Spec { place, role, state };
    let units = if ask.repositories.is_empty() {
        match (ask.scope, &ask.repository) {
            // A repository's list without a repository lists nothing.
            (PullRequestScope::Repository, None) => Vec::new(),
            (role @ PullRequestScope::Visible, _) | (role, None) => organizations
                .iter()
                .map(|name| spec(Place::Organization(name.clone()), role).unit(Rank::Mine))
                .collect(),
            (role, Some(key)) => vec![spec(Place::Repository(key.clone()), role).unit(Rank::Named)],
        }
    } else {
        let role = ask.scope.in_repository();
        let repositories = ask.repositories.iter();
        repositories
            .map(|key| spec(Place::Repository(key.clone()), role).unit(Rank::Favorite))
            .collect()
    };
    Listed { units, keep: Keep::All }
}

/// Answers every unit of `requests` at the same time, on the calling task (not spawned, so the
/// connection's scopes stay in force), one answer each in their order.
pub(crate) async fn load(
    client: &Client,
    users: &CurrentUsers,
    requests: &[UnitRequest],
) -> Vec<UnitAnswer> {
    let answers = requests.iter().map(|request| async {
        let outcome = match Spec::parse(&request.unit.id) {
            Some(spec) => answer(client, users, &spec).await,
            None => Err(ProviderError::Local(format!(
                "Azure DevOps lists no unit {}.",
                request.unit.id
            ))),
        };
        UnitAnswer { unit: request.unit.id.clone(), outcome }
    });
    join_all(answers).await
}

async fn answer(client: &Client, users: &CurrentUsers, spec: &Spec) -> Result<UnitRows> {
    let rows = match &spec.place {
        Place::Organization(name) => {
            let url = client.organization_api(name, "git/pullrequests");
            super::listing(client, users, name, &url, spec.role, spec.state, TOP).await?
        }
        Place::Repository(key) => {
            let repo = RepoKey::parse(key)?;
            let url = client.repository_api(repo, "pullrequests");
            let organization = repo.organization;
            super::listing(client, users, organization, &url, spec.role, spec.state, TOP).await?
        }
    };
    Ok(UnitRows::full(rows).cut_at(TOP))
}

#[cfg(test)]
mod tests {
    use review_core::listing::{ListAsk, Rank};
    use review_core::{PullRequestScope, StateFilter};

    use super::{Place, Spec, list};

    #[test]
    fn unit_ids_name_their_listing() {
        let specs = [
            Spec {
                place: Place::Organization("north".into()),
                role: PullRequestScope::CreatedByMe,
                state: StateFilter::Open,
            },
            Spec {
                place: Place::Repository("north/Shop/web".into()),
                role: PullRequestScope::Repository,
                state: StateFilter::All,
            },
        ];
        let ids: Vec<String> = specs.iter().map(|spec| spec.id().to_string()).collect();
        assert_eq!(ids, ["org:north:created:open", "repo:north/Shop/web:repository:all"]);
        for spec in specs {
            assert_eq!(Spec::parse(&spec.id()), Some(spec));
        }
        // A repository beside a visible list leaves the organization units unnamed.
        let ask = ListAsk {
            scope: PullRequestScope::Visible,
            state: StateFilter::Open,
            repository: Some("north/Shop/web".into()),
            repositories: Vec::new(),
            window: None,
        };
        let units = list(&["north".into()], &ask).units;
        let ranks: Vec<Rank> = units.iter().map(|unit| unit.rank).collect();
        assert_eq!(ranks, [Rank::Mine]);
    }
}
