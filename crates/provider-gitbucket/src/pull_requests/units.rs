//! The units of a GitBucket pull request list ([`review_core::listing`]).
//!
//! GitBucket lists pull requests per repository only: no search, no listing across repositories,
//! no "mine". So every list is made of repository units, and the overview first asks which
//! repositories the connection reaches.
//!
//! | List | Unit ids | Request |
//! |---|---|---|
//! | repository page, repository filter, Favorites | `repo:{key}:{what}:{s}` each | `GET /repos/{key}/pulls` |
//! | overview | `reach:{what}:{s}`, then the `found:{key}:{what}:{s}` it names | `repositories.rs` (`reachable`), then `GET /repos/{key}/pulls` each |
//!
//! `{s}` is the state filter, `{what}` the role: `all`, `created` (`author={login}`) or `review`
//! (`assigned={login}`: GitBucket's assignees are its reviewers, so a review request is an
//! assignment, as `PullRequestScope::ReviewRequested` reads where a platform has none). A role
//! needs the login, so its units need a token and fail alone without one. The repository page's
//! "Reviewed by" asks nothing more: the page narrows its rows on the client to that person's
//! assignments.
//!
//! - The reach answers no rows and names one `found:` unit per repository it reaches, at most
//!   [`MAX_REPOSITORIES`] (ours); its answer is full, so a repository it no longer reaches leaves
//!   with its rows. A found unit carries its own id, not the `repo:` id of a starred repository:
//!   one unit id has one description, and the two rank apart (`Rest` against `Favorite`).
//! - Rows: the newest 100 by activity in every state (`pull_requests.rs`, ours), cut when the
//!   fourth page of 25 is full. They name their author by login (GitBucket has no profile names,
//!   `author_name: false`), every assignee as a reviewer without a vote (`Asked`: GitBucket has no
//!   reviews, an empty list means nobody is assigned), no checks and no line counts; the checks of
//!   rows on screen come through `row_statuses`.
//! - Every answer is the whole unit ([`UnitRows::full`]); a delta load asks the whole unit too,
//!   since GitBucket has no "updated since" filter.

use futures_util::future::join_all;
use review_core::http::Api;
use review_core::listing::{
    Keep, ListAsk, ListUnit, Listed, Rank, Reports, ReviewerReport, Truncated, UnitAnswer, UnitId,
    UnitKind, UnitRequest, UnitRows,
};
use review_core::{ProviderError, PullRequestScope, Result, StateFilter};

use crate::client::GitBucketClient;
use crate::pull_requests::{self, Filter};
use crate::repositories::{self, MAX_REPOSITORIES};

/// Where a unit lists.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Place {
    /// A repository the page names.
    Repository(String),
    /// A repository the overview's reach found.
    Found(String),
    /// The repositories the connection reaches, as units of their own.
    Reach,
}

/// A listing's role filter.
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
        })
    }

    /// The spec `id` names; `None` for an id this provider did not make.
    fn parse(id: &UnitId) -> Option<Self> {
        let (kind, rest) = id.as_str().split_once(':')?;
        let mut parts = rest.rsplitn(3, ':');
        let state = StateFilter::from_name(parts.next()?)?;
        let what = What::from_name(parts.next()?)?;
        let place = match (kind, parts.next()) {
            ("repo", Some(key)) if !key.is_empty() => Place::Repository(key.to_owned()),
            ("found", Some(key)) if !key.is_empty() => Place::Found(key.to_owned()),
            ("reach", None) => Place::Reach,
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
        };
        let reports = match self.place {
            Place::Reach => Reports::NOTHING,
            Place::Repository(_) | Place::Found(_) => {
                Reports { reviewers: ReviewerReport::Asked, ..Reports::NOTHING }
            }
        };
        ListUnit { id: self.id(), label, rank, api: Api::Rest, kind, repository, batch: 1, reports }
    }
}

/// The units of `ask` (module doc); every plan is final and keeps all rows.
pub(crate) fn list(ask: &ListAsk) -> Listed {
    let state = ask.state;
    let named = match ask.scope {
        _ if !ask.repositories.is_empty() => ask.repositories.as_slice(),
        PullRequestScope::Repository => ask.repository.as_slice(),
        _ => &[],
    };
    let specs: Vec<Spec> = if !named.is_empty() || ask.scope == PullRequestScope::Repository {
        let what = What::of(ask.scope.in_repository());
        named
            .iter()
            .map(|key| Spec { place: Place::Repository(key.clone()), what, state })
            .collect()
    } else {
        vec![Spec { place: Place::Reach, what: What::of(ask.scope), state }]
    };
    Listed { units: specs.iter().map(Spec::unit).collect(), keep: Keep::All, awaits: Vec::new() }
}

