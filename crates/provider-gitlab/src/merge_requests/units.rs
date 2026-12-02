//! The units of a GitLab merge request list ([`review_core::listing`]): one per host listing, all
//! of one load asked at the same time, each answering or failing alone. Before units the listings
//! of a card went out one after another and the first failure failed the card.
//!
//! - `group:{name}:{what}:{state}`: one configured group's merge requests, its subgroups'
//!   included (`GET /groups/:id/merge_requests`, \[docs\] "List all merge requests for a group
//!   and its subgroups."); it needs no token for a public group. At most [`GROUP_ROWS`].
//! - `mine:{what}:{state}`: what the token's user takes part in across GitLab
//!   (`GET /merge_requests`); the role lists, and "All" on a connection without groups. At most
//!   [`MINE_ROWS`].
//! - `repo:{key}:{what}:{state}`: one project's (`GET /projects/:id/merge_requests`): the
//!   repository page, the repository filter, favorites. At most [`PROJECT_ROWS`].
//!
//! `what` is the listing's filter: `all`, `created` (`scope=created_by_me`), `assigned`
//! (`scope=assigned_to_me`) or `review`. On `/merge_requests` "review" is
//! `scope=reviews_for_me`, \[docs\] "`reviews_for_me` returns merge requests where the current
//! user is assigned as a reviewer", which needs no `/user` lookup. Its row is in the docs of
//! GitLab 18.4 and later, not 18.3 (the `doc/api/merge_requests.md` of each release tag), and the
//! app takes older self-managed hosts: one that answers the scope with 400 (\[untested\]: the
//! status an older host gives) is asked by `reviewer_id` of `/user` from then on, as every host
//! was before. A project's or group's "review" stays `scope=all&reviewer_id`, documented on every
//! version.
//!
//! Every listing asks `order_by=updated_at&sort=desc&per_page=100`: \[docs\] "Returns merge
//! requests ordered by `created_at`, `updated_at`, `merged_at` … Default is `created_at`.",
//! documented on the three endpoints since GitLab 14.0 at least, and `per_page` "(default: `20`,
//! max: `100`)" (<https://docs.gitlab.com/api/rest/>). Newest activity first, so a unit cut at
//! its row limit keeps an old merge request with new activity. Pages follow the `Link` header,
//! \[docs\] "Be sure to use these links instead of generating your own URLs." A unit that reached
//! its limit while the host links a further page answers [`Truncated`]; its `total` is unknown,
//! as `x-total` is left out above 10,000 rows and may be left out on GitLab.com \[docs\], and the
//! answer's headers stop at the client. Every answer is the whole unit ([`UnitRows::full`]).
//!
//! A role list does not share the group units ([`Keep::All`]): keeping the user's rows needs the
//! user's login, which only `/user` gives, and the groups do not hold the user's merge requests
//! in other places.

use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::task::Poll;

use review_core::http::Api;
use review_core::listing::{
    Keep, ListAsk, ListUnit, Listed, Rank, Truncated, UnitAnswer, UnitId, UnitKind, UnitRequest,
    UnitRows,
};
use review_core::{ProviderError, PullRequestScope, PullRequestSummary, Result, StateFilter};

use crate::client::{ApiClient, Pages, group_path, project_path};
use crate::dto::MergeRequestDto;

use super::{repository_key, to_summary};

/// Rows a group unit lists at most (ours, plan D27).
const GROUP_ROWS: usize = 300;
/// Rows a project unit lists at most (ours): ten pages, as a repository's list always had.
const PROJECT_ROWS: usize = 1_000;
/// Rows a role unit lists at most (ours, plan D27).
const MINE_ROWS: usize = 1_000;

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

