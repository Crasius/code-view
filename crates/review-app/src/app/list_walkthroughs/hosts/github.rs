//! The scripted GitHub host of the list walkthroughs: a GitHub Enterprise Server stand-in (REST
//! below `/api/v3`, GraphQL at `/api/graphql`) that answers every list request the provider sends
//! from the script's world: `GET /user`, `GET /user/orgs` (paged by its `Link` header,
//! SSO-blocked organisations left out and named in `x-github-sso`), `GET /users/{owner}`,
//! `GET /organizations/{id}`, the GraphQL `search(type: ISSUE ...)` filtered by its qualifiers
//! and paged by cursor, `GET /repos/{o}/{r}/pulls` paged with an `ETag` and 304,
//! `GET /repos/{o}/{r}/pulls/{n}` with its line counts, and the GraphQL row statuses. A REST row
//! names only the pending review requests ([`Row::requested`]); the full search node and the row
//! statuses also name the reviews that are in ([`Row::reviewed`]). Other
//! requests get 404 and land in the log like every request.
//!
//! The routes sit in one table at the end of the file, the extension section: a later lane adds
//! a route there and leaves the script and the log alone.

use std::sync::Arc;

use egui_kittest::Harness;
use review_core::{Connection, ProviderKind, PullRequestState};
use serde_json::{Value, json};
use wiremock::{Request, Respond, ResponseTemplate};

use super::super::super::ReviewApp;
use super::super::super::github_mock::{TOKEN, search_row};
use super::super::super::mock_host::MockHost;
use super::script::{Ask, Row, Script, World, conditional, id_of, not_found, page, rfc3339};
use cv_testkit::{ScratchDir, samples};

const REST: &str = "/api/v3";
const GRAPHQL: &str = "/api/graphql";

/// GitHub's page size when a request names none.
const DEFAULT_PER_PAGE: usize = 30;

/// A scripted GitHub host on loopback, behind a relay that can hold answers.
pub(crate) struct GitHubListHost {
    host: MockHost,
    script: Arc<Script>,
}

impl GitHubListHost {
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

    /// A connection `id` to everything the token sees (no owners chosen), so the provider asks
    /// `/user` and `/user/orgs` before it searches.
    pub(crate) fn connection(&self, id: &str, name: &str) -> Connection {
        Connection {
            name: name.to_owned(),
            token: Some(TOKEN.to_owned()),
            ..samples::connection(id, ProviderKind::GitHub, &self.uri())
        }
    }

