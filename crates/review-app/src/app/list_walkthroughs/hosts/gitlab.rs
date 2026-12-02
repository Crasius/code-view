//! The scripted GitLab host of the list walkthroughs: it answers every list request the provider
//! sends today from the script's world (owners are groups, repositories their projects):
//! `GET /user`, `GET /groups/:id/merge_requests` (subgroups included), `GET /merge_requests` by
//! scope, `GET /projects/:id/merge_requests`, each by `state`, `order_by` and `sort` and paged by
//! its `Link` header, and the GraphQL row statuses and line counts; and the one merge request a
//! pull request page reads (`GET /projects/:id/merge_requests/:iid` with its reviewers and
//! approvals). Other requests get 404 and land in the log like every request.
//!
//! The routes sit in one table at the end of the file, the extension section: a later lane adds
//! a route there and leaves the script and the log alone.

use std::sync::Arc;

use egui_kittest::Harness;
use review_core::{Connection, ProviderKind, PullRequestState};
use serde_json::{Value, json};
use wiremock::{Request, Respond, ResponseTemplate};

use super::super::super::ReviewApp;
use super::super::super::gitlab_mock::{diff_stats_summaries, merge_request, user};
use super::super::super::mock_host::MockHost;
use super::script::{Ask, Row, Script, World, id_of, not_found, page, rfc3339};
use cv_testkit::{ScratchDir, samples};

const API: &str = "/api/v4";
const GRAPHQL: &str = "/api/graphql";

/// GitLab's page size when a request names none.
const DEFAULT_PER_PAGE: usize = 20;

/// A scripted GitLab host on loopback, behind a relay that can hold answers.
pub(crate) struct GitLabListHost {
    host: MockHost,
    script: Arc<Script>,
}

impl GitLabListHost {
    pub(crate) fn start(world: World) -> Self {
        let script = Script::new(world);
        let answers = Arc::clone(&script);
        let host = MockHost::relayed(
            |origin| Answers { origin: origin.to_owned(), script: answers },
            script.holds(),
        );
        Self { host, script }
    }

    pub(crate) fn script(&self) -> &Script {
        &self.script
    }

    /// The origin clients reach the host on.
    pub(crate) fn uri(&self) -> String {
        self.host.uri()
    }

    /// A connection `id` with every owner of the world as a group, so the provider lists group
    /// by group.
    pub(crate) fn connection(&self, id: &str, name: &str) -> Connection {
        Connection {
            name: name.to_owned(),
            organizations: self.script.read(|world| world.owners.clone()),
            token: Some("glpat-mock-only".to_owned()),
            ..samples::connection(id, ProviderKind::GitLab, &self.uri())
        }
    }

    /// The whole app on [`Self::connection`] ("Scripted GitLab").
    pub(crate) fn harness(&self, scratch: &ScratchDir) -> Harness<'static, ReviewApp> {
        super::harness(scratch, &[self.connection("gitlab", "Scripted GitLab")])
    }
}

struct Answers {
    origin: String,
    script: Arc<Script>,
}

impl Respond for Answers {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let ask = Ask::new(request, &self.origin);
        let unit = if ask.path == GRAPHQL {
            let document = ask.document();
            UNITS
                .iter()
                .find(|(needle, _)| document.contains(needle))
                .map_or("graphql", |unit| unit.1)
        } else {
            ""
        };
        self.script.respond(&ask, unit, |world| {
            ROUTES.iter().find_map(|route| route(&ask, world)).unwrap_or_else(not_found)
        })
    }
}

/// `GET /user`: "me".
fn me(ask: &Ask<'_>, world: &World) -> Option<ResponseTemplate> {
    (ask.path == format!("{API}/user")).then(|| ok(&user(id_of(&world.me), &world.me)))
}

/// `GET /groups/:id/merge_requests`: the group's merge requests and its subgroups'; 404 for a
/// group that is no owner.
fn group_merge_requests(ask: &Ask<'_>, world: &World) -> Option<ResponseTemplate> {
    let encoded =
        ask.path.strip_prefix(&format!("{API}/groups/"))?.strip_suffix("/merge_requests")?;
    let group = urlencoding::decode(encoded).ok()?;
    if world.owner_id(&group).is_none() {
        return Some(not_found());
    }
    let inside = format!("{group}/");
    let rows =
        world.listed().into_iter().filter(|row| row.summary.repository_key.starts_with(&inside));
    Some(listing(ask, world, rows.collect(), "all"))
}

