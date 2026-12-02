//! Azure DevOps lists as units on the scripted host (`hosts::azure`): self-tests of the host's
//! features (a failure rule, a hold, a limit answer), and the whole app on an organization with
//! several projects, whose project lists go out two at a time and one of which fails alone.

use std::time::Duration;

use reqwest::RequestBuilder;
use serde_json::Value;
use tokio::runtime::Runtime;

use super::super::walkthrough::{has, pump, wait_until, wait_until_unsettled};
use super::hosts::azure::{ORGANIZATION, project_listing};
use super::hosts::{AzureListHost, LimitAnswer, START, World};
use cv_testkit::ScratchDir;

/// A loopback client of the host on a runtime of its own, whose one worker lets a request run
/// while the test waits for something else.
struct Client {
    runtime: Runtime,
    http: reqwest::Client,
    origin: String,
}

/// An answer's status, its `Retry-After` and its body.
struct Answer {
    status: u16,
    retry_after: Option<String>,
    body: Value,
}

impl Answer {
    /// The pull request numbers of a list answer.
    fn numbers(&self) -> Vec<u64> {
        let rows = self.body["value"].as_array().cloned().unwrap_or_default();
        rows.iter().filter_map(|row| row["pullRequestId"].as_u64()).collect()
    }
}

impl Client {
    fn to(origin: String) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("the client's runtime");
        Self { runtime, http: cv_testkit::http_client(), origin }
    }

    fn request(&self, path: &str) -> RequestBuilder {
        self.http.get(format!("{}{path}", self.origin))
    }

    fn get(&self, path: &str) -> Answer {
        self.runtime.block_on(answer(self.request(path)))
    }
}

async fn answer(request: RequestBuilder) -> Answer {
    let response = request.send().await.expect("the host answers");
    let status = response.status().as_u16();
    let retry_after = response
        .headers()
        .get("retry-after")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let bytes = response.bytes().await.expect("the answer's body");
    Answer { status, retry_after, body: serde_json::from_slice(&bytes).unwrap_or(Value::Null) }
}

#[test]
fn a_failure_rule_fails_one_project() {
    let host = AzureListHost::start(World::generated(3, 1, 2));
    let client = Client::to(host.uri());
    host.script().fail(&project_listing("org-02"), 502, 1);
    let first = client.get(&project_listing("org-01"));
    assert_eq!((first.status, first.numbers()), (200, vec![2, 1]), "newest created first");
    assert_eq!(client.get(&project_listing("org-02")).status, 502);
    assert_eq!(client.get(&project_listing("org-02")).status, 200, "the rule answers its count");
    let repositories = client.get(&format!("/{ORGANIZATION}/_apis/git/repositories"));
    let projects: Vec<&str> = repositories.body["value"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|repository| repository["project"]["name"].as_str())
        .collect();
    assert_eq!(projects, ["org-01", "org-02", "org-03"], "the owners are the projects");
    assert_eq!(client.get(&project_listing("org-09")).status, 404, "no such project");
}

#[test]
fn a_held_project_answers_after_release() {
    let host = AzureListHost::start(World::generated(2, 1, 1));
    let client = Client::to(host.uri());
    let held = host.script().hold(&project_listing("org-01"));
    let pending = client.runtime.spawn(answer(client.request(&project_listing("org-01"))));
    cv_testkit::poll_until("the held answer", || held.waiting() == 1);
    assert_eq!(client.get(&project_listing("org-02")).status, 200, "other projects pass");
    assert!(!pending.is_finished(), "the held answer waits");
    held.release();
    let answered = client.runtime.block_on(pending).expect("the request ends");
    assert_eq!((answered.status, answered.numbers()), (200, vec![1]));
}

#[test]
fn a_limit_answer_carries_retry_after() {
    let host = AzureListHost::start(World::generated(1, 1, 1));
    let client = Client::to(host.uri());
    // Azure DevOps blocks with 429 and `Retry-After` in seconds ([docs] rate limits); the
    // script's GitLab answer has that shape.
    let limit = LimitAnswer::GitLab { retry_after: Duration::from_secs(30) };
    host.script().limit(&project_listing("org-01"), limit, 1);
    let limited = client.get(&project_listing("org-01"));
    assert_eq!((limited.status, limited.retry_after.as_deref()), (429, Some("30")));
    assert_eq!(client.get(&project_listing("org-01")).status, 200, "one answer only");
}

/// An organization of four projects: the reach lists them, their lists go out two at a time, the
/// one that fails stays alone with its Retry, and the others' rows show under "Newest created".
#[test]
fn azure_projects_load_two_at_a_time_and_one_failure_stays_alone() {
    let host = AzureListHost::start(World::generated(4, 1, 2));
    let shown = host.script().read(|world| {
        let row = world.listed().into_iter().find(|row| row.owner() == "org-01").cloned();
        row.map(|row| format!("{} {}", row.summary.number, row.summary.title))
    });
    let shown = shown.expect("org-01 has rows");
    // Enough failures for the whole walkthrough: the engine's retries fail too.
    host.script().fail(&project_listing("org-03"), 500, 50);
    let held = host.script().hold(&format!("/{ORGANIZATION}/*/_apis/git/pullrequests"));
    let scratch = ScratchDir::new("azure-units-two-at-a-time");
    let mut harness = host.harness(&scratch);
    wait_until_unsettled(&mut harness, "two project lists in flight", |_| held.waiting() == 2);
    pump(&mut harness, 3.0);
    assert_eq!(held.waiting(), 2, "never more than two project lists in flight");

    held.release();
    // One source failed, of one kind: the card says that kind's state with its Retry, and the
    // failure names the project (`queries/sources.rs`).
    wait_until(&mut harness, "the failed project on the card", |harness| {
        has(harness, "Scripted Azure DevOps: Not updated")
    });
    assert!(has(&harness, "Retry Scripted Azure DevOps"), "the card's way out");
    assert!(
        has(&harness, &format!("{ORGANIZATION}/org-03: 500 scripted failure")),
        "the failure names its project"
    );
    assert!(has(&harness, &shown), "the other projects' rows stay: {shown}");
    assert!(has(&harness, "Newest created"), "the section names the newest creation");

    let log = host.script().log();
    let repositories = format!("/{ORGANIZATION}/_apis/git/repositories");
    assert_eq!(log.count(START, &repositories), 1, "{log}");
    for project in ["org-01", "org-02", "org-04"] {
        assert_eq!(log.count(START, &project_listing(project)), 1, "{project}: {log}");
    }
    assert_eq!(log.count(START, &format!("/{ORGANIZATION}/_apis/git/pullrequests")), 0, "{log}");
}
