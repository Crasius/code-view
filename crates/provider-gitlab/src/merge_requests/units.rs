//! The units of a GitLab merge request list ([`review_core::listing`]): one per host listing, all
//! of one load asked at the same time, each answering or failing alone.
//!
//! | List | Filter | Groups chosen | Unit ids | Endpoint | Limit, Open | Limit, other states |
//! |---|---|---|---|---|---|---|
//! | overview | All | no | `mine:created:{s}`, `mine:assigned:{s}`, `mine:review:{s}` | `GET /merge_requests` | 1,000 | 100 |
//! | overview | All | yes | `mine:groups:created:{s}`, `mine:groups:review:{s}` (only with a token), then `group:{g}:all:{s}` per group | `GET /merge_requests`, `GET /groups/:id/merge_requests` | 1,000 each `mine`, 100 each group | 100 |
//! | overview | Created by me, Review requested | no | `mine:created:{s}`, `mine:review:{s}` | `GET /merge_requests` | 1,000 | 100 |
//! | overview | Created by me, Review requested | yes | `mine:groups:created:{s}`, `mine:groups:review:{s}` | `GET /merge_requests` | 1,000 | 100 |
//! | repository page or filter | All, Created by me, Review requested | either | `repo:{key}:{all,created,review}:{s}` | `GET /projects/:id/merge_requests` | 100 | 100 |
//! | Favorites | as above | either | `repo:{key}:{what}:{s}` per starred project | `GET /projects/:id/merge_requests` | 100 each | 100 |
//!
//! `{s}` is the state filter. "Groups chosen" means groups named by their path: a connection that
//! names a group by its numeric id counts as one without groups for its `mine` units (below).
//! Row limits (ours): a group or project unit takes the newest [`PAGE_ROWS`] in every state, one
//! page and one request per load, so a busy project's or group's first rows show after one round
//! trip (\[observed\] by the lead on 2026-12-02: a very large public project's overview showed its
//! rows after 21 s while its unit read three pages and the first once more). A `mine` unit lists
//! at most [`MINE_ROWS`] in state Open, paging on while the host names a further page (the lead's
//! decision of 2026-12-02: the user's own rows keep paging to their limit); in any other state it
//! takes the newest [`PAGE_ROWS`], one page. A deeper list of a busy project or group is not
//! loaded.
//!
//! - `group`: \[docs\] "List all merge requests for a group and its subgroups."
//!   (<https://docs.gitlab.com/api/merge_requests/#list-group-merge-requests>). A public group's
//!   listing answered without a token \[observed\] (2026-12-02, on the public host).
//! - `mine`: what the token's user takes part in (`GET /merge_requests`), with
//!   `non_archived=true`: \[docs\] "If `true`, returns merge requests from non-archived projects
//!   only. Default is `false`." On the group listing the same parameter defaults to `true`
//!   \[docs\], so a role list and "All" agree. `mine:groups:*` belongs to a connection with
//!   chosen groups: it keeps the merge requests whose project lies in a chosen group or one of its
//!   subgroups, so such a connection lists nothing outside them, and its own id keeps its rows
//!   apart from an unnarrowed listing's. A group is compared as the wizard saves what was typed:
//!   without regard to ASCII case and without a `/` at either end (\[untested\]: that the host
//!   resolves a group typed in another case). A group named by its numeric id (\[docs\] the
//!   group listing takes "The ID or URL-encoded path of the group") names no path a row's
//!   project could be matched with, so a connection that names one keeps its `mine` units whole
//!   rather than lose that group's rows. The row limit counts the host's rows before narrowing,
//!   so a narrowed unit may hold fewer rows than its limit, or none, and still be cut; its total
//!   stays unknown: `x-total` counts the user's whole listing.
//! - `repo`: one project's merge requests.
//!
//! `what` is the listing's filter: `all`, `created` (`scope=created_by_me`), `assigned`
//! (`scope=assigned_to_me`) or `review`. On `/merge_requests` "review" is
//! `scope=reviews_for_me`, \[docs\] "`reviews_for_me` returns merge requests where the current
//! user is assigned as a reviewer", which needs no `/user` lookup. The scope is on the 18.4 page
//! and not on the 18.3 page of the archived docs (\[docs\]
//! <https://archives.docs.gitlab.com/18.4/api/merge_requests/>,
//! <https://archives.docs.gitlab.com/18.3/api/merge_requests/>), and a host of version 19.6
//! answered it with 200 \[observed\] (2026-12-02). A host that answers the scope with 400
//! (\[untested\]: what an older host answers; none was asked) is asked by `reviewer_id` of
//! `/user` from then on. A project's or group's "review" is `scope=all&reviewer_id` (\[docs\]
//! `reviewer_id` on the current page of the project and group listings,
//! <https://docs.gitlab.com/api/merge_requests/>).
//!
//! Every listing asks `order_by=updated_at&sort=desc&per_page=100`: \[docs\] "Returns merge
//! requests ordered by `created_at`, `updated_at`, `merged_at` … Default is `created_at`." on the
//! current page of the three endpoints, and `per_page` "(default: `20`, max: `100`)"
//! (<https://docs.gitlab.com/api/rest/>). Newest activity first, so a unit cut at its row limit
//! keeps an old merge request with new activity. Pages follow the `Link` header, \[docs\] "Be
//! sure to use these links instead of generating your own URLs."; the public host sends it
//! \[observed\] (2026-12-02: an anonymous read of a public group's merge requests answered a
//! `Link` header with `rel="next"`, `x-next-page: 2` and `x-total: 5357`). Every page goes
//! through the shared answer cache: the public host answered a project's listing with a weak
//! `ETag` and `If-None-Match` with 304 \[observed\] (2026-12-02, by the lead).
//!
//! A unit says [`Truncated`] when the host named a further page where its walk stopped (or sent
//! more than the limit); `total` is the first page's `x-total`, unknown where the host leaves the
//! header out, as it does above 10,000 rows \[docs\]. Every answer is the whole unit
//! ([`UnitRows::full`]).
//!
//! Offset paging moves under a walk of more than one page, which only an open `mine` unit takes:
//! after it the first page is asked once more, so a merge request updated meanwhile, which moved
//! to the top, is still listed, and one that came twice is kept once
//! ([`ApiClient::get_pages_to`]). Not covered \[untested\]: a
//! merge request that leaves the state filter during the walk (merged or closed while the open
//! list pages) moves every row after it up by one, so one row of a later page can be skipped
//! until the next load; and more than a page of updates during one walk.
//!
//! A row names every reviewer without a vote (`ReviewerReport::Asked`) and carries no pipeline
//! and no line counts ([`Reports`]): the votes and line counts of rows on screen come through the
//! row statuses.
//!
//! A role list does not share the group units ([`Keep::All`]): keeping the user's rows needs the
//! user's login, which only `/user` gives, and the groups do not hold the user's merge requests
//! in other places.

