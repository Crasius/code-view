//! The scripted Azure DevOps host of the list walkthroughs: an Azure DevOps Server stand-in with
//! one collection, [`ORGANIZATION`], whose projects are the world's owners and whose repositories
//! are the owners' repositories (`org-01/repo-02` is `{ORGANIZATION}/org-01/repo-02` in the app).
//! It answers every list request the provider sends from the script's world: `connectionData`
//! (the user "me" with the account the rows' `uniqueName` carries), "Repositories - List" of the
//! collection, the collection's, a project's and a repository's pull requests by
//! `searchCriteria.status`,
//! `creatorId` and `reviewerId`, newest created first, paged by `$top` and `$skip`, and the
//! repository itself and empty policy evaluations for the row statuses. Other requests get 404
//! and land in the log like every request.
//!
//! The routes sit in one table at the end of the file, the extension section.

use std::sync::Arc;

use egui_kittest::Harness;
use review_core::{Connection, ProviderKind, PullRequestState};
use serde_json::{Value, json};
use wiremock::{Request, Respond, ResponseTemplate};

use super::super::super::ReviewApp;
use super::super::super::mock_host::MockHost;
use super::script::{Ask, Row, Script, World, not_found, rfc3339};
use cv_testkit::{ScratchDir, samples};

/// The collection's name as a literal, so [`ORGANIZATION_LISTING`] is built from it at compile
/// time and a rename moves both.
macro_rules! organization_name {
    () => {
        "fabrikam"
    };
}

/// The one collection the host serves.
pub(crate) const ORGANIZATION: &str = organization_name!();

/// Azure DevOps' page size of a pull request list when a request names none: our stand-in.
const DEFAULT_TOP: usize = 100;

/// A scripted Azure DevOps host on loopback, behind a relay that can hold answers.
pub(crate) struct AzureListHost {
    host: MockHost,
    script: Arc<Script>,
}

impl AzureListHost {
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

    /// A connection `id` to [`ORGANIZATION`] with a token.
    pub(crate) fn connection(&self, id: &str, name: &str) -> Connection {
        Connection {
            name: name.to_owned(),
            organizations: vec![ORGANIZATION.to_owned()],
            token: Some("ado-mock-only".to_owned()),
            ..samples::connection(id, ProviderKind::AzureDevOps, &self.uri())
        }
    }

    /// A host without the organization-level list: it answers [`ORGANIZATION_LISTING`] 404 from
    /// now on, as a host that does not have the route would (the provider then lists per project).
    pub(crate) fn without_organization_list(&self) {
        self.script.fail(ORGANIZATION_LISTING, 404, usize::MAX);
    }

    /// The whole app on [`Self::connection`] ("Scripted Azure DevOps").
    pub(crate) fn harness(&self, scratch: &ScratchDir) -> Harness<'static, ReviewApp> {
        super::harness(scratch, &[self.connection("azure", "Scripted Azure DevOps")])
    }
}

/// The path of the collection's pull request list, the organization route.
pub(crate) const ORGANIZATION_LISTING: &str =
    concat!("/", organization_name!(), "/_apis/git/pullrequests");

/// The path of `repository`'s pull request list (`org-01/repo-01`).
pub(crate) fn repository_listing(repository: &str) -> String {
    let (project, name) = repository.split_once('/').unwrap_or((repository, ""));
    format!("/{ORGANIZATION}/{project}/_apis/git/repositories/{name}/pullrequests")
}

/// The path of `project`'s pull request list.
pub(crate) fn project_listing(project: &str) -> String {
    format!("/{ORGANIZATION}/{project}/_apis/git/pullrequests")
}

struct Answers {
    origin: String,
    script: Arc<Script>,
}

impl Respond for Answers {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let ask = Ask::new(request, &self.origin);
        self.script.respond(&ask, "", |world| {
            ROUTES.iter().find_map(|route| route(&ask, world)).unwrap_or_else(not_found)
        })
    }
}

