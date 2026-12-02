//! The units of a GitHub pull request list ([`review_core::listing`]), each answered by the
//! request it took before units existed:
//!
//! - `all:{role}:{state}`: the overview's search across the owners' repositories (GraphQL, needs a
//!   token), cut at [`TOP`] rows by creation. Without a token it is still listed and fails with
//!   the search's refusal, the error the card showed before units.
//! - `repo:{key}:repository:{state}`: one repository's own list through REST.
//! - `repo:{key}:{role}:{state}` for any other role: one repository's part of a search that covers
//!   [`super::repositories_per_search`] repositories (GraphQL, needs a token); the repositories of
//!   one [`load`] share their searches, and each gets its own rows. A row under a name no unit of
//!   its search asked for (a repository renamed or moved since it was starred) goes to the
//!   search's first unit, so the list keeps it. A failed search fails each of its repositories.
//!   Without a token a starred repository's whole list goes through REST; the user's part still
//!   needs the search.
//!
//! The ids name role and state, so a unit always goes through the request it names.

use review_core::http::Api;
use review_core::listing::{
    Keep, ListAsk, ListUnit, Listed, Rank, Truncated, UnitAnswer, UnitId, UnitKind, UnitRequest,
    UnitRows,
};
use review_core::{ProviderError, PullRequestScope, PullRequestSummary, Result, StateFilter};

use crate::client::GitHubClient;
use crate::sso;

/// Rows one unit lists at most: the page size every list asked for before units.
pub(crate) const TOP: usize = 100;

/// What a unit's id names.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Spec {
    Overview { role: PullRequestScope, state: StateFilter },
    Repository { key: String, role: PullRequestScope, state: StateFilter },
}

impl Spec {
    fn id(&self) -> UnitId {
        match self {
            Self::Overview { role, state } => {
                UnitId::new(&format!("all:{}:{}", role.name(), state.name()))
            }
            Self::Repository { key, role, state } => {
                UnitId::new(&format!("repo:{key}:{}:{}", role.name(), state.name()))
            }
        }
    }

    /// The spec `id` names; `None` for an id this provider did not make.
    fn parse(id: &UnitId) -> Option<Self> {
        let (kind, rest) = id.as_str().split_once(':')?;
        let mut parts = rest.rsplitn(3, ':');
        let state = StateFilter::from_name(parts.next()?)?;
        let role = PullRequestScope::from_name(parts.next()?)?;
        match (kind, parts.next()) {
            ("all", None) => Some(Self::Overview { role, state }),
            ("repo", Some(key)) => Some(Self::Repository { key: key.to_owned(), role, state }),
            _ => None,
        }
    }

    fn unit(&self, rank: Rank) -> ListUnit {
        let (label, api, kind, repository, batch) = match self {
            Self::Overview { role, .. } => {
                (overview_label(*role).to_owned(), Api::GraphQl, UnitKind::Role, None, 1)
            }
            Self::Repository { key, role: PullRequestScope::Repository, .. } => {
                (key.clone(), Api::Rest, UnitKind::Repository, Some(key.clone()), 1)
            }
            Self::Repository { key, .. } => {
                let batch = super::repositories_per_search(TOP);
                (key.clone(), Api::GraphQl, UnitKind::Repository, Some(key.clone()), batch)
            }
        };
        ListUnit { id: self.id(), label, rank, api, kind, repository, batch }
    }
}

fn overview_label(role: PullRequestScope) -> &'static str {
    match role {
        PullRequestScope::CreatedByMe => "Created by me",
        PullRequestScope::ReviewRequested => "Review requested",
        PullRequestScope::Visible | PullRequestScope::Repository => "All pull requests",
    }
}

/// The units of `ask` on a connection with or without a token: its repositories (starred, rank
/// [`Rank::Favorite`]) one unit each, else its repository's list or the user's part of it, else
/// the overview's search.
pub(crate) fn list(has_token: bool, ask: &ListAsk) -> Listed {
    let state = ask.state;
    let units = if ask.repositories.is_empty() {
        let spec = match (ask.scope, &ask.repository) {
            // A repository's list without a repository lists nothing.
            (PullRequestScope::Repository, None) => None,
            (PullRequestScope::Visible, _) | (_, None) => {
                Some(Spec::Overview { role: ask.scope, state })
            }
            (role, Some(key)) => Some(Spec::Repository { key: key.clone(), role, state }),
        };
        // Only a repository unit names a repository: a lease that names one finds it there.
        let rank = |spec: &Spec| match spec {
            Spec::Repository { .. } => Rank::Named,
            Spec::Overview { .. } => Rank::Mine,
        };
        spec.iter().map(|spec| spec.unit(rank(spec))).collect()
    } else {
        // The search needs a token; without one each repository lists through REST.
        let role = if has_token { ask.scope } else { ask.scope.in_repository() };
        let spec = |key: &String| Spec::Repository { key: key.clone(), role, state };
        ask.repositories.iter().map(|key| spec(key).unit(Rank::Favorite)).collect()
    };
    Listed { units, keep: Keep::All }
}