type Filter = Vec<(&'static str, String)>;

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

    fn path(&self) -> String {
        match &self.place {
            Place::Project(key) => format!("{}/merge_requests", project_path(key)),
            Place::Group(name) => format!("{}/merge_requests", group_path(name)),
            Place::Mine => "/merge_requests".to_owned(),
        }
    }

    fn limit(&self) -> usize {
        match self.place {
            Place::Project(_) => PROJECT_ROWS,
            Place::Group(_) => GROUP_ROWS,
            Place::Mine => MINE_ROWS,
        }
    }

    /// Whether the listing asks `scope=reviews_for_me` on this host.
    fn asks_reviews_scope(&self, client: &ApiClient) -> bool {
        self.what == What::Review && self.place == Place::Mine && !client.lacks_reviews_scope()
    }

    /// The parameters beside the state, order and page size.
    async fn filter(&self, client: &ApiClient) -> Result<Filter> {
        let scope = |scope: &str| ("scope", scope.to_owned());
        let own = |name: &str| {
            client.require_token("Listing your merge requests").map(|()| vec![scope(name)])
        };
        match self.what {
            // A project's whole list names no scope; elsewhere "all" bounds it to the place.
            What::All if matches!(self.place, Place::Project(_)) => Ok(Vec::new()),
            What::All => Ok(vec![scope("all")]),
            What::Created => own("created_by_me"),
            What::Assigned => own("assigned_to_me"),
            What::Review if self.asks_reviews_scope(client) => own("reviews_for_me"),
            What::Review => {
                let me = client.me().await?.id.to_string();
                Ok(vec![scope("all"), ("reviewer_id", me)])
            }
        }
    }
}

fn mine_label(what: What) -> &'static str {
    match what {
        What::Created => "Created by me",
        What::Assigned => "Assigned to me",
        What::Review | What::All => "Review requested",
    }
}

/// The units of `ask` on a connection to `groups`: its repositories (starred) one project unit
/// each; a project's list or the user's part of it; a role list the user's own listing; "All"
/// one unit per group, or without groups what the user takes part in.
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
            (PullRequestScope::Visible, _) => {
                groups.iter().map(|group| spec(Place::Group(group.clone()), What::All)).collect()
            }
            (role, None) => vec![spec(Place::Mine, What::of(role))],
            (role, Some(key)) => vec![spec(Place::Project(key.clone()), What::of(role))],
        };
        // Only a project unit names a repository: a lease that names one finds it there.
        let rank = |spec: &Spec| match spec.place {
            Place::Project(_) => Rank::Named,
            Place::Group(_) => Rank::Rest,
            Place::Mine => Rank::Mine,
        };
        specs.iter().map(|spec| spec.unit(rank(spec))).collect()
    } else {
        let what = What::of(ask.scope.in_repository());
        let projects = ask.repositories.iter().map(|key| spec(Place::Project(key.clone()), what));
        projects.map(|project| project.unit(Rank::Favorite)).collect()
    };
    Listed { units, keep: Keep::All }
}

/// Answers every unit of `requests` at the same time, each on its own, in their order.
pub(crate) async fn load(client: &ApiClient, requests: &[UnitRequest]) -> Vec<UnitAnswer> {
    let loads = requests.iter().map(|request| async move {
        let outcome = match Spec::parse(&request.unit.id) {
            Some(spec) => answer(client, &spec).await,
            None => Err(ProviderError::Local(format!("GitLab lists no unit {}.", request.unit.id))),
        };
        UnitAnswer { unit: request.unit.id.clone(), outcome }
    });
    join_all(loads.collect()).await
}

/// The whole unit `spec` names. A host that rejects `scope=reviews_for_me` is asked again by the
/// user's id, and is never asked the scope again.
async fn answer(client: &ApiClient, spec: &Spec) -> Result<UnitRows> {
    let asks_reviews_scope = spec.asks_reviews_scope(client);
    let pages = match rows(client, spec).await {
        Err(ProviderError::Status { status: 400, .. }) if asks_reviews_scope => {
            client.learn_lacks_reviews_scope();
            rows(client, spec).await?
        }
        pages => pages?,
    };
    let shown = pages.items.len();
    let truncated = pages.has_more.then_some(Truncated { shown, total: None });
    Ok(UnitRows { truncated, ..UnitRows::full(pages.items) })
}

