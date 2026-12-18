//! Signing in: the bearer token, the access check's one read per scope, the workspaces offered as
//! the connection's scope, and the advice for a refusal that names its missing scope.

use review_core::setup::{Access, Feature, ScopeKind};
use review_core::{Provider, ProviderError};
use serde_json::{Value, json};
use wiremock::{MockServer, ResponseTemplate};

use crate::support::{REPO, api, fixture, ok_json, page, provider, repo, start, user};

/// Bitbucket's refusal of a request whose token lacks `scope`.
fn lacks(scope: &str) -> ResponseTemplate {
    ResponseTemplate::new(403).set_body_json(json!({
        "type": "error",
        "error": {
            "message": "Your credentials lack one or more required privilege scopes.",
            "detail": { "granted": ["read:user:bitbucket"], "required": [scope] }
        }
    }))
}

fn workspaces() -> Value {
    page(
        json!([{ "type": "workspace_access", "workspace": { "type": "workspace", "slug": "acme", "name": "Acme" } }]),
        None,
    )
}

async fn serve_workspaces(server: &MockServer) {
    api("GET", "/user/workspaces").respond_with(ok_json(workspaces())).mount(server).await;
    api("GET", "/repositories/acme")
        .respond_with(ok_json(page(fixture("repositories"), None)))
        .mount(server)
        .await;
}

#[tokio::test]
async fn the_token_goes_as_a_bearer_and_names_the_user() {
    let (server, provider) = start().await;
    user(&server).await;

    let me = provider.current_user().await.expect("signed in");

    assert_eq!(me.login.as_deref(), Some("octo"));
    assert_eq!(me.display_name, "Octo Cat");
}

#[tokio::test]
async fn without_a_token_nothing_asks_for_the_user() {
    let server = MockServer::start().await;
    let anonymous = provider(&server, None, &[]);

    let answer = anonymous.current_user().await;

    assert!(answer.is_err());
    assert!(server.received_requests().await.unwrap_or_default().is_empty());
}

/// Each read scope is proven by one read; a refusal names the scope its body names, the write
/// scopes stay unverified.
#[tokio::test]
async fn the_access_check_proves_each_read_scope() {
    let (server, provider) = start().await;
    user(&server).await;
    serve_workspaces(&server).await;
    repo("GET", "/pullrequests")
        .respond_with(lacks("read:pullrequest:bitbucket"))
        .mount(&server)
        .await;
    repo("GET", "/pipelines").respond_with(ok_json(page(json!([]), None))).mount(&server).await;

    let report = provider.inspect_access().await.expect("a report");

    let access = |feature: Feature| {
        report.checks.iter().find(|check| check.feature == feature).map(|check| check.access)
    };
    assert_eq!(report.user.login.as_deref(), Some("octo"));
    assert_eq!(access(Feature::ReadPullRequests), Some(Access::Missing));
    assert_eq!(access(Feature::Pipelines), Some(Access::Granted));
    assert_eq!(access(Feature::GitClone), Some(Access::Granted));
    assert_eq!(access(Feature::Vote), Some(Access::Unverified));
    assert_eq!(access(Feature::Merge), Some(Access::Unverified));
    let read = report.checks.iter().find(|check| check.feature == Feature::ReadPullRequests);
    assert!(read.is_some_and(|check| check.detail.contains("read:pullrequest:bitbucket")));
}

/// A token that may not list workspaces misses the workspace scope and reaches no repository to
/// check the rest on.
#[tokio::test]
async fn a_token_without_workspaces_misses_their_scope() {
    let (server, provider) = start().await;
    user(&server).await;
    api("GET", "/user/workspaces")
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({
            "type": "error", "error": { "message": "Forbidden" }
        })))
        .mount(&server)
        .await;

    let report = provider.inspect_access().await.expect("a report");

    let read = report.checks.iter().find(|check| check.feature == Feature::ReadPullRequests);
    assert!(read.is_some_and(|check| {
        check.access == Access::Missing && check.detail.contains("read:workspace:bitbucket")
    }));
    let pipelines = report.checks.iter().find(|check| check.feature == Feature::Pipelines);
    assert!(pipelines.is_some_and(|check| check.access == Access::Unverified));
}

#[tokio::test]
async fn the_workspaces_are_the_scope_candidates() {
    let (server, provider) = start().await;
    serve_workspaces(&server).await;

    let candidates = provider.discover_scopes().await.expect("candidates");

    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].key, "acme");
    assert_eq!(candidates[0].kind, ScopeKind::Organization);
}

/// A refusal that names its scope says which and links the token page.
#[tokio::test]
async fn a_refusal_names_the_missing_scope() {
    let (server, provider) = start().await;
    repo("GET", "/pullrequests/7/comments")
        .respond_with(lacks("read:pullrequest:bitbucket"))
        .mount(&server)
        .await;

    let error = provider.threads(REPO, 7).await.expect_err("refused");
    let problem = provider.explain_denial(&error).expect("a problem");

    assert_eq!(problem.title, "The token lacks the scope read:pullrequest:bitbucket.");
    assert_eq!(problem.actions[0].url, provider_bitbucket::setup::TOKEN_PAGE);
    assert!(error.to_string().contains("required privilege scopes"), "{error}");
    let other =
        ProviderError::Status { status: 401, path: "/user".to_owned(), body: String::new() };
    assert!(
        provider.explain_denial(&other).is_none_or(|problem| !problem.title.contains("scope "))
    );
}

/// Git takes the API token as the password of Bitbucket's fixed token user.
#[tokio::test]
async fn git_takes_the_token_as_the_token_users_password() {
    let (server, provider) = start().await;

    let remote = provider.git_remote(REPO).await.expect("a remote");

    assert_eq!(remote.clone_url, format!("{}/acme/app.git", server.uri()));
    assert_eq!(
        remote.authorization_header.as_deref(),
        Some("Basic eC1iaXRidWNrZXQtYXBpLXRva2VuLWF1dGg6dGVzdC10b2tlbg==")
    );
}