use futures_util::future::join_all;
use review_core::http::Api;
use review_core::listing::{
    Keep, ListAsk, ListUnit, Listed, Rank, Reports, ReviewerReport, Truncated, UnitAnswer, UnitId,
    UnitKind, UnitRequest, UnitRows,
};
use review_core::{ProviderError, PullRequestScope, PullRequestSummary, Result, StateFilter};

use crate::client::{ApiClient, Pages, group_path, project_path};
use crate::dto::MergeRequestDto;

use super::{repository_key, to_summary};

/// Rows an open role unit lists at most (ours, plan D27).
const MINE_ROWS: usize = 1_000;
/// Rows a project or group unit in any state, or a role unit in any state but Open, lists at most
/// (ours): the newest, one page.
const PAGE_ROWS: usize = 100;

/// Where a listing lists.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Place {
    Project(String),
    Group(String),
    /// What the user takes part in; `in_groups` keeps only the connection's groups.
    Mine {
        in_groups: bool,
    },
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

/// The marker of a `mine` unit kept to the connection's groups.
const IN_GROUPS: &str = "groups";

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
            Place::Mine { in_groups: false } => format!("mine:{tail}"),
            Place::Mine { in_groups: true } => format!("mine:{IN_GROUPS}:{tail}"),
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
            ("mine", None) => Place::Mine { in_groups: false },
            ("mine", Some(IN_GROUPS)) => Place::Mine { in_groups: true },
            _ => return None,
        };
        Some(Self { place, what, state })
    }

    fn unit(&self, rank: Rank) -> ListUnit {
        let (label, kind, repository) = match &self.place {
            Place::Project(key) => (key.clone(), UnitKind::Project, Some(key.clone())),
            Place::Group(name) => (format!("Group {name}"), UnitKind::Group, None),
            Place::Mine { .. } => (mine_label(self.what).to_owned(), UnitKind::Role, None),
        };
        // Every listing names its reviewers without a vote and its author by name and carries no
        // pipeline and no line counts (`to_summary`).
        let reports =
            Reports { reviewers: ReviewerReport::Asked, author_name: true, ..Reports::NOTHING };
        ListUnit { id: self.id(), label, rank, api: Api::Rest, kind, repository, batch: 1, reports }
    }

    fn path(&self) -> String {
        match &self.place {
            Place::Project(key) => format!("{}/merge_requests", project_path(key)),
            Place::Group(name) => format!("{}/merge_requests", group_path(name)),
            Place::Mine { .. } => "/merge_requests".to_owned(),
        }
    }

    fn limit(&self) -> usize {
        match self.place {
            Place::Mine { .. } if self.state == StateFilter::Open => MINE_ROWS,
            _ => PAGE_ROWS,
        }
    }

    /// Whether the listing asks `scope=reviews_for_me` on this host.
    fn asks_reviews_scope(&self, client: &ApiClient) -> bool {
        self.what == What::Review
            && matches!(self.place, Place::Mine { .. })
            && !client.lacks_reviews_scope()
    }

    /// The parameters beside the state, order and page size.
    async fn filter(&self, client: &ApiClient) -> Result<Filter> {
        let scope = |scope: &str| ("scope", scope.to_owned());
        let own = |name: &str| {
            client.require_token("Listing your merge requests").map(|()| vec![scope(name)])
        };
        let mut filter = match self.what {
            // A project's whole list names no scope; elsewhere "all" bounds it to the place.
            What::All if matches!(self.place, Place::Project(_)) => Vec::new(),
            What::All => vec![scope("all")],
            What::Created => own("created_by_me")?,
            What::Assigned => own("assigned_to_me")?,
            What::Review if self.asks_reviews_scope(client) => own("reviews_for_me")?,
            What::Review => {
                let me = client.me().await?.id.to_string();
                vec![scope("all"), ("reviewer_id", me)]
            }
        };
        if matches!(self.place, Place::Mine { .. }) {
            filter.push(("non_archived", "true".to_owned()));
        }
        Ok(filter)
    }
}