/// A person's identity id on the host.
pub(crate) fn identity(login: &str) -> String {
    format!("{login}-id")
}

/// The path below the collection, split at `/`, when the request is the collection's.
fn below(ask: &Ask<'_>) -> Option<Vec<String>> {
    let rest = ask.path.strip_prefix(&format!("/{ORGANIZATION}/"))?;
    rest.split('/')
        .map(|part| urlencoding::decode(part).ok().map(std::borrow::Cow::into_owned))
        .collect()
}

/// `connectionData`: "me", whose account is the login the rows name.
fn connection_data(ask: &Ask<'_>, world: &World) -> Option<ResponseTemplate> {
    (below(ask)? == ["_apis", "connectionData"]).then(|| {
        ok(&json!({ "authenticatedUser": {
            "id": identity(&world.me), "providerDisplayName": world.me,
            "properties": { "Account": { "$value": world.me } }
        }}))
    })
}

/// "Repositories - List" of the collection: every repository that is not gone, with its owner as
/// its project.
fn repositories(ask: &Ask<'_>, world: &World) -> Option<ResponseTemplate> {
    (below(ask)? == ["_apis", "git", "repositories"]).then(|| {
        let value: Vec<Value> = world
            .repositories
            .iter()
            .filter(|key| world.has_repository(key))
            .filter_map(|key| key.split_once('/'))
            .map(|(project, name)| {
                json!({
                    "id": format!("{project}/{name}-guid"), "name": name,
                    "project": { "id": format!("{project}-guid"), "name": project }
                })
            })
            .collect();
        ok(&json!({ "count": value.len(), "value": value }))
    })
}

/// The collection's list (`_apis/git/pullrequests`, every project), a project's
/// (`{project}/_apis/git/pullrequests`) or a repository's
/// (`{project}/_apis/git/repositories/{repository}/pullrequests`); 404 for one that is gone.
fn pull_requests(ask: &Ask<'_>, world: &World) -> Option<ResponseTemplate> {
    let parts = below(ask)?;
    let place = match parts.as_slice() {
        [api, git, list] if api == "_apis" && git == "git" && list == "pullrequests" => {
            String::new()
        }
        [project, api, git, list] if api == "_apis" && git == "git" && list == "pullrequests" => {
            if !world.owners.contains(project) {
                return Some(not_found());
            }
            format!("{project}/")
        }
        [project, api, git, repositories, repository, list]
            if api == "_apis"
                && git == "git"
                && repositories == "repositories"
                && list == "pullrequests" =>
        {
            let key = format!("{project}/{repository}");
            if !world.has_repository(&key) {
                return Some(not_found());
            }
            key
        }
        _ => return None,
    };
    let in_place = |row: &&Row| {
        let key = &row.summary.repository_key;
        place.is_empty()
            || if place.ends_with('/') { key.starts_with(&place) } else { *key == place }
    };
    Some(listing(ask, world.listed().into_iter().filter(in_place).collect()))
}

/// The page of `rows` a list asks for: kept by `searchCriteria.status`, `creatorId` and
/// `reviewerId`, newest created first, paged by `$top` and `$skip`.
fn listing(ask: &Ask<'_>, rows: Vec<&Row>) -> ResponseTemplate {
    let status = ask.param("searchCriteria.status").unwrap_or_else(|| "active".to_owned());
    let creator = ask.param("searchCriteria.creatorId");
    let reviewer = ask.param("searchCriteria.reviewerId");
    let mut rows: Vec<&Row> = rows
        .into_iter()
        .filter(|row| match status.as_str() {
            "completed" => row.summary.state == PullRequestState::Merged,
            "abandoned" => row.summary.state == PullRequestState::Closed,
            "all" => true,
            _ => row.summary.state == PullRequestState::Open,
        })
        .filter(|row| creator.as_ref().is_none_or(|id| identity(row.author()) == *id))
        .filter(|row| {
            reviewer
                .as_ref()
                .is_none_or(|id| row.requested.iter().any(|login| identity(login) == *id))
        })
        .collect();
    rows.sort_by_key(|row| std::cmp::Reverse((row.summary.created_at, row.summary.number)));
    let (skip, top) = paging(ask);
    let value: Vec<Value> =
        rows.iter().skip(skip).take(top).map(|row| pull_request_of(ask.origin, row)).collect();
    ok(&json!({ "count": value.len(), "value": value }))
}

