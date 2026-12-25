//! Azure DevOps throttling against a mock REST API: blocked requests (429 + `Retry-After`) pause
//! the host and are retried once; delayed ones (200 + `Retry-After`) slow the next request down.
//! No test waits a pause out: it sees the request wait at the gate, then ends the pause itself
//! (that a pause ends at the host's time is tested on the gate, `review_core::http::budget`).
//! Headers as documented on learn.microsoft.com/azure/devops/integrate/concepts/rate-limits.

use std::time::Duration;

use review_core::{Provider, ProviderError, http};
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::support::{COLLECTION, TOKEN, provider};

const REPOSITORIES: &str = "/coll/_apis/git/repositories";

fn blocked() -> ResponseTemplate {
    ResponseTemplate::new(429)
        .insert_header("Retry-After", "600")
        .insert_header("X-RateLimit-Resource", "Core")
        .insert_header("X-RateLimit-Remaining", "0")
        .set_body_json(json!({ "message": "TF400733: The request has been canceled: Request was blocked due to exceeding usage of resource 'Core'." }))
}

/// Waits until a request waits out the server's pause of ten minutes, then ends the pause. Returns
/// how many requests the server had received while it held.
async fn end_the_pause_once_a_request_waits(server: &MockServer) -> usize {
    let origin = server.uri();
    http::slots_when(&origin, http::Api::Rest, |slots| slots.waiting_open == 1).await;
    let pause = http::pause_of(&origin, http::Api::Rest).expect("the host is paused");
    assert!(pause.resumes_in > Duration::from_secs(60), "for the time it named: {pause:?}");
    let sent = server.received_requests().await.expect("recorded").len();
    http::resume(&origin);
    sent
}

async fn mount_repositories(server: &MockServer, response: ResponseTemplate) {
    Mock::given(method("GET")).and(path(REPOSITORIES)).respond_with(response).mount(server).await;
}

#[tokio::test]
async fn still_blocked_ends_in_rate_limited_error() {
    let server = MockServer::start().await;
    mount_repositories(&server, blocked()).await;

    let provider = provider(&server, &[COLLECTION], Some(TOKEN));
    let call = tokio::spawn(async move { provider.list_repositories(None).await });
    end_the_pause_once_a_request_waits(&server).await;
    let error = call.await.expect("task").expect_err("still blocked");
    assert!(matches!(error, ProviderError::RateLimited { .. }), "{error:?}");
    assert_eq!(server.received_requests().await.expect("recorded").len(), 2);
}

#[tokio::test]
async fn delayed_answer_pauses_the_next_request() {
    let server = MockServer::start().await;
    mount_repositories(
        &server,
        ResponseTemplate::new(200)
            .insert_header("Retry-After", "600")
            .insert_header("X-RateLimit-Delay", "0.8")
            .set_body_json(json!({ "count": 0, "value": [] })),
    )
    .await;
    let provider = provider(&server, &[COLLECTION], Some(TOKEN));

    provider.list_repositories(None).await.expect("delayed but answered");
    assert!(
        http::rate_limits().iter().any(|notice| notice.origin == server.uri()),
        "the host asked to slow down"
    );
    let next = tokio::spawn(async move { provider.list_repositories(None).await });
    let sent = end_the_pause_once_a_request_waits(&server).await;
    assert_eq!(sent, 1, "the next request waits the pause out");
    next.await.expect("task").expect("second");
}
