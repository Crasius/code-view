//! Votes: the user's current vote comes from the pull request's participants, and a change
//! withdraws only what is set before it sets the new one.

use review_core::{Provider, ProviderError, ReviewVote};
use serde_json::{Value, json};
use wiremock::{MockServer, ResponseTemplate};

use crate::support::{ME, REPO, bodies, ok_json, pull_request, repo, serve_pull, start, user};

/// The pull request with the signed-in user's participant entry in `state`.
fn voted(state: Option<&str>) -> Value {
    let mut pull = pull_request();
    if let Some(state) = state {
        let me = json!({
            "type": "participant",
            "user": { "type": "user", "uuid": ME, "nickname": "octo", "display_name": "Octo Cat" },
            "role": "REVIEWER",
            "approved": state == "approved",
            "state": state,
        });
        pull["participants"].as_array_mut().expect("participants").push(me);
    }
    pull
}

/// Mounts the four vote calls, each expected `times`: (POST approve, DELETE approve,
/// POST request-changes, DELETE request-changes).
async fn vote_calls(server: &MockServer, times: [u64; 4]) {
    let calls = [
        ("POST", "/approve"),
        ("DELETE", "/approve"),
        ("POST", "/request-changes"),
        ("DELETE", "/request-changes"),
    ];
    for ((verb, tail), count) in calls.into_iter().zip(times) {
        let answer = if verb == "DELETE" { ResponseTemplate::new(204) } else { ok_json(json!({})) };
        repo(verb, &format!("/pullrequests/7{tail}"))
            .respond_with(answer)
            .expect(count)
            .mount(server)
            .await;
    }
}

#[tokio::test]
async fn approving_withdraws_a_change_request_first() {
    let (server, provider) = start().await;
    user(&server).await;
    serve_pull(&server, voted(Some("changes_requested"))).await;
    vote_calls(&server, [1, 0, 0, 1]).await;

    provider.set_vote(REPO, 7, ReviewVote::Approved, None).await.expect("approved");
}

#[tokio::test]
async fn requesting_changes_withdraws_an_approval() {
    let (server, provider) = start().await;
    user(&server).await;
    serve_pull(&server, voted(Some("approved"))).await;
    vote_calls(&server, [0, 1, 1, 0]).await;

    provider.set_vote(REPO, 7, ReviewVote::ChangesRequested, None).await.expect("requested");
}

#[tokio::test]
async fn no_vote_withdraws_what_is_set_and_a_set_vote_is_not_sent_again() {
    let (server, provider) = start().await;
    user(&server).await;
    serve_pull(&server, voted(Some("approved"))).await;
    vote_calls(&server, [0, 1, 0, 0]).await;

    provider.set_vote(REPO, 7, ReviewVote::None, None).await.expect("withdrawn");
    // Approving again while the pull request still names the approval sends nothing.
    provider.set_vote(REPO, 7, ReviewVote::Approved, None).await.expect("already approved");
}

/// Bitbucket's votes take no comment: one given with a vote becomes a general comment.
#[tokio::test]
async fn a_comment_with_a_vote_becomes_a_general_comment() {
    let (server, provider) = start().await;
    user(&server).await;
    serve_pull(&server, voted(None)).await;
    vote_calls(&server, [1, 0, 0, 0]).await;
    let created = json!({
        "type": "pullrequest_comment", "id": 120,
        "content": { "raw": "Ship it." },
        "user": { "type": "user", "uuid": ME, "nickname": "octo" },
        "created_on": "2026-12-03T09:00:00.000000+00:00", "deleted": false, "pending": false
    });
    repo("POST", "/pullrequests/7/comments")
        .respond_with(ResponseTemplate::new(201).set_body_json(created))
        .mount(&server)
        .await;

    provider.set_vote(REPO, 7, ReviewVote::Approved, Some(" Ship it. ")).await.expect("voted");

    let sent = bodies(&server, "POST", "/repositories/acme/app/pullrequests/7/comments").await;
    assert_eq!(sent, [json!({ "content": { "raw": "Ship it." } })]);
}

#[tokio::test]
async fn other_votes_are_refused() {
    let (_server, provider) = start().await;
    let answer = provider.set_vote(REPO, 7, ReviewVote::WaitingForAuthor, None).await;
    assert!(matches!(answer, Err(ProviderError::Unsupported(_))), "{answer:?}");
}