fn mine_label(what: What) -> &'static str {
    match what {
        What::Created => "Created by me",
        What::Assigned => "Assigned to me",
        What::Review | What::All => "Review requested",
    }
}

/// The units of `ask` on a connection to `groups` (see the module doc's table). A project unit is
/// `Favorite` for the repository page as for a star: one unit id, one description (`Rank`); the
/// store counts it `Named` while a shown lease names its project.
pub(crate) fn list(groups: &[String], has_token: bool, ask: &ListAsk) -> Listed {
    let state = ask.state;
    let spec = |place: Place, what: What| Spec { place, what, state };
    let mine = |what| spec(Place::Mine { in_groups: narrows(groups) }, what);
    let projects = match ask.scope {
        _ if !ask.repositories.is_empty() => ask.repositories.as_slice(),
        PullRequestScope::Repository => ask.repository.as_slice(),
        _ => &[],
    };
    let specs = match ask.scope {
        // A repository's list without a repository lists nothing.
        _ if !projects.is_empty() || ask.scope == PullRequestScope::Repository => {
            let what = What::of(ask.scope.in_repository());
            projects.iter().map(|key| spec(Place::Project(key.clone()), what)).collect()
        }
        PullRequestScope::Visible if groups.is_empty() => {
            [What::Created, What::Assigned, What::Review].map(mine).to_vec()
        }
        PullRequestScope::Visible => {
            let own = [What::Created, What::Review].map(mine);
            let own = own.into_iter().filter(|_| has_token);
            let groups = groups.iter().map(|group| spec(Place::Group(group.clone()), What::All));
            own.chain(groups).collect()
        }
        role => vec![mine(What::of(role))],
    };
    let rank = |spec: &Spec| match spec.place {
        Place::Project(_) => Rank::Favorite,
        Place::Group(_) => Rank::Rest,
        Place::Mine { .. } => Rank::Mine,
    };
    Listed {
        units: specs.iter().map(|spec| spec.unit(rank(spec))).collect(),
        keep: Keep::All,
        awaits: Vec::new(),
    }
}