/// The unit's rows in `state`, newest activity first, up to its limit.
async fn rows(client: &ApiClient, spec: &Spec) -> Result<Pages<PullRequestSummary>> {
    let base = [
        ("state", state_param(spec.state).to_owned()),
        ("order_by", "updated_at".to_owned()),
        ("sort", "desc".to_owned()),
        ("with_labels_details", "true".to_owned()),
    ];
    let params = [base.as_slice(), &spec.filter(client).await?].concat();
    let pages = client.get_pages_to::<MergeRequestDto>(&spec.path(), &params, spec.limit()).await?;
    let web_root = client.web_root();
    let items = pages.items.into_iter().map(|merge_request| {
        let key = repository_key(&merge_request, web_root);
        to_summary(merge_request, key)
    });
    Ok(Pages { items: items.collect(), has_more: pages.has_more })
}

fn state_param(state: StateFilter) -> &'static str {
    match state {
        StateFilter::Open => "opened",
        StateFilter::Merged => "merged",
        StateFilter::Closed => "closed",
        StateFilter::All => "all",
    }
}

/// Runs `futures` at the same time on the calling task and gives their outputs in their order.
async fn join_all<F: Future>(futures: Vec<F>) -> Vec<F::Output> {
    let mut running: Vec<Pin<Box<F>>> = futures.into_iter().map(Box::pin).collect();
    let mut outputs: Vec<Option<F::Output>> = running.iter().map(|_| None).collect();
    poll_fn(|context| {
        let mut is_done = true;
        for (future, output) in running.iter_mut().zip(outputs.iter_mut()) {
            if output.is_none() {
                match future.as_mut().poll(context) {
                    Poll::Ready(value) => *output = Some(value),
                    Poll::Pending => is_done = false,
                }
            }
        }
        if is_done { Poll::Ready(()) } else { Poll::Pending }
    })
    .await;
    outputs.into_iter().flatten().collect()
}

#[cfg(test)]
mod tests {
    use review_core::listing::{ListAsk, Rank};
    use review_core::{PullRequestScope, StateFilter};

    use super::{Place, Spec, What, list};

    fn ask(scope: PullRequestScope, repository: Option<&str>) -> ListAsk {
        ListAsk {
            scope,
            state: StateFilter::Open,
            repository: repository.map(str::to_owned),
            repositories: Vec::new(),
            window: None,
        }
    }

    fn ids(groups: &[&str], ask: &ListAsk) -> Vec<String> {
        let groups: Vec<String> = groups.iter().map(|group| (*group).to_owned()).collect();
        list(&groups, ask).units.iter().map(|unit| unit.id.to_string()).collect()
    }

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
        // A repository beside a visible list leaves the group units unnamed.
        let units = list(&["infra".into()], &ask(PullRequestScope::Visible, Some("infra/app")));
        let ranks: Vec<Rank> = units.units.iter().map(|unit| unit.rank).collect();
        assert_eq!(ranks, [Rank::Rest]);
    }

    /// "All" is one unit per group, or the user's three roles without groups; a role list is the
    /// user's own listing with groups or without; a repository narrows to its project.
    #[test]
    fn each_list_names_its_units() {
        use PullRequestScope::{CreatedByMe, Repository, ReviewRequested, Visible};
        assert_eq!(ids(&["a", "b"], &ask(Visible, None)), ["group:a:all:open", "group:b:all:open"]);
        assert_eq!(
            ids(&[], &ask(Visible, None)),
            ["mine:created:open", "mine:assigned:open", "mine:review:open"]
        );
        for groups in [&["a"][..], &[]] {
            assert_eq!(ids(groups, &ask(CreatedByMe, None)), ["mine:created:open"]);
            assert_eq!(ids(groups, &ask(ReviewRequested, None)), ["mine:review:open"]);
        }
        assert_eq!(ids(&["a"], &ask(ReviewRequested, Some("a/x"))), ["repo:a/x:review:open"]);
        assert_eq!(ids(&["a"], &ask(Repository, Some("a/x"))), ["repo:a/x:all:open"]);
        assert_eq!(ids(&["a"], &ask(Repository, None)), Vec::<String>::new());
    }
}