    /// The whole app on [`Self::connection`] ("Scripted GitHub").
    pub(crate) fn harness(&self, scratch: &ScratchDir) -> Harness<'static, ReviewApp> {
        super::harness(scratch, &[self.connection("github", "Scripted GitHub")])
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
fn user(ask: &Ask<'_>, world: &World) -> Option<ResponseTemplate> {
    let me = &world.me;
    (ask.path == format!("{REST}/user"))
        .then(|| ok(&json!({ "id": id_of(me), "login": me, "name": name_of(me) })))
}

/// `GET /user/orgs`: the organisations the token sees, paged by `Link`; SSO-blocked ones are left
/// out and their ids named in `x-github-sso`.
fn user_orgs(ask: &Ask<'_>, world: &World) -> Option<ResponseTemplate> {
    if ask.path != format!("{REST}/user/orgs") {
        return None;
    }
    let seen: Vec<Value> = world
        .owners
        .iter()
        .filter(|owner| !world.sso_blocked.contains(*owner))
        .map(|owner| json!({ "login": owner, "id": world.owner_id(owner) }))
        .collect();
    let (number, per_page) = ask.paging(DEFAULT_PER_PAGE);
    let (rows, has_next) = page(&seen, number, per_page);
    let mut answer = conditional(ask, &Value::Array(rows));
    if has_next {
        answer = answer.insert_header("link", ask.next_link(number + 1));
    }
    Some(with_sso(answer, world, world.sso_blocked.iter().map(String::as_str)))
}

/// `GET /users/{login}`: an owner is an organisation, a person a user.
fn owner(ask: &Ask<'_>, world: &World) -> Option<ResponseTemplate> {
    let login = ask.path.strip_prefix(&format!("{REST}/users/"))?;
    if world.owner_id(login).is_some() {
        return Some(ok(&json!({ "login": login, "type": "Organization" })));
    }
    let is_person = samples::AUTHORS.iter().any(|(person, _)| *person == login);
    is_person.then(|| ok(&json!({ "login": login, "type": "User" })))
}

/// `GET /organizations/{id}`: names an organisation by its id, as for an SSO header.
fn organization(ask: &Ask<'_>, world: &World) -> Option<ResponseTemplate> {
    let id: u64 = ask.path.strip_prefix(&format!("{REST}/organizations/"))?.parse().ok()?;
    let login = world.owners.iter().find(|owner| world.owner_id(owner) == Some(id))?;
    Some(ok(&json!({ "login": login, "id": id })))
}

/// `GET /repos/{o}/{r}/pulls`: one repository's pull requests by `state`, `sort` and `direction`,
/// paged by `Link`, with an `ETag` per page; 404 for a repository that is gone.
fn pulls(ask: &Ask<'_>, world: &World) -> Option<ResponseTemplate> {
    let repository = ask.path.strip_prefix(&format!("{REST}/repos/"))?.strip_suffix("/pulls")?;
    if !world.has_repository(repository) {
        return Some(not_found());
    }
    let state = ask.param("state").unwrap_or_else(|| "open".to_owned());
    let mut rows: Vec<&Row> = world
        .listed()
        .into_iter()
        .filter(|row| row.summary.repository_key == repository)
        .filter(|row| match state.as_str() {
            "all" => true,
            "closed" => row.summary.state != PullRequestState::Open,
            _ => row.summary.state == PullRequestState::Open,
        })
        .collect();
    let by_update = ask.param("sort").as_deref() == Some("updated");
    rows.sort_by_key(
        |row| {
            if by_update { row.summary.updated_at } else { Some(row.summary.created_at) }
        },
    );
    if ask.param("direction").as_deref() != Some("asc") {
        rows.reverse();
    }
    let (number, per_page) = ask.paging(DEFAULT_PER_PAGE);
    let (rows, has_next) = page(&rows, number, per_page);
    let body: Vec<Value> = rows.iter().map(|row| pull(ask.origin, row)).collect();
    let answer = conditional(ask, &Value::Array(body));
    Some(if has_next { answer.insert_header("link", ask.next_link(number + 1)) } else { answer })
}

/// `GET /repos/{o}/{r}/pulls/{n}`: one pull request with its line counts ([`Row::lines`]), as a
/// line count of a REST row reads it; 404 for a repository that is gone and for a pull request
/// the world does not hold.
fn pull_request(ask: &Ask<'_>, world: &World) -> Option<ResponseTemplate> {
    let path = ask.path.strip_prefix(&format!("{REST}/repos/"))?;
    let (repository, number) = path.rsplit_once("/pulls/")?;
    let number: u64 = number.parse().ok()?;
    if !world.has_repository(repository) {
        return Some(not_found());
    }
    let row = world
        .rows
        .iter()
        .find(|row| row.summary.repository_key == repository && row.summary.number == number);
    let Some(row) = row else {
        return Some(not_found());
    };
    let mut body = pull(ask.origin, row);
    let (additions, deletions, files) = row.lines();
    body["additions"] = json!(additions);
    body["deletions"] = json!(deletions);
    body["changed_files"] = json!(files);
    Some(ok(&body))
}

/// GraphQL `search(type: ISSUE ...)`: the rows its qualifiers keep, by creation or update, paged
/// by an offset cursor, with their count (`issueCount`). Rows of SSO-blocked organisations are left out and named in `x-github-sso`.
fn search(ask: &Ask<'_>, world: &World) -> Option<ResponseTemplate> {
    if ask.path != GRAPHQL || !ask.document().contains(UNITS[0].0) {
        return None;
    }
    let variables = &ask.body["variables"];
    let filter = match Filter::parse(variables["q"].as_str().unwrap_or_default(), &world.me) {
        Ok(filter) => filter,
        Err(term) => {
            let message = format!("the scripted host does not know the qualifier {term}");
            return Some(ok(
                &json!({ "data": null, "errors": [{ "type": "INVALID", "message": message }] }),
            ));
        }
    };
    let mut kept: Vec<&Row> = world.listed().into_iter().filter(|row| filter.keeps(row)).collect();
    let blocked: Vec<&str> = world
        .sso_blocked
        .iter()
        .map(String::as_str)
        .filter(|owner| filter.names(owner) || kept.iter().any(|row| row.owner() == *owner))
        .collect();
    kept.retain(|row| !blocked.contains(&row.owner()));
    if filter.by_update {
        kept.sort_by_key(|row| std::cmp::Reverse(row.summary.updated_at));
    } else {
        kept.sort_by_key(|row| std::cmp::Reverse(row.summary.created_at));
    }
    let first = variables["first"].as_u64().and_then(|first| usize::try_from(first).ok());
    let offset: usize =
        variables["cursor"].as_str().and_then(|cursor| cursor.parse().ok()).unwrap_or(0);
    let is_full = ask.document().contains("latestReviews");
    let nodes: Vec<Value> = kept
        .iter()
        .skip(offset)
        .take(first.unwrap_or(100))
        .map(|row| search_node(row, is_full))
        .collect();
    let end = offset + nodes.len();
    let has_next = end < kept.len();
    let search = json!({ "issueCount": kept.len(), "pageInfo": { "hasNextPage": has_next, "endCursor": end.to_string() }, "nodes": nodes });
    Some(with_sso(ok(&json!({ "data": { "search": search } })), world, blocked.into_iter()))
}

/// GraphQL row statuses: one alias `pr{n}: pullRequest(number: n)` per row of one repository,
/// each with its review requests and no checks; a repository that is gone is not found.
fn statuses(ask: &Ask<'_>, world: &World) -> Option<ResponseTemplate> {
    if ask.path != GRAPHQL || !ask.document().contains(UNITS[1].0) {
        return None;
    }
    let variables = &ask.body["variables"];
    let repository = format!(
        "{}/{}",
        variables["owner"].as_str().unwrap_or_default(),
        variables["name"].as_str().unwrap_or_default()
    );
    if !world.has_repository(&repository) {
        let error = json!({ "type": "NOT_FOUND", "message": format!("Could not resolve to a Repository with the name '{repository}'.") });
        return Some(ok(&json!({ "data": { "repository": null }, "errors": [error] })));
    }
    let mut aliases = serde_json::Map::new();
    for number in ask.document().split("pullRequest(number: ").skip(1).filter_map(leading_number) {
        let row = world
            .rows
            .iter()
            .find(|row| row.summary.repository_key == repository && row.summary.number == number);
        let status = row.map_or(Value::Null, |row| {
            json!({
                "number": number, "reviewDecision": null,
                "reviewRequests": { "nodes": review_requests(row) },
                "latestOpinionatedReviews": { "nodes": reviews(row) },
                "latestReviews": { "nodes": reviews(row) },
                "commits": { "nodes": [] }
            })
        });
        aliases.insert(format!("pr{number}"), status);
    }
    Some(ok(&json!({ "data": { "repository": aliases } })))
}

/// The number at the start of `text`.
fn leading_number(text: &str) -> Option<u64> {
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    text.get(..digits)?.parse().ok()
}

/// What a search's qualifiers keep. Owners and repositories named together widen each other, as
/// on GitHub; every other qualifier narrows.
#[derive(Default)]
struct Filter {
    owners: Vec<String>,
    excluded: Vec<String>,
    repositories: Vec<String>,
    author: Option<String>,
    involves: Option<String>,
    reviewer: Option<String>,
    reviewed_by: Option<String>,
    is_open: Option<bool>,
    is_merged: Option<bool>,
    by_update: bool,
}

impl Filter {
    /// The filter of the search string `query`, `@me` read as `me`; the term it does not know as
    /// the error.
    fn parse(query: &str, me: &str) -> Result<Self, String> {
        let mut filter = Self::default();
        let person = |login: &str| if login == "@me" { me.to_owned() } else { login.to_owned() };
        for term in query.split_whitespace() {
            let (key, value) = term.split_once(':').unwrap_or((term, ""));
            match (key, value) {
                ("is", "pr") | ("sort", "created-desc") => {}
                ("sort", "updated" | "updated-desc") => filter.by_update = true,
                ("is", "open") => filter.is_open = Some(true),
                ("is", "closed") => filter.is_open = Some(false),
                ("is", "merged") => filter.is_merged = Some(true),
                ("is", "unmerged") => filter.is_merged = Some(false),
                ("org" | "user", owner) => filter.owners.push(owner.to_owned()),
                ("-org" | "-user", owner) => filter.excluded.push(owner.to_owned()),
                ("repo", repository) => filter.repositories.push(repository.to_owned()),
                ("author", login) => filter.author = Some(person(login)),
                ("involves", login) => filter.involves = Some(person(login)),
                ("review-requested", login) => filter.reviewer = Some(person(login)),
                ("reviewed-by", login) => filter.reviewed_by = Some(person(login)),
                _ => return Err(term.to_owned()),
            }
        }
        Ok(filter)
    }