/// Answers every unit of `requests` on a connection to `groups` at the same time, each on its
/// own, in their order.
pub(crate) async fn load(
    client: &ApiClient,
    groups: &[String],
    requests: &[UnitRequest],
) -> Vec<UnitAnswer> {
    let loads = requests.iter().map(|request| async move {
        let outcome = match Spec::parse(&request.unit.id) {
            Some(spec) => answer(client, groups, &spec).await,
            None => Err(ProviderError::Local(format!("GitLab lists no unit {}.", request.unit.id))),
        };
        UnitAnswer { unit: request.unit.id.clone(), outcome }
    });
    join_all(loads).await
}

/// The whole unit `spec` names. A host that rejects `scope=reviews_for_me` is asked again by the
/// user's id, and is never asked the scope again.
async fn answer(client: &ApiClient, groups: &[String], spec: &Spec) -> Result<UnitRows> {
    let asks_reviews_scope = spec.asks_reviews_scope(client);
    let mut pages = match rows(client, spec).await {
        Err(ProviderError::Status { status: 400, .. }) if asks_reviews_scope => {
            client.learn_lacks_reviews_scope();
            rows(client, spec).await?
        }
        pages => pages?,
    };
    if spec.place == (Place::Mine { in_groups: true }) {
        pages.items.retain(|row| lies_in(&row.repository_key, groups));
        pages.total = None;
    }
    let shown = pages.items.len();
    let truncated = pages.has_more.then_some(Truncated { shown, total: pages.total });
    Ok(UnitRows { truncated, ..UnitRows::full(pages.items) })
}

/// Whether the `mine` units of a connection to `groups` keep to them: only when it has groups and
/// names each by its path (see the module doc).
fn narrows(groups: &[String]) -> bool {
    !groups.is_empty() && !groups.iter().any(|group| is_group_id(group))
}

/// Whether `group` is a numeric group id rather than a path.
fn is_group_id(group: &str) -> bool {
    let group = group.trim_matches('/');
    !group.is_empty() && group.bytes().all(|byte| byte.is_ascii_digit())
}

/// Whether the project `key` (`group/sub/project`) lies in one of `groups` or a subgroup of one,
/// with each group compared without regard to ASCII case and without a `/` at either end.
fn lies_in(key: &str, groups: &[String]) -> bool {
    groups.iter().any(|group| {
        let group = group.trim_matches('/');
        let head = key.get(..group.len());
        let rest = key.get(group.len()..);
        !group.is_empty()
            && head.is_some_and(|head| head.eq_ignore_ascii_case(group))
            && rest.is_some_and(|rest| rest.starts_with('/'))
    })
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
    let identity = |merge_request: &MergeRequestDto| (merge_request.project_id, merge_request.iid);
    let pages = client.get_pages_to(&spec.path(), &params, spec.limit(), identity).await?;
    let web_root = client.web_root();
    let items = pages.items.into_iter().map(|merge_request| {
        let key = repository_key(&merge_request, web_root);
        to_summary(merge_request, key)
    });
    Ok(Pages { items: items.collect(), has_more: pages.has_more, total: pages.total })
}

