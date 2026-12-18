//! Pipelines and commit statuses: runs of the head commit, a pipeline's steps and logs, "Run again",
//! the rows' checks and the line counts of the diffstat.

use review_core::{CheckState, DiffStat, Provider, RerunAction, RerunKind, RunStatus};
use serde_json::json;
use wiremock::matchers::{header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::support::{REPO, bodies, fixture, ok_json, page, pull_request, repo, serve_pull, start};

const PIPELINE: &str = "{9a000000-0000-4000-8000-0000000000a1}";
const PIPELINE_IN_PATH: &str = "%7B9a000000-0000-4000-8000-0000000000a1%7D";
const TEST_STEP_IN_PATH: &str = "%7B5a000000-0000-4000-8000-0000000000b2%7D";

/// The pipelines of the head's source branch and the pull request's statuses, newest per key.
/// Like bitbucket.org (seen 2026-12-18), `target.commit.hash` finds nothing by the pull request's
/// short id; only the full id or the branch find its pipelines.
async fn serve_checks(server: &MockServer) {
    repo("GET", "/pipelines")
        .and(query_param("target.branch", "feature/parser"))
        .and(query_param("sort", "-created_on"))
        .respond_with(ok_json(page(json!([fixture("pipeline")]), None)))
        .mount(server)
        .await;
    repo("GET", "/pipelines")
        .and(query_param("target.commit.hash", "1a2b3c4d5e6f"))
        .respond_with(ok_json(page(json!([]), None)))
        .mount(server)
        .await;
    repo("GET", "/pullrequests/7/statuses")
        .respond_with(ok_json(page(fixture("statuses"), None)))
        .mount(server)
        .await;
}

/// A pipeline is one run with its page and "Run again"; the status it reports of itself is not a
/// run of its own, an older status of the same key and one of another commit are left out.
#[tokio::test]
async fn runs_are_the_head_pipelines_and_the_other_statuses() {
    let (server, provider) = start().await;
    serve_pull(&server, pull_request()).await;
    serve_checks(&server).await;

    let runs = provider.pipeline_runs(REPO, 7).await.expect("runs");

    let listed: Vec<(&str, &str, RunStatus)> =
        runs.iter().map(|run| (run.id.as_str(), run.name.as_str(), run.status)).collect();
    assert_eq!(
        listed,
        [
            (format!("pipeline:{PIPELINE}").as_str(), "Pipeline #12", RunStatus::Failed),
            ("status:LINT", "Lint", RunStatus::Succeeded),
        ]
    );
    let pipeline = &runs[0];
    assert!(pipeline.has_jobs);
    assert_eq!(
        pipeline.web_url.as_deref(),
        Some(format!("{}/acme/app/pipelines/results/12", server.uri()).as_str())
    );
    assert_eq!(
        pipeline.reruns,
        [RerunAction::new(
            RerunKind::RunAll,
            "feature/parser@1a2b3c4d5e6f00112233445566778899aabbccdd"
        )]
    );
    assert_eq!(runs[1].description.as_deref(), Some("No findings"));
    assert!(!runs[1].has_jobs);
}

/// Steps become jobs with their logs; one the host does not name is named by its place.
#[tokio::test]
async fn steps_are_the_jobs_with_their_logs() {
    let (server, provider) = start().await;
    repo("GET", &format!("/pipelines/{PIPELINE_IN_PATH}/steps"))
        .respond_with(ok_json(page(fixture("steps"), None)))
        .mount(&server)
        .await;

    let jobs =
        provider.pipeline_jobs(REPO, 7, &format!("pipeline:{PIPELINE}")).await.expect("jobs");

    let listed: Vec<(&str, RunStatus)> =
        jobs.iter().map(|job| (job.name.as_str(), job.status)).collect();
    assert_eq!(
        listed,
        [
            ("Build", RunStatus::Succeeded),
            ("Test", RunStatus::Failed),
            ("Step 3", RunStatus::Skipped)
        ]
    );
    assert_eq!(
        jobs[1].log_id.as_deref(),
        Some(format!("{PIPELINE}/{{5a000000-0000-4000-8000-0000000000b2}}").as_str())
    );
    let none = provider.pipeline_jobs(REPO, 7, "status:LINT").await.expect("none");
    assert_eq!(none, [] as [review_core::PipelineJob; 0], "a status has no jobs");
}

/// A finished step's log redirects to storage on another host, which gets no token.
#[tokio::test]
async fn a_log_follows_its_redirect_without_the_token() {
    let (server, provider) = start().await;
    let storage = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/logs/b2"))
        .respond_with(ResponseTemplate::new(200).set_body_string("+ cargo test\n1 failed\n"))
        .expect(1)
        .mount(&storage)
        .await;
    // bitbucket.org serves the log to an octet-stream accept only, 406 to a JSON one.
    repo("GET", &format!("/pipelines/{PIPELINE_IN_PATH}/steps/{TEST_STEP_IN_PATH}/log"))
        .and(header("accept", "application/octet-stream"))
        .respond_with(
            ResponseTemplate::new(307)
                .insert_header("Location", format!("{}/logs/b2", storage.uri())),
        )
        .mount(&server)
        .await;

    let mut log: Vec<u8> = Vec::new();
    let log_id = format!("{PIPELINE}/{{5a000000-0000-4000-8000-0000000000b2}}");
    provider.download_log(REPO, 7, &log_id, &mut log).await.expect("the log");

    assert_eq!(String::from_utf8(log).expect("text"), "+ cargo test\n1 failed\n");
    let asked = storage.received_requests().await.unwrap_or_default();
    assert!(asked.iter().all(|request| !request.headers.contains_key("authorization")));
}

/// "Run again" starts a new pipeline on the run's branch and commit.
#[tokio::test]
async fn run_again_posts_a_pipeline_on_the_branch_and_commit() {
    let (server, provider) = start().await;
    repo("POST", "/pipelines")
        .respond_with(ResponseTemplate::new(201).set_body_json(fixture("pipeline")))
        .mount(&server)
        .await;
    let action = RerunAction::new(
        RerunKind::RunAll,
        "feature/parser@1a2b3c4d5e6f00112233445566778899aabbccdd",
    );

    provider.rerun(REPO, 7, &format!("pipeline:{PIPELINE}"), &action).await.expect("started");

    assert_eq!(
        bodies(&server, "POST", "/repositories/acme/app/pipelines").await,
        [json!({
            "target": {
                "type": "pipeline_ref_target",
                "ref_type": "branch",
                "ref_name": "feature/parser",
                "commit": { "type": "commit", "hash": "1a2b3c4d5e6f00112233445566778899aabbccdd" },
            }
        })]
    );
}

/// A row's checks: its pipelines and the statuses outside them, with the head from the listing or
/// the pull request.
#[tokio::test]
async fn row_checks_are_the_pipelines_and_the_other_statuses() {
    let (server, provider) = start().await;
    serve_pull(&server, pull_request()).await;
    serve_checks(&server).await;

    let statuses = provider.row_statuses(REPO, &[7]).await.expect("statuses");

    let (number, status) = &statuses[0];
    assert_eq!(*number, 7);
    let checks: Vec<(&str, CheckState)> =
        status.checks.iter().map(|check| (check.name.as_str(), check.state)).collect();
    assert_eq!(checks, [("Pipeline #12", CheckState::Failed), ("Lint", CheckState::Passed)]);
    assert_eq!(status.reviewers, None, "the listing's votes stay");
}

/// "Run again" adds a newer pipeline of the same selector on the same commit (as bitbucket.org
/// does): the row counts only the newest, and the page lists the older one as not current.
#[tokio::test]
async fn a_newer_run_of_the_same_selector_replaces_the_older_in_the_checks() {
    let (server, provider) = start().await;
    serve_pull(&server, pull_request()).await;
    let mut again = fixture("pipeline");
    again["uuid"] = json!("{9a000000-0000-4000-8000-0000000000a2}");
    again["build_number"] = json!(13);
    again["state"] = json!({ "name": "COMPLETED", "result": { "name": "SUCCESSFUL" } });
    again["created_on"] = json!("2026-12-02T12:00:00.000000+00:00");
    repo("GET", "/pipelines")
        .and(query_param("target.branch", "feature/parser"))
        .respond_with(ok_json(page(json!([again, fixture("pipeline")]), None)))
        .mount(&server)
        .await;
    repo("GET", "/pullrequests/7/statuses")
        .respond_with(ok_json(page(json!([]), None)))
        .mount(&server)
        .await;

    let statuses = provider.row_statuses(REPO, &[7]).await.expect("statuses");
    let runs = provider.pipeline_runs(REPO, 7).await.expect("runs");

    let checks: Vec<(&str, CheckState)> =
        statuses[0].1.checks.iter().map(|check| (check.name.as_str(), check.state)).collect();
    assert_eq!(checks, [("Pipeline #13", CheckState::Passed)]);
    let listed: Vec<(&str, bool)> =
        runs.iter().map(|run| (run.name.as_str(), run.is_head)).collect();
    assert_eq!(listed, [("Pipeline #13", true), ("Pipeline #12", false)]);
}

/// The diffstat redirects to the repository's diffstat of the two commits; every page is summed.
#[tokio::test]
async fn line_counts_sum_every_page_behind_the_redirect() {
    let (server, provider) = start().await;
    let spec = "/2.0/repositories/acme/app/diffstat/1a2b3c4d5e6f..0f9e8d7c6b5a";
    repo("GET", "/pullrequests/7/diffstat")
        .respond_with(
            ResponseTemplate::new(302).insert_header("Location", format!("{}{spec}", server.uri())),
        )
        .mount(&server)
        .await;
    let file = |added: u64, removed: u64| json!({ "type": "diffstat", "status": "modified", "lines_added": added, "lines_removed": removed });
    let next = format!("{}{spec}?page=2", server.uri());
    crate::support::api("GET", "/repositories/acme/app/diffstat/1a2b3c4d5e6f..0f9e8d7c6b5a")
        .and(wiremock::matchers::query_param_is_missing("page"))
        .respond_with(ok_json(page(json!([file(10, 2), file(3, 0)]), Some(next))))
        .mount(&server)
        .await;
    crate::support::api("GET", "/repositories/acme/app/diffstat/1a2b3c4d5e6f..0f9e8d7c6b5a")
        .and(query_param("page", "2"))
        .respond_with(ok_json(page(json!([file(1, 5)]), None)))
        .mount(&server)
        .await;
    repo("GET", "/pullrequests/9/diffstat")
        .respond_with(
            ResponseTemplate::new(404)
                .set_body_json(json!({ "type": "error", "error": { "message": "Not found" } })),
        )
        .mount(&server)
        .await;

    let stats = provider.diff_stats(REPO, &[7, 9]).await.expect("stats");

    assert_eq!(
        stats,
        [(7, DiffStat::new(14, 7, 3))],
        "a pull request Bitbucket does not know is left out"
    );
}