    /// Whether the search names `owner` among its owners.
    fn names(&self, owner: &str) -> bool {
        self.owners.iter().any(|named| named.eq_ignore_ascii_case(owner))
    }

    fn keeps(&self, row: &Row) -> bool {
        let summary = &row.summary;
        let is_unbounded = self.owners.is_empty() && self.repositories.is_empty();
        let is_within = is_unbounded
            || self.names(row.owner())
            || self
                .repositories
                .iter()
                .any(|named| named.eq_ignore_ascii_case(&summary.repository_key));
        let is_excluded = self.excluded.iter().any(|owner| owner.eq_ignore_ascii_case(row.owner()));
        let asks = |login: &String| row.requested.contains(login);
        let roles = [
            self.author.as_ref().is_none_or(|login| row.author() == login),
            self.involves.as_ref().is_none_or(|login| row.author() == login || asks(login)),
            self.reviewer.as_ref().is_none_or(asks),
            self.reviewed_by.as_ref().is_none_or(|login| row.reviewed.contains(login)),
        ];
        let states = [
            self.is_open.is_none_or(|is_open| (summary.state == PullRequestState::Open) == is_open),
            self.is_merged
                .is_none_or(|is_merged| (summary.state == PullRequestState::Merged) == is_merged),
        ];
        is_within && !is_excluded && roles.iter().chain(&states).all(|holds| *holds)
    }
}

/// One search node of `row`: [`search_row`] with the row's state, times, author, review requests
/// and line counts ([`Row::lines`]). The slim node (`is_full` false, an owner search) carries what
/// the slim query asks: no reviews and no review decision. Neither query asks for the head.
fn search_node(row: &Row, is_full: bool) -> Value {
    let summary = &row.summary;
    let mut node = search_row(summary.number, &summary.title, &summary.repository_key);
    if !is_full {
        let fields = node.as_object_mut().expect("an object");
        for field in ["latestOpinionatedReviews", "latestReviews", "reviewDecision"] {
            fields.remove(field);
        }
    }
    let (additions, deletions, files) = row.lines();
    node["additions"] = json!(additions);
    node["deletions"] = json!(deletions);
    node["changedFiles"] = json!(files);
    node["state"] = json!(match summary.state {
        PullRequestState::Open => "OPEN",
        PullRequestState::Merged => "MERGED",
        PullRequestState::Closed => "CLOSED",
    });
    node["isDraft"] = json!(summary.is_draft);
    node["headRefName"] = json!(summary.source_branch);
    node["createdAt"] = json!(rfc3339(summary.created_at));
    node["updatedAt"] = json!(summary.updated_at.map(rfc3339));
    node["author"] = actor(row.author());
    node["reviewRequests"] =
        json!({ "pageInfo": { "hasNextPage": false }, "nodes": review_requests(row) });
    if is_full {
        let reviews = json!({ "pageInfo": { "hasNextPage": false }, "nodes": reviews(row) });
        node["latestOpinionatedReviews"] = reviews.clone();
        node["latestReviews"] = reviews;
    }
    node
}

/// The reviews of `row` that are in, as GraphQL review nodes: an approval each.
fn reviews(row: &Row) -> Vec<Value> {
    row.reviewed
        .iter()
        .map(|login| json!({ "state": "APPROVED", "author": actor(login) }))
        .collect()
}

/// The review requests of `row` as GraphQL nodes.
fn review_requests(row: &Row) -> Vec<Value> {
    row.requested
        .iter()
        .map(|login| {
            let mut reviewer = actor(login);
            reviewer["__typename"] = json!("User");
            json!({ "requestedReviewer": reviewer })
        })
        .collect()
}

/// The REST pull request of `row` as a list entry.
fn pull(origin: &str, row: &Row) -> Value {
    let summary = &row.summary;
    let key = &summary.repository_key;
    let repository = json!({ "full_name": key, "name": summary.repository_name });
    let ended = (summary.state != PullRequestState::Open).then(|| summary.updated_at.map(rfc3339));
    let merged =
        (summary.state == PullRequestState::Merged).then(|| summary.updated_at.map(rfc3339));
    json!({
        "number": summary.number, "node_id": format!("PR_{key}_{}", summary.number),
        "title": summary.title, "body": null,
        "state": if summary.state == PullRequestState::Open { "open" } else { "closed" },
        "draft": summary.is_draft, "user": rest_user(row.author()),
        "html_url": format!("{origin}/{key}/pull/{}", summary.number),
        "created_at": rfc3339(summary.created_at), "updated_at": summary.updated_at.map(rfc3339),
        "closed_at": ended.flatten(), "merged_at": merged.flatten(), "labels": [],
        "requested_reviewers": row.requested.iter().map(|login| rest_user(login)).collect::<Vec<_>>(),
        "requested_teams": [],
        "head": { "ref": summary.source_branch, "sha": row.head(), "repo": repository },
        "base": { "ref": summary.target_branch, "sha": "b".repeat(40), "repo": repository },
        "mergeable": null, "mergeable_state": null
    })
}

fn name_of(login: &str) -> &str {
    let person = samples::AUTHORS.iter().find(|(person, _)| *person == login);
    person.map_or(login, |(_, name)| name)
}

/// A GraphQL actor with its name.
fn actor(login: &str) -> Value {
    json!({ "login": login, "avatarUrl": null, "databaseId": id_of(login), "name": name_of(login) })
}

/// A REST user.
fn rest_user(login: &str) -> Value {
    json!({ "id": id_of(login), "login": login, "avatar_url": null })
}

/// `answer` naming the ids of the `blocked` organisations in `x-github-sso`, as GitHub leaves
/// their results out; unchanged when there are none.
fn with_sso<'a>(
    answer: ResponseTemplate,
    world: &World,
    blocked: impl Iterator<Item = &'a str>,
) -> ResponseTemplate {
    let ids: Vec<String> =
        blocked.filter_map(|owner| world.owner_id(owner)).map(|id| id.to_string()).collect();
    if ids.is_empty() {
        return answer;
    }
    answer
        .insert_header("x-github-sso", format!("partial-results; organizations={}", ids.join(",")))
}

fn ok(body: &Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(body)
}

// ===== Extension section =====================================================================
// `prl-github` (and `prl-deltas` after it) extend this host here and only here: a new request
// gets a route function above this line and a row in `ROUTES`, a new GraphQL document a row in
// `UNITS`; `script.rs` and `log.rs` stay as they are.

/// A route answers the requests it knows from the world and leaves the others (`None`).
type Route = fn(&Ask<'_>, &World) -> Option<ResponseTemplate>;

/// The GraphQL units by a needle of their document, for the log and the rules
/// (`/api/graphql#search`). [`search`] and [`statuses`] read their own needle from here.
const UNITS: &[(&str, &str)] =
    &[("search(type: ISSUE", "search"), ("pullRequest(number:", "statuses")];

/// Every route, tried in order; a request none takes gets 404.
const ROUTES: &[Route] =
    &[user, user_orgs, owner, organization, pulls, pull_request, search, statuses];
