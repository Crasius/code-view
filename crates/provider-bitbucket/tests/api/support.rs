//! The mock Bitbucket host every API test talks to. The connection's base is the mock server, so
//! the API lives at `{server}/2.0` (the provider's test seam, `client.rs`), and every mounted call
//! asks for the bearer token, so a request without it finds no answer.

use provider_bitbucket::BitbucketProvider;
use review_core::{Connection, ProviderKind, http};
use serde_json::Value;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockBuilder, MockServer, ResponseTemplate};

pub(crate) const TOKEN: &str = "test-token";
/// The repository [`repo`] addresses.
pub(crate) const REPO: &str = "acme/app";
/// The uuid `GET /user` answers ([`user`]).
pub(crate) const ME: &str = "{5e1f0000-0000-4000-8000-00000000c0de}";
/// [`ME`] as it stands in a path.
pub(crate) const ME_IN_PATH: &str = "%7B5e1f0000-0000-4000-8000-00000000c0de%7D";

/// A mock host and the provider on it, signed in with [`TOKEN`], every workspace.
pub(crate) async fn start() -> (MockServer, BitbucketProvider) {
    let server = MockServer::start().await;
    let provider = provider(&server, Some(TOKEN), &[]);
    (server, provider)
}

pub(crate) fn provider(
    server: &MockServer,
    token: Option<&str>,
    workspaces: &[&str],
) -> BitbucketProvider {
    let connection = Connection {
        id: "mock".to_owned(),
        name: "Mock Bitbucket".to_owned(),
        kind: ProviderKind::Bitbucket,
        base_url: server.uri(),
        organizations: workspaces.iter().map(|workspace| (*workspace).to_owned()).collect(),
        token: token.map(str::to_owned),
        password: None,
    };
    // review-core keeps rate-limit pauses per origin for the whole process, and wiremock hands a
    // finished test's port out again: the origin starts unpaused.
    http::resume(&connection.base_url);
    BitbucketProvider::new(connection, http::build_client())
}

/// A call below `/2.0{api_path}` with the bearer token.
pub(crate) fn api(verb: &str, api_path: &str) -> MockBuilder {
    Mock::given(method(verb))
        .and(path(format!("/2.0{api_path}")))
        .and(header("authorization", format!("Bearer {TOKEN}").as_str()))
}

/// A call below `/2.0/repositories/{REPO}{repo_path}` with the bearer token.
pub(crate) fn repo(verb: &str, repo_path: &str) -> MockBuilder {
    api(verb, &format!("/repositories/{REPO}{repo_path}"))
}

pub(crate) fn ok_json(body: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(body)
}

/// A page of `values`, with `next` when given.
pub(crate) fn page(values: Value, next: Option<String>) -> Value {
    let mut page = serde_json::json!({ "pagelen": 50 });
    page["values"] = values;
    if let Some(next) = next {
        page["next"] = Value::from(next);
    }
    page
}

/// `GET /user` answering [`ME`].
pub(crate) async fn user(server: &MockServer) {
    api("GET", "/user").respond_with(ok_json(fixture("user"))).mount(server).await;
}

/// `tests/fixtures/{name}.json`: answers shaped after Bitbucket's published schema and examples,
/// with invented names.
pub(crate) fn fixture(name: &str) -> Value {
    let root = std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets the manifest folder");
    let file =
        std::path::Path::new(&root).join("tests").join("fixtures").join(format!("{name}.json"));
    let text = std::fs::read_to_string(file).expect("the fixture file reads");
    serde_json::from_str(&text).expect("the fixture is JSON")
}

/// The pull request fixture (number 7 of [`REPO`]).
pub(crate) fn pull_request() -> Value {
    fixture("pull_request")
}

/// `GET` of pull request 7 answering `pull`.
pub(crate) async fn serve_pull(server: &MockServer, pull: Value) {
    repo("GET", "/pullrequests/7").respond_with(ok_json(pull)).mount(server).await;
}

/// The JSON bodies `server` received for `verb` on `/2.0{api_path}`.
pub(crate) async fn bodies(server: &MockServer, verb: &str, api_path: &str) -> Vec<Value> {
    let wanted = format!("/2.0{api_path}");
    server
        .received_requests()
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|request| request.method.as_str() == verb && request.url.path() == wanted)
        .map(|request| serde_json::from_slice(&request.body).unwrap_or(Value::Null))
        .collect()
}
