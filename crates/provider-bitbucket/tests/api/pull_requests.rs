//! One pull request: the detail with its merge state, opening one, and the changes that go through
//! a read and a `PUT` of the whole pull request (draft, reviewers, edits), declining and reopening.

use review_core::{
    MergeStatus, NewPullRequest, Provider, ProviderError, PullRequestEdit, PullRequestState,
    ReviewVote,
};
use serde_json::{Value, json};
use wiremock::ResponseTemplate;

use crate::support::{REPO, bodies, ok_json, page, pull_request, repo, serve_pull, start};

const BOB: &str = "{b2000000-0000-4000-8000-000000000002}";
const CY: &str = "{c3000000-0000-4000-8000-000000000003}";
const DEE: &str = "{d4000000-0000-4000-8000-000000000004}";
/// The account ids the reviewers' identities carry (`mapping::user`): comments mention by them.
const BOB_ID: &str = "557058:b2";
const CY_ID: &str = "557058:c3";
const DEE_ID: &str = "557058:d4";
const PULL: &str = "/repositories/acme/app/pullrequests/7";

fn checks(values: Value) -> ResponseTemplate {
    let mut body = json!({});
    body["values"] = values;
    ok_json(body)
}

/// The detail names its branches, both commits, the description's markdown, the reviewers with
/// their votes, the branches git fetches (no pull request refs on Bitbucket) and the merge state.
#[tokio::test]
async fn the_detail_maps_the_pull_request_and_its_mergeability() {
    let (server, provider) = start().await;
    serve_pull(&server, pull_request()).await;
    repo("GET", "/pullrequests/7/mergeability/checks")
        .respond_with(checks(json!([
            { "type": "git_mergeability_check", "status": "PASSED", "blocking": false },
            { "type": "required_approvals_check", "status": "PASSED", "blocking": true }
        ])))
        .expect(1)
        .mount(&server)
        .await;

    let detail = provider.pull_request(REPO, 7).await.expect("the detail");

    assert_eq!(detail.summary.title, "Add the parser");
    assert_eq!(detail.summary.state, PullRequestState::Open);
    assert!(detail.summary.is_draft);
    assert_eq!(detail.description, "Parses **records**.");
    assert_eq!(detail.head_sha, "1a2b3c4d5e6f");
    assert_eq!(detail.target_sha, "0f9e8d7c6b5a");
    assert_eq!(detail.summary.source_branch, "feature/parser");
    assert_eq!(detail.git_fetch_refs, ["refs/heads/feature/parser", "refs/heads/main"]);
    assert_eq!(detail.merge_status, MergeStatus::Mergeable);
    assert_eq!(detail.closed_at, None);
    let reviewers: Vec<(&str, ReviewVote)> = detail
        .summary
        .reviewers
        .iter()
        .map(|reviewer| (reviewer.identity.id.as_str(), reviewer.vote))
        .collect();
    assert_eq!(
        reviewers,
        [
            (BOB_ID, ReviewVote::Approved),
            (CY_ID, ReviewVote::ChangesRequested),
            (DEE_ID, ReviewVote::Approved)
        ]
    );
}

/// A failed git check is a conflict, another blocking check blocks.
#[tokio::test]
async fn failed_checks_read_as_conflicts_or_blocked() {
    for (values, expected) in [
        (
            json!([{ "type": "git_mergeability_check", "status": "FAILED", "blocking": true }]),
            MergeStatus::Conflicts,
        ),
        (
            json!([{ "type": "required_approvals_check", "status": "FAILED", "blocking": true }]),
            MergeStatus::Blocked,
        ),
    ] {
        let (server, provider) = start().await;
        serve_pull(&server, pull_request()).await;
        repo("GET", "/pullrequests/7/mergeability/checks")
            .respond_with(checks(values))
            .mount(&server)
            .await;
        let detail = provider.pull_request(REPO, 7).await.expect("the detail");
        assert_eq!(detail.merge_status, expected);
    }
}

/// The mergeability checks' own rate limit leaves the state unknown and pauses nothing: the next
/// request to the host goes out at once.
#[tokio::test]
async fn a_refused_mergeability_check_leaves_the_state_unknown_and_pauses_nothing() {
    let (server, provider) = start().await;
    serve_pull(&server, pull_request()).await;
    repo("GET", "/pullrequests/7/mergeability/checks")
        .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "600"))
        .mount(&server)
        .await;

    let detail = provider.pull_request(REPO, 7).await.expect("the detail");
    assert_eq!(detail.merge_status, MergeStatus::Unknown);
    let pauses = review_core::http::rate_limits();
    assert!(!pauses.iter().any(|pause| pause.origin == server.uri()), "no pause: {pauses:?}");
    provider.pull_request(REPO, 7).await.expect("the next request goes out");
}

/// A merged pull request asks no mergeability and names when it closed.
#[tokio::test]
async fn a_merged_pull_request_asks_no_mergeability() {
    let (server, provider) = start().await;
    let mut pull = pull_request();
    pull["state"] = json!("MERGED");
    pull["closed_on"] = json!("2026-12-03T08:00:00.000000+00:00");
    serve_pull(&server, pull).await;
    repo("GET", "/pullrequests/7/mergeability/checks")
        .respond_with(checks(json!([])))
        .expect(0)
        .mount(&server)
        .await;

    let detail = provider.pull_request(REPO, 7).await.expect("the detail");
    assert_eq!(detail.summary.state, PullRequestState::Merged);
    assert!(detail.closed_at.is_some());
    assert_eq!(detail.merge_status, MergeStatus::Unknown);
}