/// `GET /merge_requests`: every merge request the token sees, kept by `scope` (by default the
/// ones "me" created).
fn merge_requests(ask: &Ask<'_>, world: &World) -> Option<ResponseTemplate> {
    (ask.path == format!("{API}/merge_requests"))
        .then(|| listing(ask, world, world.listed(), "created_by_me"))
}

/// `GET /projects/:id/merge_requests`: one project's merge requests; 404 for one that is gone.
fn project_merge_requests(ask: &Ask<'_>, world: &World) -> Option<ResponseTemplate> {
    let encoded =
        ask.path.strip_prefix(&format!("{API}/projects/"))?.strip_suffix("/merge_requests")?;
    let project = urlencoding::decode(encoded).ok()?;
    if !world.has_repository(&project) {
        return Some(not_found());
    }
    let rows = world.listed().into_iter().filter(|row| row.summary.repository_key == *project);
    Some(listing(ask, world, rows.collect(), "all"))
}

/// The page of `rows` a listing asks for: kept by `state`, `scope` (`scope` when it names none),
/// `author_id` and `reviewer_id`, ordered by `order_by` and `sort`, paged by `Link`.
fn listing(ask: &Ask<'_>, world: &World, rows: Vec<&Row>, scope: &str) -> ResponseTemplate {
    let me = world.me.as_str();
    let scope = ask.param("scope").unwrap_or_else(|| scope.to_owned());
    let state = ask.param("state").unwrap_or_else(|| "all".to_owned());
    let person = |name: &str| ask.param(name).and_then(|id| id.parse::<u64>().ok());
    let (author, reviewer) = (person("author_id"), person("reviewer_id"));
    let mut rows: Vec<&Row> = rows
        .into_iter()
        .filter(|row| match scope.as_str() {
            "created_by_me" => row.author() == me,
            "reviews_for_me" => row.requested.iter().any(|login| login == me),
            // The world assigns nobody.
            "assigned_to_me" => false,
            _ => true,
        })
        .filter(|row| match state.as_str() {
            "opened" => row.summary.state == PullRequestState::Open,
            "merged" => row.summary.state == PullRequestState::Merged,
            "closed" => row.summary.state == PullRequestState::Closed,
            _ => true,
        })
        .filter(|row| author.is_none_or(|id| id_of(row.author()) == id))
        .filter(|row| {
            reviewer.is_none_or(|id| row.requested.iter().any(|login| id_of(login) == id))
        })
        .collect();
    let by_update = ask.param("order_by").as_deref() == Some("updated_at");
    rows.sort_by_key(
        |row| {
            if by_update { row.summary.updated_at } else { Some(row.summary.created_at) }
        },
    );
    if ask.param("sort").as_deref() != Some("asc") {
        rows.reverse();
    }
    let (number, per_page) = ask.paging(DEFAULT_PER_PAGE);
    let (rows, has_next) = page(&rows, number, per_page);
    let body: Vec<Value> =
        rows.iter().map(|row| merge_request_of(ask.origin, world, row)).collect();
    let answer = ok(&Value::Array(body));
    if has_next { answer.insert_header("link", ask.next_link(number + 1)) } else { answer }
}

/// GraphQL row statuses: the named merge requests of one project with their reviewers, no
/// approvals and no pipeline; a project that is gone is `null`, as GitLab answers one the token
/// cannot see.
fn statuses(ask: &Ask<'_>, world: &World) -> Option<ResponseTemplate> {
    if ask.path != GRAPHQL || !ask.document().contains(UNITS[0].0) {
        return None;
    }
    let variables = &ask.body["variables"];
    let project = variables["project"].as_str().unwrap_or_default();
    if !world.has_repository(project) {
        return Some(ok(&json!({ "data": { "project": null } })));
    }
    let iids: Vec<u64> = variables["iids"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|iid| iid.as_str()?.parse().ok())
        .collect();
    let with_approvals = ask.document().contains("approvalsRequired");
    let nodes: Vec<Value> = world
        .rows
        .iter()
        .filter(|row| row.summary.repository_key == project && iids.contains(&row.summary.number))
        .map(|row| {
            let reviewers: Vec<Value> = row
                .requested
                .iter()
                .map(|login| {
                    json!({
                        "id": format!("gid://gitlab/User/{}", id_of(login)), "username": login,
                        "name": login, "avatarUrl": null,
                        "mergeRequestInteraction": { "reviewState": "UNREVIEWED" }
                    })
                })
                .collect();
            let mut node = json!({
                "iid": row.summary.number.to_string(), "approvedBy": { "nodes": [] },
                "reviewers": { "nodes": reviewers }, "headPipeline": null
            });
            if with_approvals {
                node["approvalsRequired"] = json!(0);
                node["approvalsLeft"] = json!(0);
            }
            node
        })
        .collect();
    Some(ok(&json!({ "data": { "project": { "mergeRequests": { "nodes": nodes } } } })))
}

