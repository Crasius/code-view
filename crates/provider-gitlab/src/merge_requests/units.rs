//! The units of a GitLab merge request list ([`review_core::listing`]): one per listing, each with
//! the URL and parameters it had before units, each answering or failing alone.
//!
//! - `repo:{key}:{what}:{state}`: one project's merge requests (`/projects/:id/merge_requests`).
//! - `group:{name}:{what}:{state}`: one group's, its subgroups' included (`/groups/:id/...`); the
//!   group endpoint needs no token for public groups.
//! - `mine:{what}:{state}`: what the token's user takes part in across GitLab (`/merge_requests`),
//!   for a connection without groups, where only that is bounded.
//!
//! `what` is the listing's filter: `all`, `created` (`scope=created_by_me`), `assigned`
//! (`scope=assigned_to_me`) or `review` (`reviewer_id` of the token's user).

use review_core::http::Api;
use review_core::listing::{
    Keep, ListAsk, ListUnit, Listed, Rank, UnitAnswer, UnitId, UnitKind, UnitRequest, UnitRows,
};
use review_core::{ProviderError, PullRequestScope, Result, StateFilter};

use crate::client::{ApiClient, group_path, project_path};

/// Rows one unit lists at most: the page size every list asked for before units.
const TOP: usize = 100;

/// Where a listing lists.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Place {
    Project(String),
    Group(String),
    Mine,
}

/// A listing's filter (see the module doc).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum What {
    All,
    Created,
    Assigned,
    Review,
}

impl What {
    const NAMES: [(Self, &'static str); 4] = [
        (Self::All, "all"),
        (Self::Created, "created"),
        (Self::Assigned, "assigned"),
        (Self::Review, "review"),
    ];

    fn name(self) -> &'static str {
        Self::NAMES.iter().find(|(what, _)| *what == self).map_or("", |(_, name)| name)
    }

    fn from_name(name: &str) -> Option<Self> {
        Self::NAMES.iter().find(|(_, known)| *known == name).map(|(what, _)| *what)
    }

    /// What lists `role`: everything, or the user's part.
    fn of(role: PullRequestScope) -> Self {
        match role {
            PullRequestScope::Visible | PullRequestScope::Repository => Self::All,
            PullRequestScope::CreatedByMe => Self::Created,
            PullRequestScope::ReviewRequested => Self::Review,
        }
    }
}

/// What a unit's id names: one listing.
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
            Place::Project(key) => format!("repo:{key}:{tail}"),
            Place::Group(name) => format!("group:{name}:{tail}"),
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
            ("repo", Some(key)) => Place::Project(key.to_owned()),
            ("group", Some(name)) => Place::Group(name.to_owned()),
            ("mine", None) => Place::Mine,
            _ => return None,
        };
        Some(Self { place, what, state })
    }

    fn unit(&self, rank: Rank) -> ListUnit {
        let (label, kind, repository) = match &self.place {
            Place::Project(key) => (key.clone(), UnitKind::Project, Some(key.clone())),
            Place::Group(name) => (format!("Group {name}"), UnitKind::Group, None),
            Place::Mine => (mine_label(self.what).to_owned(), UnitKind::Role, None),
        };
        ListUnit { id: self.id(), label, rank, api: Api::Rest, kind, repository, batch: 1 }
    }

    /// The listing's path and the parameters beside the state and order.
    fn request(&self, client: &ApiClient, me: Option<&Result<u64>>) -> Result<(String, Filter)> {
        let path = match &self.place {
            Place::Project(key) => format!("{}/merge_requests", project_path(key)),
            Place::Group(name) => format!("{}/merge_requests", group_path(name)),
            Place::Mine => "/merge_requests".to_owned(),
        };
        let scope = |scope: &str| ("scope", scope.to_owned());
        let filter = match self.what {
            // A project's whole list names no scope; elsewhere "all" bounds it to the place.
            What::All if matches!(self.place, Place::Project(_)) => Vec::new(),
            What::All => vec![scope("all")],
            What::Created | What::Assigned => {
                client.require_token("Listing your merge requests")?;
                let name =
                    if self.what == What::Created { "created_by_me" } else { "assigned_to_me" };
                vec![scope(name)]
            }
            What::Review => {
                let me = me.ok_or_else(|| ProviderError::Local("The user was not read.".into()))?;
                vec![scope("all"), ("reviewer_id", me.clone()?.to_string())]
            }
        };
        Ok((path, filter))
    }
}