/// The searched repositories of one role and state: (request index, repository) of each, in
/// their order.
type Searched = (PullRequestScope, StateFilter, Vec<(usize, String)>);

/// Answers every unit of `requests` in their order; the searched repositories share their
/// searches (see the module doc).
pub(crate) async fn load(client: &GitHubClient, requests: &[UnitRequest]) -> Vec<UnitAnswer> {
    let mut answers: Vec<Option<Result<UnitRows>>> = vec![None; requests.len()];
    let mut searched: Vec<Searched> = Vec::new();
    for (index, request) in requests.iter().enumerate() {
        let answer = match Spec::parse(&request.unit.id) {
            None => Err(ProviderError::Local(format!("GitHub lists no unit {}.", request.unit.id))),
            Some(Spec::Overview { role, state }) => overview(client, role, state).await,
            Some(Spec::Repository { key, role: PullRequestScope::Repository, state }) => {
                let rows = super::list_repository(client, &key, state, TOP).await;
                rows.map(|rows| UnitRows::full(rows).cut_at(TOP))
            }
            Some(Spec::Repository { key, role, state }) => {
                match searched.iter_mut().find(|known| (known.0, known.1) == (role, state)) {
                    Some((_, _, keys)) => keys.push((index, key)),
                    None => searched.push((role, state, vec![(index, key)])),
                }
                continue;
            }
        };
        answers[index] = Some(answer);
    }
    for (role, state, keys) in searched {
        for chunk in keys.chunks(super::repositories_per_search(TOP)) {
            let repositories: Vec<String> = chunk.iter().map(|(_, key)| key.clone()).collect();
            let found = super::list_repositories(client, &repositories, role, state, TOP).await;
            let mut split = found.map(|rows| split_by_repository(rows, &repositories));
            for (position, (index, _)) in chunk.iter().enumerate() {
                answers[*index] = Some(match &mut split {
                    Ok(parts) => {
                        Ok(UnitRows::full(std::mem::take(&mut parts[position])).cut_at(TOP))
                    }
                    Err(error) => Err(error.clone()),
                });
            }
        }
    }
    requests
        .iter()
        .zip(answers)
        .map(|(request, outcome)| UnitAnswer {
            unit: request.unit.id.clone(),
            outcome: outcome.unwrap_or_else(|| {
                Err(ProviderError::Local(format!("{} was not loaded.", request.unit.id)))
            }),
        })
        .collect()
}

/// The overview's search, cut at [`TOP`] rows; what single sign-on hid is the unit's access
/// problem.
async fn overview(
    client: &GitHubClient,
    role: PullRequestScope,
    state: StateFilter,
) -> Result<UnitRows> {
    let found = super::list_search(client, role, state, TOP).await?;
    let shown = found.rows.len();
    Ok(UnitRows {
        truncated: found.has_more.then_some(Truncated { shown, total: None }),
        access: sso::problem(client.connection(), &client.partial()),
        ..UnitRows::full(found.rows)
    })
}

/// The rows of one search split by `repositories`, in their order, each matched without regard to
/// case as GitHub matches them. A row of a repository none of them names goes to the first, so
/// the list keeps it (see the module doc).
fn split_by_repository(
    rows: Vec<PullRequestSummary>,
    repositories: &[String],
) -> Vec<Vec<PullRequestSummary>> {
    let mut parts = vec![Vec::new(); repositories.len()];
    for row in rows {
        let named = |key: &String| row.repository_key.eq_ignore_ascii_case(key);
        let position = repositories.iter().position(named).unwrap_or(0);
        if let Some(part) = parts.get_mut(position) {
            part.push(row);
        }
    }
    parts
}

#[cfg(test)]
mod tests {
    use review_core::listing::{ListAsk, Rank};
    use review_core::{PullRequestScope, StateFilter};

    use super::{Spec, list};

    #[test]
    fn unit_ids_name_their_request() {
        let specs = [
            Spec::Overview { role: PullRequestScope::ReviewRequested, state: StateFilter::Open },
            Spec::Repository {
                key: "acme/site".into(),
                role: PullRequestScope::Repository,
                state: StateFilter::Merged,
            },
        ];
        let ids: Vec<String> = specs.iter().map(|spec| spec.id().to_string()).collect();
        assert_eq!(ids, ["all:review:open", "repo:acme/site:repository:merged"]);
        for spec in specs {
            assert_eq!(Spec::parse(&spec.id()), Some(spec));
        }
        assert_eq!(Spec::parse(&review_core::listing::UnitId::new("owner:acme")), None);
        // A repository beside a visible list leaves the overview unit unnamed.
        let ask = ListAsk {
            scope: PullRequestScope::Visible,
            state: StateFilter::Open,
            repository: Some("acme/site".into()),
            repositories: Vec::new(),
            window: None,
        };
        let units = list(true, &ask).units;
        let ranks: Vec<Rank> = units.iter().map(|unit| unit.rank).collect();
        assert_eq!(ranks, [Rank::Mine]);
    }
}