#[tokio::test]
async fn opening_sends_the_branches_title_description_and_draft() {
    let (server, provider) = start().await;
    repo("POST", "/pullrequests")
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({ "id": 8 })))
        .mount(&server)
        .await;
    let new = NewPullRequest {
        source_branch: "feature/lexer".to_owned(),
        target_branch: "main".to_owned(),
        title: "Add the lexer".to_owned(),
        description: "Splits *tokens*.".to_owned(),
        is_draft: true,
    };

    assert_eq!(provider.create_pull_request(REPO, &new).await.expect("opened"), 8);
    assert_eq!(
        bodies(&server, "POST", "/repositories/acme/app/pullrequests").await,
        [json!({
            "title": "Add the lexer",
            "source": { "branch": { "name": "feature/lexer" } },
            "destination": { "branch": { "name": "main" } },
            "summary": { "raw": "Splits *tokens*." },
            "draft": true,
        })]
    );
}

async fn serve_put(server: &wiremock::MockServer) {
    repo("PUT", "/pullrequests/7").respond_with(ok_json(pull_request())).mount(server).await;
}

/// The draft state goes through a `PUT` that sends the title, description, destination and every
/// reviewer back, so none is dropped.
#[tokio::test]
async fn the_draft_state_puts_the_pull_request_back_whole() {
    let (server, provider) = start().await;
    serve_pull(&server, pull_request()).await;
    serve_put(&server).await;

    provider.set_draft(REPO, 7, false).await.expect("ready");

    assert_eq!(
        bodies(&server, "PUT", PULL).await,
        [json!({
            "title": "Add the parser",
            "summary": { "raw": "Parses **records**." },
            "destination": { "branch": { "name": "main" } },
            "reviewers": [{ "uuid": BOB }, { "uuid": CY }],
            "draft": false,
        })]
    );
}

#[tokio::test]
async fn an_edit_changes_its_parts_and_keeps_the_reviewers() {
    let (server, provider) = start().await;
    serve_pull(&server, pull_request()).await;
    serve_put(&server).await;
    let edit = PullRequestEdit { title: Some("Parse it".to_owned()), ..PullRequestEdit::default() };

    provider.edit_pull_request(REPO, 7, &edit).await.expect("edited");

    let sent = bodies(&server, "PUT", PULL).await;
    assert_eq!(sent[0]["title"], "Parse it");
    assert_eq!(sent[0]["summary"]["raw"], "Parses **records**.");
    assert_eq!(sent[0]["reviewers"], json!([{ "uuid": BOB }, { "uuid": CY }]));
    assert!(sent[0].get("draft").is_none(), "an edit leaves the draft state alone");
}

/// A reviewer typed by nickname is found among the participants and joins the whole list.
#[tokio::test]
async fn adding_a_reviewer_puts_the_whole_list_with_the_new_uuid() {
    let (server, provider) = start().await;
    serve_pull(&server, pull_request()).await;
    serve_put(&server).await;

    provider.add_reviewer(REPO, 7, "@dee").await.expect("added");

    let sent = bodies(&server, "PUT", PULL).await;
    assert_eq!(sent[0]["reviewers"], json!([{ "uuid": BOB }, { "uuid": CY }, { "uuid": DEE }]));
}

/// Someone who has not joined the pull request is found among the workspace's members.
#[tokio::test]
async fn a_reviewer_outside_the_pull_request_is_found_among_the_members() {
    let (server, provider) = start().await;
    serve_pull(&server, pull_request()).await;
    serve_put(&server).await;
    let members = json!([
        { "type": "workspace_membership", "user": { "type": "user", "uuid": "{f6000000-0000-4000-8000-000000000006}", "nickname": "fay", "display_name": "Fay Member" } }
    ]);
    crate::support::api("GET", "/workspaces/acme/members")
        .respond_with(ok_json(page(members, None)))
        .mount(&server)
        .await;

    provider.add_reviewer(REPO, 7, "Fay").await.expect("added");

    let sent = bodies(&server, "PUT", PULL).await;
    assert_eq!(
        sent[0]["reviewers"][2],
        json!({ "uuid": "{f6000000-0000-4000-8000-000000000006}" })
    );
}

#[tokio::test]
async fn removing_a_reviewer_puts_the_rest() {
    let (server, provider) = start().await;
    serve_pull(&server, pull_request()).await;
    serve_put(&server).await;

    provider.remove_reviewer(REPO, 7, CY_ID).await.expect("removed");
    provider.remove_reviewer(REPO, 7, DEE_ID).await.expect("not a reviewer: nothing to do");

    let sent = bodies(&server, "PUT", PULL).await;
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["reviewers"], json!([{ "uuid": BOB }]));
}

#[tokio::test]
async fn closing_declines_and_reopening_is_refused() {
    let (server, provider) = start().await;
    repo("POST", "/pullrequests/7/decline")
        .respond_with(ok_json(pull_request()))
        .expect(1)
        .mount(&server)
        .await;

    provider.close(REPO, 7).await.expect("declined");
    let reopened = provider.reopen(REPO, 7).await;

    assert!(
        matches!(&reopened, Err(ProviderError::Unsupported(text)) if text == "Bitbucket cannot reopen a declined pull request."),
        "{reopened:?}"
    );
    assert!(!provider.capabilities().reopen);
}
