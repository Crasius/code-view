//! The access check's version warning: `GET /user` names the account's real id from 4.48.0 on and
//! the hard-coded `0` before it (`setup::is_older_than_supported` records the measurement). The
//! warning costs no request of its own.

use review_core::Provider;
use serde_json::Value;
use wiremock::{MockServer, ResponseTemplate};

use crate::support::{API, api, fixture, ok_json, start};

/// The provider on a host whose `GET /user` answers `user`, after the access check.
async fn checked(user: Value) -> (MockServer, Option<review_core::ServerWarning>) {
    let (server, provider) = start().await;
    api("GET", "/user").respond_with(ok_json(user)).mount(&server).await;
    let report = provider.inspect_access().await.expect("the access check reads the account");
    assert_eq!(report.user.login.as_deref(), Some("octo"));
    let warning = provider.server_warning().await;
    (server, warning)
}

async fn user_requests(server: &MockServer) -> usize {
    let requests = server.received_requests().await.expect("recorded");
    requests.iter().filter(|request| request.url.path() == format!("{API}/user")).count()
}

#[tokio::test]
async fn gitbucket_4_48_0_gets_no_warning() {
    let (server, warning) = checked(fixture("user")).await;
    assert_eq!(warning, None);
    assert_eq!(user_requests(&server).await, 1, "the access check's answer is kept");
}

#[tokio::test]
async fn gitbucket_master_gets_no_warning() {
    let (_server, warning) = checked(fixture("user_master")).await;
    assert_eq!(warning, None);
}

#[tokio::test]
async fn an_older_gitbucket_is_warned_of_with_its_releases() {
    let (server, warning) = checked(fixture("user_4.38.4")).await;
    let warning = warning.expect("4.38.4 is older than supported");
    assert_eq!(
        warning.title,
        "This GitBucket is older than 4.48.0, the oldest version Code View supports."
    );
    let links: Vec<_> = warning.actions.iter().map(|action| action.url.as_str()).collect();
    assert_eq!(links, ["https://github.com/gitbucket/gitbucket/releases"]);
    assert_eq!(user_requests(&server).await, 1, "no request of its own");
}

/// An account that cannot be read warns of nothing: the access check reports the failure itself.
#[tokio::test]
async fn an_unreadable_account_warns_of_nothing() {
    let (server, provider) = start().await;
    api("GET", "/user").respond_with(ResponseTemplate::new(500)).mount(&server).await;
    assert!(provider.inspect_access().await.is_err());
    assert_eq!(provider.server_warning().await, None);
}
