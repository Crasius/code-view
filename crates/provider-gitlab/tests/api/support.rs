//! The provider and the project answer every test module builds: a GitLab connection to the mock
//! host on the app's own HTTP client, so the tests send the user agent, compression and timeouts
//! the app sends.

use provider_gitlab::GitLabProvider;
use review_core::listing::{ListAsk, UnitAnswer, UnitRequest};
use review_core::{Connection, Provider, ProviderKind, http};
use serde_json::{Value, json};
use wiremock::matchers::{method, path, query_param, query_param_is_missing};
use wiremock::{Mock, MockServer, ResponseTemplate};

pub(crate) const TOKEN: &str = "test-token";
pub(crate) const REPO: &str = "group/sub/project";
/// `GET /projects/:id` of [`REPO`].
pub(crate) const PROJECT: &str = "/api/v4/projects/group%2Fsub%2Fproject";

/// The connection `mock` to `server`, without groups.
pub(crate) fn connection(server: &MockServer, token: Option<&str>) -> Connection {
    Connection {
        id: "mock".to_owned(),
        name: "mock".to_owned(),
        kind: ProviderKind::GitLab,
        base_url: server.uri(),
        organizations: Vec::new(),
        token: token.map(str::to_owned),
        password: None,
    }
}

/// The provider on `connection`. The rate-limit pauses of `review_core::http` last for the whole
/// test process and wiremock hands a finished test's port out again, so the host's pauses end
/// first.
pub(crate) fn provider_on(connection: Connection) -> GitLabProvider {
    http::resume(connection.base_url());
    GitLabProvider::new(connection, http::build_client())
}

pub(crate) fn provider(server: &MockServer, token: Option<&str>) -> GitLabProvider {
    provider_on(connection(server, token))
}

/// The project [`REPO`] with the merge settings of `settings` on top.
pub(crate) fn project(settings: Value) -> Value {
    let mut body = json!({
        "id": 42, "path_with_namespace": REPO, "name": "project", "web_url": "https://gitlab.example.com/group/sub/project",
        "default_branch": "main", "http_url_to_repo": "https://gitlab.example.com/group/sub/project.git",
    });
    let (Value::Object(fields), Value::Object(settings)) = (&mut body, settings) else {
        unreachable!("the body and the settings are JSON objects");
    };
    fields.extend(settings);
    body
}

/// Every unit of `ask` loaded, as a card loads them: one answer per unit, in their order.
pub(crate) async fn load(provider: &GitLabProvider, ask: &ListAsk) -> Vec<UnitAnswer> {
    let units = provider.list_units(ask).units;
    provider.load_units(&units.into_iter().map(UnitRequest::full).collect::<Vec<_>>()).await
}

/// Merge request `iid` of `project` as a listing names it: open, created on day `created_day` of
/// October 2026, updated on the 17th.
pub(crate) fn merge_request(project: &str, project_id: u64, iid: u64, created_day: u32) -> Value {
    json!({
        "id": project_id * 1000 + iid, "iid": iid, "project_id": project_id, "title": format!("Change {iid}"),
        "description": "", "state": "opened", "author": { "id": 2, "username": "grace", "name": "Grace" },
        "source_branch": format!("feature-{iid}"), "target_branch": "main",
        "created_at": format!("2026-10-{created_day:02}T10:00:00Z"), "updated_at": "2026-10-17T10:00:00Z",
        "web_url": format!("https://gitlab.example/{project}/-/merge_requests/{iid}"),
        "references": { "full": format!("{project}!{iid}") }, "labels": [], "reviewers": [],
    })
}

/// Rows of one full page: the page size every listing asks for.
pub(crate) const PAGE: u64 = 100;

/// `pages` pages of [`PAGE`] merge requests of `project` at `route`, each linking the next by its
/// `Link` header, as GitLab pages. Each is asked once; the first twice when there are more, as a
/// walk of more than one page asks it again at its end. With `more` the last page links one
/// further page, which must never be asked. With `total` every page names the host's row count in
/// `x-total`, as GitLab does up to 10,000 rows.
pub(crate) async fn mount_pages(
    server: &MockServer,
    route: &str,
    project: &str,
    pages: u64,
    more: bool,
    total: Option<u64>,
) {
    for number in 1..=pages + u64::from(more) {
        let rows: Vec<Value> =
            (1..=PAGE).map(|row| merge_request(project, 7, (number - 1) * PAGE + row, 1)).collect();
        let mut answer = ResponseTemplate::new(200).set_body_json(Value::Array(rows));
        if let Some(total) = total {
            answer = answer.insert_header("x-total", total.to_string().as_str());
        }
        if number < pages || (more && number == pages) {
            let next = format!("{}{route}?page={}&per_page={PAGE}", server.uri(), number + 1);
            answer = answer.insert_header("Link", format!("<{next}>; rel=\"next\"").as_str());
        }
        let mock = Mock::given(method("GET")).and(path(route));
        let mock = if number == 1 {
            mock.and(query_param_is_missing("page"))
        } else {
            mock.and(query_param("page", number.to_string()))
        };
        let again = u64::from(number == 1 && pages > 1);
        let expected = u64::from(number <= pages) + again;
        mock.respond_with(answer).expect(expected).mount(server).await;
    }
}

/// [`PROJECT`] answers `body`; merges read it first.
pub(crate) async fn mount_project(server: &MockServer, body: Value) {
    Mock::given(method("GET"))
        .and(path(PROJECT))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(server)
        .await;
}