/// `$skip` and `$top` of the request.
fn paging(ask: &Ask<'_>) -> (usize, usize) {
    let number = |name: &str| ask.param(name).and_then(|value| value.parse().ok());
    (number("$skip").unwrap_or(0), number("$top").unwrap_or(DEFAULT_TOP))
}

/// "Repositories - Get": the repository with its project, which the row statuses look up.
fn repository(ask: &Ask<'_>, world: &World) -> Option<ResponseTemplate> {
    let parts = below(ask)?;
    let [project, api, git, repositories, name] = parts.as_slice() else {
        return None;
    };
    if api != "_apis" || git != "git" || repositories != "repositories" {
        return None;
    }
    let key = format!("{project}/{name}");
    if !world.has_repository(&key) {
        return Some(not_found());
    }
    Some(ok(&json!({
        "id": format!("{key}-guid"), "name": name,
        "project": { "id": format!("{project}-guid"), "name": project }
    })))
}

/// Policy evaluations: none, so a row has no checks.
fn evaluations(ask: &Ask<'_>, _world: &World) -> Option<ResponseTemplate> {
    let parts = below(ask)?;
    let is_evaluations = matches!(parts.as_slice(), [_, api, policy, list]
        if api == "_apis" && policy == "policy" && list == "evaluations");
    is_evaluations.then(|| ok(&json!({ "count": 0, "value": [] })))
}

/// The `GitPullRequest` of `row`: project, repository, title, state, author, creation time,
/// reviewers and head commit.
fn pull_request_of(origin: &str, row: &Row) -> Value {
    let summary = &row.summary;
    let (project, repository) =
        summary.repository_key.split_once('/').unwrap_or((&summary.repository_key, ""));
    let person =
        |login: &str| json!({ "id": identity(login), "displayName": login, "uniqueName": login });
    let reviewers: Vec<Value> = row
        .requested
        .iter()
        .map(|login| {
            let mut reviewer = person(login);
            reviewer["vote"] = json!(0);
            reviewer
        })
        .collect();
    json!({
        "pullRequestId": summary.number,
        "status": match summary.state {
            PullRequestState::Open => "active",
            PullRequestState::Merged => "completed",
            PullRequestState::Closed => "abandoned",
        },
        "title": summary.title,
        "repository": {
            "id": format!("{}-guid", summary.repository_key), "name": repository,
            "project": { "id": format!("{project}-guid"), "name": project },
            "url": format!("{origin}/{ORGANIZATION}/{project}/_apis/git/repositories/{repository}")
        },
        "createdBy": person(row.author()),
        "creationDate": rfc3339(summary.created_at),
        "isDraft": summary.is_draft,
        "sourceRefName": format!("refs/heads/{}", summary.source_branch),
        "targetRefName": "refs/heads/main",
        "lastMergeSourceCommit": { "commitId": row.head() },
        "lastMergeTargetCommit": { "commitId": "b".repeat(40) },
        "reviewers": reviewers,
    })
}

fn ok(body: &Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(body)
}

// ===== Extension section =====================================================================
// A later lane extends this host here and only here: a new request gets a route function above
// this line and a row in `ROUTES`; `script.rs` and `log.rs` stay as they are.

/// A route answers the requests it knows from the world and leaves the others (`None`).
type Route = fn(&Ask<'_>, &World) -> Option<ResponseTemplate>;

/// Every route, tried in order; a request none takes gets 404.
const ROUTES: &[Route] = &[connection_data, repositories, pull_requests, repository, evaluations];