/// Answers every unit of `requests` side by side, each on its own, in their order.
pub(crate) async fn load(client: &GitBucketClient, requests: &[UnitRequest]) -> Vec<UnitAnswer> {
    let loads = requests.iter().map(|request| async move {
        let outcome = match Spec::parse(&request.unit.id) {
            Some(spec) => answer(client, spec).await,
            None => {
                Err(ProviderError::Local(format!("GitBucket lists no unit {}.", request.unit.id)))
            }
        };
        UnitAnswer { unit: request.unit.id.clone(), outcome }
    });
    join_all(loads).await
}

async fn answer(client: &GitBucketClient, spec: Spec) -> Result<UnitRows> {
    let key = match &spec.place {
        Place::Reach => return reach(client, spec.what, spec.state).await,
        Place::Repository(key) | Place::Found(key) => key,
    };
    let login = match spec.what {
        What::All => None,
        What::Created | What::Review => {
            client.require_token("Listing your pull requests")?;
            Some(client.login().await?)
        }
    };
    let filter = match (spec.what, login.as_deref()) {
        (What::Created, Some(login)) => Filter::AuthoredBy(login),
        (What::Review, Some(login)) => Filter::AssignedTo(login),
        _ => Filter::All,
    };
    let pages = pull_requests::list_repository(client, key, spec.state, filter).await?;
    let shown = pages.items.len();
    Ok(UnitRows {
        truncated: pages.has_more.then_some(Truncated { shown, total: None }),
        ..UnitRows::full(pages.items)
    })
}

/// No rows; one found unit per reachable repository.
async fn reach(client: &GitBucketClient, what: What, state: StateFilter) -> Result<UnitRows> {
    if what != What::All {
        client.require_token("Listing your pull requests")?;
    }
    let repositories = repositories::reachable(client).await?;
    let found = repositories
        .into_iter()
        .take(MAX_REPOSITORIES)
        .map(|repository| Spec { place: Place::Found(repository.full_name), what, state }.unit())
        .collect();
    Ok(UnitRows { found, ..UnitRows::full(Vec::new()) })
}

#[cfg(test)]
mod tests {
    use review_core::listing::{ListAsk, Rank, UnitKind};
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

    fn ids(ask: &ListAsk) -> Vec<String> {
        list(ask).units.iter().map(|unit| unit.id.to_string()).collect()
    }

    /// The overview asks the reach for its role; a repository page or a star asks the repository
    /// for the role inside it; a repository page without a repository lists nothing.
    #[test]
    fn each_list_names_its_units() {
        use PullRequestScope::{CreatedByMe, Repository, ReviewRequested, Visible};
        let cases: [(ListAsk, &[&str]); 6] = [
            (ask(Visible, None, &[]), &["reach:all:open"]),
            (ask(CreatedByMe, None, &[]), &["reach:created:open"]),
            (ask(ReviewRequested, None, &[]), &["reach:review:open"]),
            (ask(Repository, Some("acme/app"), &[]), &["repo:acme/app:all:open"]),
            (
                ask(ReviewRequested, None, &["acme/app", "octo/site"]),
                &["repo:acme/app:review:open", "repo:octo/site:review:open"],
            ),
            (ask(Repository, None, &[]), &[]),
        ];
        for (ask, expected) in cases {
            assert_eq!(ids(&ask), expected, "{ask:?}");
        }
    }

    /// Ids round-trip, a key's own `:` included, and a found repository never shares the id of a
    /// starred one, so each id keeps one description.
    #[test]
    fn unit_ids_round_trip_and_keep_found_apart_from_named() {
        let specs = [
            Spec {
                place: Place::Repository("acme/a:b".into()),
                what: What::All,
                state: StateFilter::All,
            },
            Spec {
                place: Place::Found("acme/app".into()),
                what: What::Review,
                state: StateFilter::Merged,
            },
            Spec { place: Place::Reach, what: What::Created, state: StateFilter::Closed },
        ];
        for spec in specs {
            assert_eq!(Spec::parse(&spec.id()), Some(spec.clone()), "{}", spec.id());
        }
        let named = Spec {
            place: Place::Repository("acme/app".into()),
            what: What::All,
            state: StateFilter::Open,
        }
        .unit();
        let found = Spec {
            place: Place::Found("acme/app".into()),
            what: What::All,
            state: StateFilter::Open,
        }
        .unit();
        assert_ne!(named.id, found.id);
        assert_eq!((named.rank, found.rank), (Rank::Favorite, Rank::Rest));
        assert_eq!((named.kind, found.kind), (UnitKind::Repository, UnitKind::Repository));
        for id in [
            "repo::all:open",
            "reach:x:all:open",
            "repo:acme/app:all:soon",
            "other:acme/app:all:open",
        ] {
            assert_eq!(Spec::parse(&review_core::listing::UnitId::new(id)), None, "{id}");
        }
    }
}