fn state_param(state: StateFilter) -> &'static str {
    match state {
        StateFilter::Open => "opened",
        StateFilter::Merged => "merged",
        StateFilter::Closed => "closed",
        StateFilter::All => "all",
    }
}

#[cfg(test)]
mod tests {
    use review_core::listing::{ListAsk, Rank, ReviewerReport};
    use review_core::{PullRequestScope, ReviewVote, StateFilter};

    use super::{Place, Spec, What, lies_in, list};

    fn ask(scope: PullRequestScope, repository: Option<&str>) -> ListAsk {
        ListAsk {
            scope,
            state: StateFilter::Open,
            repository: repository.map(str::to_owned),
            repositories: Vec::new(),
            reviewed_by: None,
        }
    }

    fn ids(groups: &[&str], ask: &ListAsk) -> Vec<String> {
        let groups: Vec<String> = groups.iter().map(|group| (*group).to_owned()).collect();
        list(&groups, true, ask).units.iter().map(|unit| unit.id.to_string()).collect()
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
            Spec {
                place: Place::Mine { in_groups: false },
                what: What::Assigned,
                state: StateFilter::Merged,
            },
            Spec {
                place: Place::Mine { in_groups: true },
                what: What::Created,
                state: StateFilter::Open,
            },
        ];
        let ids: Vec<String> = specs.iter().map(|spec| spec.id().to_string()).collect();
        assert_eq!(
            ids,
            [
                "repo:a/b:all:open",
                "group:infra:review:all",
                "mine:assigned:merged",
                "mine:groups:created:open"
            ]
        );
        for spec in specs {
            assert_eq!(Spec::parse(&spec.id()), Some(spec));
        }
        // A repository beside a visible list leaves the group units unnamed.
        let units =
            list(&["infra".into()], false, &ask(PullRequestScope::Visible, Some("infra/app")));
        let ranks: Vec<Rank> = units.units.iter().map(|unit| unit.rank).collect();
        assert_eq!(ranks, [Rank::Rest]);
    }

    /// "All" is the user's created and review lists and one unit per group, or the user's three
    /// roles without groups; a role list is the user's own listing, kept to the groups where the
    /// connection chose some; a repository narrows to its project.
    #[test]
    fn each_list_names_its_units() {
        use PullRequestScope::{CreatedByMe, Repository, ReviewRequested, Visible};
        assert_eq!(
            ids(&["a", "b"], &ask(Visible, None)),
            [
                "mine:groups:created:open",
                "mine:groups:review:open",
                "group:a:all:open",
                "group:b:all:open"
            ]
        );
        assert_eq!(
            ids(&[], &ask(Visible, None)),
            ["mine:created:open", "mine:assigned:open", "mine:review:open"]
        );
        assert_eq!(ids(&["a"], &ask(CreatedByMe, None)), ["mine:groups:created:open"]);
        assert_eq!(ids(&["a"], &ask(ReviewRequested, None)), ["mine:groups:review:open"]);
        assert_eq!(ids(&[], &ask(CreatedByMe, None)), ["mine:created:open"]);
        assert_eq!(ids(&[], &ask(ReviewRequested, None)), ["mine:review:open"]);
        let starred =
            ListAsk { repositories: vec!["a/x".to_owned()], ..ask(ReviewRequested, None) };
        assert_eq!(ids(&["a"], &starred), ["repo:a/x:review:open"]);
        assert_eq!(ids(&["a"], &ask(Repository, Some("a/x"))), ["repo:a/x:all:open"]);
        assert_eq!(ids(&["a"], &ask(Repository, None)), Vec::<String>::new());
    }

    /// A project or group takes one page in every state; the user's own units page to their limit
    /// in Open and take one page in the settled states.
    #[test]
    fn row_limits_follow_the_place_and_the_state() {
        let limit = |place: Place, state| Spec { place, what: What::All, state }.limit();
        assert_eq!(limit(Place::Mine { in_groups: true }, StateFilter::Open), 1_000);
        for state in [StateFilter::Open, StateFilter::Merged, StateFilter::Closed, StateFilter::All]
        {
            assert_eq!(limit(Place::Group("a".into()), state), 100, "{state:?}");
            assert_eq!(limit(Place::Project("a/b".into()), state), 100, "{state:?}");
        }
        for state in [StateFilter::Merged, StateFilter::Closed, StateFilter::All] {
            assert_eq!(limit(Place::Mine { in_groups: false }, state), 100, "{state:?}");
        }
    }

    /// What every kind of unit says its rows report is what the listing's mapping fills: a row the
    /// host lists with a reviewer and a head commit names the reviewer without a vote and its
    /// author by name, and carries no pipeline and no line counts. Every kind maps its rows with
    /// this one function (`rows`), so one merge request is one row whichever kind lists it: the
    /// kinds report alike.
    #[test]
    fn each_unit_says_what_its_rows_report() {
        let listed = serde_json::json!({
            "id": 901, "iid": 7, "project_id": 42, "title": "Change", "state": "opened",
            "author": {"id": 7, "username": "ann", "name": "Ann"},
            "source_branch": "fix", "target_branch": "main",
            "created_at": "2026-10-16T01:53:46.784Z", "updated_at": "2026-10-16T02:08:48.051Z",
            "web_url": "https://gitlab.example.com/acme/cli/-/merge_requests/7",
            "reviewers": [{"id": 8, "username": "bob", "name": "Bob"}],
            "sha": "7622f050"
        });
        let dto: crate::dto::MergeRequestDto = serde_json::from_value(listed).expect("a row");
        let row = super::to_summary(dto, "acme/cli".to_owned());
        // The host's reviewers field lists every reviewer, named without a vote.
        let named: Vec<_> = row.reviewers.iter().map(|it| it.vote).collect();
        assert_eq!(named, [ReviewVote::None], "{:?}", row.reviewers);
        assert_eq!(row.author.display_name, "Ann", "the author by name");
        let mut claims = Vec::new();
        let places = [
            (Place::Project("acme/cli".into()), ReviewerReport::Asked),
            (Place::Group("acme".into()), ReviewerReport::Asked),
            (Place::Mine { in_groups: false }, ReviewerReport::Asked),
            (Place::Mine { in_groups: true }, ReviewerReport::Asked),
        ];
        for (place, expected) in places {
            let unit = Spec { place, what: What::All, state: StateFilter::Open }.unit(Rank::Rest);
            let reports = unit.reports;
            assert_eq!(row.checks.is_some(), reports.checks, "{}", unit.id);
            assert_eq!(row.diff_stat.lines.is_some(), reports.line_counts, "{}", unit.id);
            assert_eq!(reports.reviewers, expected, "{}", unit.id);
            assert!(reports.author_name, "{}: the author by name", unit.id);
            claims.push(reports);
        }
        claims.dedup();
        assert_eq!(claims.len(), 1, "one mapping, one report: {claims:?}");
    }

    const STATES: [StateFilter; 4] =
        [StateFilter::Open, StateFilter::Merged, StateFilter::Closed, StateFilter::All];

    /// Regression (one description per unit id): the repository page planned its project's unit
    /// `Named` and a star planned the same id `Favorite`, so the two recipes rewrote each other's
    /// record. Both plan it alike, field by field, with groups and without, with a token and
    /// without.
    #[test]
    fn the_page_and_a_star_plan_one_project_unit_alike() {
        for (groups, has_token) in
            [(&[][..], true), (&["acme".to_owned()][..], true), (&[][..], false)]
        {
            for state in STATES {
                let page = ListAsk { state, ..ask(PullRequestScope::Repository, Some("acme/app")) };
                let star = ListAsk {
                    state,
                    repositories: vec!["acme/app".to_owned()],
                    ..ask(PullRequestScope::Visible, None)
                };
                let (page, star) = (list(groups, has_token, &page), list(groups, has_token, &star));
                let ([page_unit], [star_unit]) = (page.units.as_slice(), star.units.as_slice())
                else {
                    panic!("one unit each: {page:?} {star:?}");
                };
                assert_eq!(page_unit, star_unit, "{groups:?} {state:?}");
                assert_eq!(page.keep, star.keep);
            }
        }
    }

    /// No ask plans `Named`: it comes from the store alone, for the unit of a repository a shown
    /// lease names. Every ask kind of the recipe table in each state.
    #[test]
    fn no_ask_plans_a_named_unit() {
        use PullRequestScope::{CreatedByMe, Repository, ReviewRequested, Visible};
        let groups = ["acme".to_owned()];
        for (groups, has_token) in [(&[][..], true), (&groups[..], true), (&groups[..], false)] {
            for state in STATES {
                let mut asks = vec![ListAsk { state, ..ask(Repository, Some("acme/app")) }];
                for role in [Visible, CreatedByMe, ReviewRequested] {
                    asks.push(ListAsk { state, ..ask(role, None) });
                    let starred = vec!["acme/app".to_owned(), "acme/site".to_owned()];
                    asks.push(ListAsk { state, repositories: starred, ..ask(role, None) });
                }
                for ask in asks {
                    for unit in list(groups, has_token, &ask).units {
                        assert_ne!(unit.rank, Rank::Named, "{} of {ask:?}", unit.id);
                    }
                }
            }
        }
    }

    #[test]
    fn a_project_lies_in_its_group_and_the_groups_above() {
        let groups = ["team".to_owned(), "ops/infra".to_owned()];
        assert!(lies_in("team/app", &groups));
        assert!(lies_in("team/sub/tool", &groups));
        assert!(lies_in("ops/infra/db", &groups));
        assert!(!lies_in("teamwork/site", &groups), "a sibling that shares the prefix");
        assert!(!lies_in("ops/other", &groups), "the parent of a chosen subgroup");
        assert!(!lies_in("team", &groups), "the group's own path names no project in it");
        // A group as typed in the wizard: another case, a `/` at either end.
        let typed = ["Team".to_owned(), "/OPS/Infra/".to_owned()];
        assert!(lies_in("team/app", &typed));
        assert!(lies_in("ops/infra/db", &typed));
        assert!(lies_in("team/app", &["team/".to_owned()]));
        assert!(!lies_in("teamwork/site", &typed), "the boundary holds in any case");
        assert!(!lies_in("team/app", &["/".to_owned()]), "an empty group holds nothing");
    }

    /// A group named by its numeric id cannot be matched by path, so its connection's role lists
    /// stay whole rather than drop that group's rows.
    #[test]
    fn a_group_named_by_its_id_leaves_the_role_lists_whole() {
        use PullRequestScope::{CreatedByMe, Visible};
        assert_eq!(ids(&["42"], &ask(CreatedByMe, None)), ["mine:created:open"]);
        assert_eq!(ids(&["team", "42"], &ask(CreatedByMe, None)), ["mine:created:open"]);
        assert_eq!(
            ids(&["42"], &ask(Visible, None)),
            ["mine:created:open", "mine:review:open", "group:42:all:open"]
        );
        assert_eq!(ids(&["team42"], &ask(CreatedByMe, None)), ["mine:groups:created:open"]);
    }
}
