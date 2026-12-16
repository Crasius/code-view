//! The mock GitBucket host every API test talks to. It serves below a path prefix
//! (`{server}/gitbucket/api/v3`), as a GitBucket behind a reverse proxy does, so every test also
//! proves that requests keep the prefix of the configured web root.

use provider_gitbucket::GitBucketProvider;
use review_core::{Connection, ProviderKind, http};
use serde_json::Value;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockBuilder, MockServer, ResponseTemplate};

pub(crate) const TOKEN: &str = "test-token";
/// The repository [`rest`] addresses.
pub(crate) const REPO: &str = "acme/app";
/// The login `GET /user` answers ([`user`]).
pub(crate) const LOGIN: &str = "octo";
/// Where the host's API lives below the server.
pub(crate) const API: &str = "/gitbucket/api/v3";

/// A mock host and the provider on it, signed in with [`TOKEN`].
pub(crate) async fn start() -> (MockServer, GitBucketProvider) {
    let server = MockServer::start().await;
    let provider = provider(&server, Some(TOKEN), &[]);
    (server, provider)
}

pub(crate) fn provider(
    server: &MockServer,
    token: Option<&str>,
    owners: &[&str],
) -> GitBucketProvider {
    let connection = Connection {
        organizations: owners.iter().map(|owner| (*owner).to_owned()).collect(),
        ..connection(&web_root(server), token, None)
    };
    start_on(connection)
}

/// A provider on `server` signed in with [`TOKEN`] and, for images, with `password`.
pub(crate) fn with_password(server: &MockServer, password: Option<&str>) -> GitBucketProvider {
    start_on(connection(&web_root(server), Some(TOKEN), password))
}

/// The connection to the host at `base_url`.
pub(crate) fn connection(
    base_url: &str,
    token: Option<&str>,
    password: Option<&str>,
) -> Connection {
    Connection {
        id: "mock".to_owned(),
        name: "Mock GitBucket".to_owned(),
        kind: ProviderKind::GitBucket,
        base_url: base_url.to_owned(),
        organizations: Vec::new(),
        token: token.map(str::to_owned),
        password: password.map(str::to_owned),
    }
}

/// The provider of `connection`.
pub(crate) fn start_on(connection: Connection) -> GitBucketProvider {
    // review-core keeps rate-limit pauses per origin for the whole process, and wiremock hands a
    // finished test's port out again: the origin starts unpaused.
    http::resume(&connection.base_url);
    GitBucketProvider::new(connection, http::build_client())
}

/// The web root the connection names, with its path prefix and a trailing slash as typed.
pub(crate) fn web_root(server: &MockServer) -> String {
    format!("{}/gitbucket/", server.uri())
}

/// A call below `{API}{api_path}` with the token header.
pub(crate) fn api(verb: &str, api_path: &str) -> MockBuilder {
    Mock::given(method(verb))
        .and(path(format!("{API}{api_path}")))
        .and(header("authorization", format!("token {TOKEN}").as_str()))
}

/// A call below `{API}/repos/{REPO}{repo_path}` with the token header.
pub(crate) fn rest(verb: &str, repo_path: &str) -> MockBuilder {
    api(verb, &format!("/repos/{REPO}{repo_path}"))
}

pub(crate) fn ok_json(body: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(body)
}

/// `GET /user` answering [`LOGIN`].
pub(crate) async fn user(server: &MockServer) {
    api("GET", "/user").respond_with(ok_json(fixture("user"))).mount(server).await;
}

/// `tests/fixtures/{name}.json`: answers recorded from GitBucket 4.48.0, names and host replaced.
pub(crate) fn fixture(name: &str) -> Value {
    let root = std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets the manifest folder");
    let file =
        std::path::Path::new(&root).join("tests").join("fixtures").join(format!("{name}.json"));
    let text = std::fs::read_to_string(file).expect("the fixture file reads");
    serde_json::from_str(&text).expect("the fixture is JSON")
}

/// `tests/fixtures/{name}.html`: a web page recorded from GitBucket (4.48.0 or master, as its name
/// says), a generated token replaced.
pub(crate) fn page(name: &str) -> String {
    let root = std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets the manifest folder");
    let file =
        std::path::Path::new(&root).join("tests").join("fixtures").join(format!("{name}.html"));
    std::fs::read_to_string(file).expect("the page fixture reads")
}

/// The open pull request fixture as number `number` with head `sha`.
pub(crate) fn pull(number: u64, sha: &str) -> Value {
    let mut pull = fixture("pull_request");
    pull["number"] = Value::from(number);
    pull["head"]["sha"] = Value::from(sha);
    pull
}
