//! The checks and approvals of GitHub rows that a repository's REST listing brings: the Favorites
//! lane of a starred repository and the repository's own page. Every search is empty, so the
//! columns come from the status requests alone (`pr{n}: pullRequest(number: n)`), which name the
//! required checks and the reviews.

use cv_runtime::route::Route;
use egui_kittest::Harness;
use review_core::ProviderKind;
use review_store::AppSettings;
use serde_json::{Value, json};
use wiremock::{Request, ResponseTemplate};

use super::super::ReviewApp;
use super::super::walkthrough::{wait_idle, wait_until_unsettled};
use super::{Host, Row, Scene, created_at, names, not_found, ok, refresh};

/// The pull requests the repository's REST listing names.
const LISTED: u64 = 8;
const REPOSITORY: &str = "acme/widgets";
const PULLS: &str = "GET /api/v3/repos/acme/widgets/pulls";
const STATUSES: &str = "POST /api/graphql statuses";

/// Regression (prl-row-status round b, point 8): a row of a repository's REST listing was settled
/// by its host's kind only on Azure DevOps, and a repository page opened over the lane's rows read
/// their statuses only with its own listing. The lane shows both columns, the page shows them in
/// its first frame; the page's own listing may renew once and ask one status batch, no more. A
/// refresh asks once for every row: a GitHub REST row's listing reports no votes, so it is never
/// settled.
#[test]
fn a_repository_page_and_the_favorites_lane_show_checks_and_votes() {
    let host = Host::start("repository", ProviderKind::GitHub, widgets);
    let mut settings = AppSettings::default();
    settings.favorites.toggle("status-repository", REPOSITORY);
    settings.save(&host.paths.settings_file()).expect("save the star");
    host.enter("overview");
    let mut harness = host.harness(1440.0);
    let row = |number: u64| Row::new(ProviderKind::GitHub, number);
    wait_until_unsettled(&mut harness, "the lane's checks and votes", shows_both);
    wait_idle(&mut harness);
    let checks =
        |harness: &Harness<'_, ReviewApp>, number| row(number).checks(harness).unwrap_or_default();
    assert!(checks(&harness, 2).starts_with("Checks of #2: failed"), "{}", checks(&harness, 2));
    assert!(checks(&harness, 3).starts_with("Checks of #3: running"), "{}", checks(&harness, 3));
    assert!(checks(&harness, 4).starts_with("Checks of #4: failed"), "{}", checks(&harness, 4));
    assert_eq!(row(1).approvals(&harness), None, "nobody reviewed #1");
    assert_eq!(
        row(5).approvals(&harness).as_deref(),
        Some(
            "Approvals of #5: 5 approved\nAnn: Approved\nBo: Approved\nCy: Approved\nDee: Approved\nEd: Approved"
        )
    );
    let overview = host.endpoints("overview");
    assert_eq!(overview.get(PULLS), Some(&1), "{overview:?}");
    assert_eq!(overview.get(STATUSES), Some(&1), "the lane's rows in one request: {overview:?}");

    host.enter("page");
    harness.state_mut().navigator.go(Route::RepositoryPullRequests {
        connection_id: "status-repository".to_owned(),
        repository_key: REPOSITORY.to_owned(),
    });
    harness.step();
    assert!(shows_both(&harness), "the page's first frame shows the lane's statuses");
    wait_idle(&mut harness);
    let page = host.endpoints("page");
    let at_most_one = |endpoint| page.get(endpoint).copied().unwrap_or_default() <= 1;
    assert!(at_most_one(PULLS) && at_most_one(STATUSES), "{page:?}");

    host.enter("renew");
    refresh(&mut harness);
    wait_until_unsettled(&mut harness, "the refreshed rows' status", |_| {
        host.endpoints("renew").contains_key(STATUSES)
    });
    wait_idle(&mut harness);
    let renew = host.endpoints("renew");
    assert_eq!(renew.get(PULLS), Some(&1), "{renew:?}");
    assert_eq!(renew.get(STATUSES), Some(&1), "{renew:?}");
    let every_row: Vec<u64> = (1..=LISTED).collect();
    assert_eq!(
        host.asked_pull_requests("renew"),
        [every_row],
        "a GitHub REST row is never settled: every row asks again with the relist"
    );
    assert!(shows_both(&harness));
    host.report(&["overview", "page", "renew"]);
}

/// The checks of #1 and the votes of #5 show: they come with one status request.
fn shows_both(harness: &Harness<'_, ReviewApp>) -> bool {
    let row = |number: u64| Row::new(ProviderKind::GitHub, number);
    row(1).checks(harness).is_some_and(|text| text.contains("passed, 2 of 2"))
        && row(5).approvals(harness).is_some()
}