type Filter = Vec<(&'static str, String)>;

fn mine_label(what: What) -> &'static str {
    match what {
        What::Created => "Created by me",
        What::Assigned => "Assigned to me",
        What::Review | What::All => "Review requested",
    }
}

/// The units of `ask` on a connection to `groups`: its repositories (starred) one project unit
/// each; a project's list or the user's part of it; else one unit per group, or without groups
/// what the user takes part in.
pub(crate) fn list(groups: &[String], ask: &ListAsk) -> Listed {
    let state = ask.state;
    let spec = |place: Place, what: What| Spec { place, what, state };
    let units = if ask.repositories.is_empty() {
        let specs = match (ask.scope, &ask.repository) {
            // A repository's list without a repository lists nothing.
            (PullRequestScope::Repository, None) => Vec::new(),
            (PullRequestScope::Visible, _) if groups.is_empty() => {
                [What::Created, What::Assigned, What::Review]
                    .map(|what| spec(Place::Mine, what))
                    .to_vec()
            }
            (PullRequestScope::Visible, _) | (_, None) if !groups.is_empty() => {
                let what = What::of(ask.scope);
                groups.iter().map(|group| spec(Place::Group(group.clone()), what)).collect()
            }
            (_, None) => vec![spec(Place::Mine, What::of(ask.scope))],
            (role, Some(key)) => vec![spec(Place::Project(key.clone()), What::of(role))],
        };
        let rank = match (&ask.repository, ask.scope) {
            (Some(_), _) => Rank::Named,
            (None, PullRequestScope::Visible) if !groups.is_empty() => Rank::Rest,
            (None, _) => Rank::Mine,
        };
        specs.iter().map(|spec| spec.unit(rank)).collect()
    } else {
        let what = What::of(ask.scope.in_repository());
        let projects = ask.repositories.iter().map(|key| spec(Place::Project(key.clone()), what));
        projects.map(|project| project.unit(Rank::Favorite)).collect()
    };
    Listed { units, keep: Keep::All }
}

/// Answers every unit of `requests` one after another in their order, each on its own. The user
/// a `review` unit filters by is read first, once, as before units.
pub(crate) async fn load(client: &ApiClient, requests: &[UnitRequest]) -> Vec<UnitAnswer> {
    let specs: Vec<Option<Spec>> =
        requests.iter().map(|request| Spec::parse(&request.unit.id)).collect();
    let needs_me = specs.iter().flatten().any(|spec| spec.what == What::Review);
    let me = if needs_me { Some(client.me().await.map(|me| me.id)) } else { None };
    let mut answers = Vec::with_capacity(requests.len());
    for (request, spec) in requests.iter().zip(specs) {
        let outcome = match spec {
            Some(spec) => answer(client, &spec, me.as_ref()).await,
            None => Err(ProviderError::Local(format!("GitLab lists no unit {}.", request.unit.id))),
        };
        answers.push(UnitAnswer { unit: request.unit.id.clone(), outcome });
    }
    answers
}

async fn answer(client: &ApiClient, spec: &Spec, me: Option<&Result<u64>>) -> Result<UnitRows> {
    let (path, filter) = spec.request(client, me)?;
    let rows = super::listing(client, &path, spec.state, &filter, TOP).await?;
    Ok(UnitRows::full(rows, TOP))
}

#[cfg(test)]
mod tests {
    use review_core::StateFilter;

    use super::{Place, Spec, What};

    #[test]
    fn unit_ids_name_their_listing() {
        let specs = [
            Spec { place: Place::Project("a/b".into()), what: What::All, state: StateFilter::Open },
            Spec {
                place: Place::Group("infra".into()),
                what: What::Review,
                state: StateFilter::All,
            },
            Spec { place: Place::Mine, what: What::Assigned, state: StateFilter::Merged },
        ];
        let ids: Vec<String> = specs.iter().map(|spec| spec.id().to_string()).collect();
        assert_eq!(ids, ["repo:a/b:all:open", "group:infra:review:all", "mine:assigned:merged"]);
        for spec in specs {
            assert_eq!(Spec::parse(&spec.id()), Some(spec));
        }
    }
}