/// `GET /projects/:id/merge_requests/:iid` and its `reviewers` and `approvals`: the merge request a
/// pull request page reads, as the world has it now (none approved it); 404 for one the world
/// does not hold.
fn merge_request_detail(ask: &Ask<'_>, world: &World) -> Option<ResponseTemplate> {
    let rest = ask.path.strip_prefix(&format!("{API}/projects/"))?;
    let (encoded, rest) = rest.split_once("/merge_requests/")?;
    let (iid, part) = rest.split_once('/').unwrap_or((rest, ""));
    let project = urlencoding::decode(encoded).ok()?;
    let iid: u64 = iid.parse().ok()?;
    let row = world
        .rows
        .iter()
        .find(|row| row.summary.repository_key == *project && row.summary.number == iid);
    let Some(row) = row.filter(|_| !world.gone.contains(&*project)) else {
        return Some(not_found());
    };
    match part {
        "" => Some(ok(&merge_request_of(ask.origin, world, row))),
        "reviewers" => Some(ok(&json!([]))),
        "approvals" => Some(ok(&json!({ "approved_by": [] }))),
        _ => None,
    }
}

/// GraphQL line counts of the named merge requests ([`diff_stats_summaries`]).
fn line_counts(ask: &Ask<'_>, _world: &World) -> Option<ResponseTemplate> {
    let is_line_counts = ask.path == GRAPHQL && ask.document().contains(UNITS[1].0);
    is_line_counts.then(|| ok(&diff_stats_summaries(ask.request)))
}

/// The REST merge request of `row`: [`merge_request`] with the row's project, title, state,
/// author, times and reviewers.
fn merge_request_of(origin: &str, world: &World, row: &Row) -> Value {
    let summary = &row.summary;
    let key = &summary.repository_key;
    let project_id = world.repository_id(key).unwrap_or_default();
    let mut value = merge_request(origin, key, summary.number, &row.head(), &"b".repeat(40));
    value["id"] = json!(project_id * 10_000 + summary.number);
    value["project_id"] = json!(project_id);
    value["title"] = json!(summary.title);
    value["state"] = json!(match summary.state {
        PullRequestState::Open => "opened",
        PullRequestState::Merged => "merged",
        PullRequestState::Closed => "closed",
    });
    value["draft"] = json!(summary.is_draft);
    value["source_branch"] = json!(summary.source_branch);
    value["author"] = user(id_of(row.author()), row.author());
    value["created_at"] = json!(rfc3339(summary.created_at));
    value["updated_at"] = json!(summary.updated_at.map(rfc3339));
    value["reviewers"] = row.requested.iter().map(|login| user(id_of(login), login)).collect();
    value
}

fn ok(body: &Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(body)
}

// ===== Extension section =====================================================================
// `prl-gitlab` (and `prl-deltas` after it) extend this host here and only here: a new request
// gets a route function above this line and a row in `ROUTES`, a new GraphQL document a row in
// `UNITS`; `script.rs` and `log.rs` stay as they are.

/// A route answers the requests it knows from the world and leaves the others (`None`).
type Route = fn(&Ask<'_>, &World) -> Option<ResponseTemplate>;

/// The GraphQL units by a needle of their document, for the log and the rules
/// (`/api/graphql#statuses`). [`statuses`] and [`line_counts`] read their own needle from here.
const UNITS: &[(&str, &str)] = &[("headPipeline", "statuses"), ("diffStatsSummary", "line_counts")];

/// Every route, tried in order; a request none takes gets 404.
const ROUTES: &[Route] = &[
    me,
    group_merge_requests,
    merge_requests,
    project_merge_requests,
    merge_request_detail,
    statuses,
    line_counts,
];