/// GitHub Enterprise Server: every search is empty, `acme/widgets` lists [`LISTED`] pull requests
/// through REST, and the status query answers their checks (#1 to #4) and reviews (#5 to #8).
fn widgets(request: &Request, _scene: &Scene) -> ResponseTemplate {
    let path = request.url.path();
    let body = String::from_utf8_lossy(&request.body);
    match path {
        "/api/v3/users/acme" => ok(json!({ "login": "acme", "type": "Organization" })),
        "/api/v3/user" => ok(json!({ "login": "me", "id": 9, "name": "Me" })),
        "/api/v3/repos/acme/widgets/pulls" => {
            ok(Value::Array((1..=LISTED).map(rest_row).collect()))
        }
        "/api/graphql" if body.contains("search(") => ok(json!({ "data": { "search": {
            "pageInfo": { "hasNextPage": false, "endCursor": null }, "nodes": [] } } })),
        "/api/graphql" if body.contains("pullRequest(number:") => {
            let aliases: serde_json::Map<String, Value> = asked(&body)
                .into_iter()
                .map(|number| (format!("pr{number}"), status(number)))
                .collect();
            ok(json!({ "data": { "repository": aliases } }))
        }
        _ => match path.strip_prefix("/api/v3/repos/acme/widgets/pulls/") {
            Some(number) => number.parse().map_or_else(|_| not_found(), |n| ok(detail(n))),
            None => not_found(),
        },
    }
}

/// The pull request numbers a status request's body names.
pub(super) fn asked(body: &str) -> Vec<u64> {
    body.split("pullRequest(number: ")
        .skip(1)
        .filter_map(|rest| {
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            rest.get(..digits)?.parse().ok()
        })
        .collect()
}

/// Pull request `number` as `GET /repos/acme/widgets/pulls` lists it.
fn rest_row(number: u64) -> Value {
    let repository = json!({ "full_name": REPOSITORY, "name": "widgets" });
    json!({
        "number": number, "title": format!("Change {number}"), "body": null, "state": "open",
        "draft": false, "html_url": format!("https://example.invalid/{REPOSITORY}/pull/{number}"),
        "user": { "id": 9, "login": "me" },
        "created_at": created_at(number), "updated_at": "2026-10-10T12:00:00Z",
        "closed_at": null, "merged_at": null, "labels": [],
        "requested_reviewers": [], "requested_teams": [],
        "head": { "ref": "feature", "sha": "a".repeat(40), "repo": repository },
        "base": { "ref": "main", "sha": "b".repeat(40), "repo": repository },
        "mergeable": null, "mergeable_state": null
    })
}

/// Pull request `number`'s detail, read for its line counts.
fn detail(number: u64) -> Value {
    let mut row = rest_row(number);
    row["additions"] = json!(3);
    row["deletions"] = json!(1);
    row["changed_files"] = json!(2);
    row
}

/// Pull request `number`'s status: required checks for #1 to #4, reviews for #5 to #8.
fn status(number: u64) -> Value {
    let run = |name: &str, conclusion: Option<&str>| {
        json!({ "__typename": "CheckRun", "name": name, "isRequired": true,
                "status": if conclusion.is_some() { "COMPLETED" } else { "IN_PROGRESS" },
                "conclusion": conclusion })
    };
    let (state, contexts) = match number {
        1 => ("SUCCESS", vec![run("build", Some("SUCCESS")), run("lint", Some("SUCCESS"))]),
        2 | 4 => ("FAILURE", vec![run("build", Some("SUCCESS")), run("lint", Some("FAILURE"))]),
        3 => ("PENDING", vec![run("build", None)]),
        _ => ("", Vec::new()),
    };
    let rollup = (!state.is_empty()).then(|| {
        json!({ "state": state, "contexts": { "totalCount": contexts.len(), "nodes": contexts } })
    });
    let review = |name: &str| {
        let id = names(5).iter().position(|known| *known == name).unwrap_or_default() + 1;
        json!({ "state": "APPROVED",
                "author": { "login": name.to_lowercase(), "databaseId": id, "name": name } })
    };
    let reviews: Vec<Value> = match number {
        5 => names(5).iter().map(|name| review(name)).collect(),
        6..=8 => vec![review("Bo")],
        _ => Vec::new(),
    };
    json!({ "number": number, "reviewDecision": null,
            "reviewRequests": { "nodes": [] },
            "latestOpinionatedReviews": { "nodes": reviews },
            "latestReviews": { "nodes": [] },
            "commits": { "nodes": [{ "commit": { "statusCheckRollup": rollup } }] } })
}
