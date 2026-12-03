//! What a row carries and what it costs: a repository unit asks no status, a slim row names no
//! reviewer and forgets the statuses a full search kept, the reach says when it cannot list the
//! organizations, and the cases of the old overview tests, restored as loads.

use review_core::listing::{AnswerKind, ListAsk, ListUnit, Reports, ReviewerReport, UnitRequest};
use review_core::{CheckState, Provider, PullRequestScope, PullRequestSummary, ReviewVote};
use serde_json::{Value, json};
use wiremock::matchers::{body_string_contains, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::{
    CLI_TOKEN, TOKEN, answer, fixture, graphql, graphql_as, in_repository, list,
    mount_organization, mount_user, node, numbers, ok_json, provider, provider_with_token, query,
    results, unit,
};

/// Regression (entries 10 and 22 of the second review): every load of a repository unit asked its
/// rows' statuses, also off screen and when every page answered 304. A starred repository's unit
/// answers its REST rows alone, twice, the second time from 304s.
#[tokio::test]
async fn a_favorite_repository_unit_asks_no_status_also_on_a_304() {
    let server = MockServer::start().await;
    let rows: Vec<Value> = (1..=30)
        .map(|number| {
            let mut row = fixture("pull_request");
            row["number"] = json!(number);
            row
        })
        .collect();
    let pulls = || Mock::given(method("GET")).and(path("/api/v3/repos/contoso/app/pulls"));
    pulls()
        .and(header("if-none-match", "\"p1\""))
        .respond_with(ResponseTemplate::new(304).insert_header("etag", "\"p1\""))
        .with_priority(1)
        .expect(1)
        .mount(&server)
        .await;
    pulls()
        .respond_with(ok_json(Value::Array(rows)).insert_header("etag", "\"p1\""))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/graphql"))
        .respond_with(ok_json(json!({ "data": { "repository": {} } })))
        .expect(0)
        .mount(&server)
        .await;
    let provider = provider_with_token(&server);
    let starred = ListAsk {
        repositories: vec!["contoso/app".to_owned()],
        ..query(PullRequestScope::Visible)
    };

    for load in 0..2 {
        let rows = list(&provider, &starred).await.expect("the starred repository");
        assert_eq!(rows.len(), 30, "load {load}");
    }
}

/// Regression (entry 16 of the second review): a slim owner row named the requested reviewers
/// only, and replaced the votes a full row of the same pull request brought. It names none, and
/// its unit says it reports no reviewers (`ReviewerReport::Unreported`).
#[tokio::test]
async fn a_slim_owner_row_names_no_reviewer() {
    let server = MockServer::start().await;
    mount_organization(&server, "acme").await;
    let mut asked = node("acme/app", 7, "2026-10-01T10:00:00Z", None);
    asked["reviewRequests"] = json!({ "nodes": [{ "requestedReviewer": {
        "__typename": "User", "login": "bob", "databaseId": 2 } }] });
    graphql(r#""q":"is:pr is:open org:acme sort:updated""#)
        .respond_with(results(&[asked]))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &["acme"], Some(TOKEN));
    let acme = unit(&provider, &query(PullRequestScope::Visible), "owner:acme:open");

    let rows = answer(&provider, UnitRequest::full(acme)).await.expect("acme").rows;
    assert_eq!(numbers(&rows), [7]);
    assert!(rows[0].reviewers.is_empty(), "{:?}", rows[0].reviewers);
}

/// Whether `row` carries what `unit` says its rows report: checks, line counts, reviewers, votes.
fn assert_reports(unit: &ListUnit, row: &PullRequestSummary) {
    let reports = unit.reports;
    let named = !row.reviewers.is_empty();
    let voted = row.reviewers.iter().any(|reviewer| reviewer.vote != ReviewVote::None);
    let said = match reports.reviewers {
        ReviewerReport::Unreported => (false, false),
        ReviewerReport::Asked | ReviewerReport::Requested => (true, false),
        ReviewerReport::WithVotes => (true, true),
    };
    let id = unit.id.as_str();
    assert_eq!(row.checks.is_some(), reports.checks, "{id}: checks");
    assert_eq!(row.diff_stat.lines.is_some(), reports.line_counts, "{id}: line counts");
    assert_eq!((named, voted), said, "{id}: reviewers {:?}", row.reviewers);
}

/// What each kind of unit says its rows report is what its mapping fills: the host answers every
/// row with a rollup, an approval by ann, a request of cy and line counts (the REST listing
/// carries no line counts and no reviews, as the host's listing has none).
#[tokio::test]
async fn each_unit_says_what_its_rows_report() {
    let server = MockServer::start().await;
    mount_organization(&server, "acme").await;
    let mut rich = node("acme/app", 7, "2026-10-01T10:00:00Z", Some("SUCCESS"));
    rich["reviewRequests"] = json!({ "nodes": [{ "requestedReviewer": {
        "__typename": "User", "login": "cy", "databaseId": 3 } }] });
    rich["latestOpinionatedReviews"] = json!({ "nodes": [{ "state": "APPROVED", "author": { "login": "ann", "databaseId": 1 } }] });
    rich["additions"] = json!(5);
    rich["deletions"] = json!(2);
    rich["changedFiles"] = json!(1);
    graphql("is:pr").respond_with(results(&[rich])).mount(&server).await;
    let mut listed = fixture("pull_request");
    if let Some(row) = listed.as_object_mut() {
        for field in ["additions", "deletions", "changed_files"] {
            row.remove(field);
        }
    }
    Mock::given(method("GET"))
        .and(path("/api/v3/repos/acme/app/pulls"))
        .respond_with(ok_json(json!([listed])))
        .mount(&server)
        .await;
    let mine = provider_with_token(&server);
    let owners = provider(&server, &["acme"], Some(TOKEN));
    let (visible, role) = (PullRequestScope::Visible, PullRequestScope::ReviewRequested);
    let cases = [
        (&mine, query(visible), "mine:involved:open", ReviewerReport::WithVotes),
        (&owners, query(visible), "owner:acme:open", ReviewerReport::Unreported),
        (&mine, in_repository("acme/app", role), "", ReviewerReport::WithVotes),
        (
            &mine,
            in_repository("acme/app", PullRequestScope::Repository),
            "repo:acme/app:open",
            ReviewerReport::Requested,
        ),
    ];

    for (provider, ask, id, reviewers) in cases {
        let units = provider.list_units(&ask).units;
        let unit = if id.is_empty() { units[0].clone() } else { unit(provider, &ask, id) };
        assert_eq!(unit.reports.reviewers, reviewers, "{}", unit.id);
        let rows = answer(provider, UnitRequest::full(unit.clone())).await.expect("rows").rows;
        assert_eq!(rows.len(), 1, "{}", unit.id);
        assert_reports(&unit, &rows[0]);
    }
}

/// The fields of `row` that differ from `fullest`'s, among those its unit `reports`: the author
/// by its account alone where the unit does not report the name; the reviewers as the report
/// names them (every one with votes, every one by account, the pending requests alone: the
/// fullest row's reviewers without a vote, or none); the commits only where both name them (the
/// list store keeps the commits a row does not name).
fn differences(
    row: &PullRequestSummary,
    fullest: &PullRequestSummary,
    reports: Reports,
) -> Vec<&'static str> {
    let author = if reports.author_name {
        row.author == fullest.author
    } else {
        row.author.id == fullest.author.id
    };
    let ids = |row: &PullRequestSummary, pending: bool| -> Vec<String> {
        let named = row.reviewers.iter();
        let mut ids: Vec<String> = named
            .filter(|reviewer| !pending || reviewer.vote == ReviewVote::None)
            .map(|reviewer| reviewer.identity.id.clone())
            .collect();
        ids.sort();
        ids
    };
    let reviewers = match reports.reviewers {
        ReviewerReport::WithVotes => row.reviewers == fullest.reviewers,
        ReviewerReport::Asked => ids(row, false) == ids(fullest, false),
        // The pending requests: the fullest row's reviewers without a vote, and no vote.
        ReviewerReport::Requested => {
            ids(row, false) == ids(fullest, true)
                && row.reviewers.iter().all(|reviewer| reviewer.vote == ReviewVote::None)
        }
        ReviewerReport::Unreported => row.reviewers.is_empty(),
    };
    let commit = |one: &Option<String>, other: &Option<String>| {
        one.is_none() || other.is_none() || one == other
    };
    [
        (
            "repository",
            (&row.repository_key, &row.repository_name)
                == (&fullest.repository_key, &fullest.repository_name),
        ),
        ("number and title", (row.number, &row.title) == (fullest.number, &fullest.title)),
        ("author", author),
        ("state", (row.state, row.is_draft) == (fullest.state, fullest.is_draft)),
        (
            "branches",
            (&row.source_branch, &row.target_branch)
                == (&fullest.source_branch, &fullest.target_branch),
        ),
        ("times", (row.created_at, row.updated_at) == (fullest.created_at, fullest.updated_at)),
        ("address", row.web_url == fullest.web_url),
        ("labels", row.labels == fullest.labels),
        ("reviewers", reviewers),
        ("checks", !reports.checks || row.checks == fullest.checks),
        ("line counts", !reports.line_counts || row.diff_stat == fullest.diff_stat),
        (
            "commits",
            commit(&row.head_sha, &fullest.head_sha)
                && commit(&row.target_sha, &fullest.target_sha),
        ),
    ]
    .into_iter()
    .filter_map(|(field, is_same)| (!is_same).then_some(field))
    .collect()
}

/// Pull request acme/app#7 as the REST listing names it: the author as the REST `user` object, the
/// pending request of cy, the labels ui, api and bug in that order, both commits, no line counts
/// (the listing has none).
fn listed_as_rest(user: Value) -> Value {
    let repo = json!({ "full_name": "acme/app", "name": "app" });
    let mut listed = fixture("pull_request");
    for (field, value) in [
        ("number", json!(7)),
        ("title", json!("Change 7")),
        ("draft", json!(false)),
        ("user", user),
        ("html_url", json!("https://ghe.example/acme/app/pull/7")),
        ("created_at", json!("2026-10-01T10:00:00Z")),
        ("updated_at", json!("2026-10-01T10:00:00Z")),
        ("requested_reviewers", json!([{ "id": 3, "login": "cy" }])),
        ("requested_teams", json!([])),
        (
            "labels",
            json!([
                { "id": 6, "name": "ui", "color": "0e8a16", "description": null },
                { "id": 7, "name": "api", "color": "1d76db", "description": null },
                { "id": 5, "name": "bug", "color": "d73a4a", "description": "Something is broken" }
            ]),
        ),
        ("head", json!({ "ref": "feature/7", "sha": "h7", "repo": repo })),
        ("base", json!({ "ref": "main", "sha": "b7", "repo": repo })),
    ] {
        listed[field] = value;
    }
    if let Some(row) = listed.as_object_mut() {
        for field in ["additions", "deletions", "changed_files"] {
            row.remove(field);
        }
    }
    listed
}

/// Pull request acme/app#7 in one state as the full search node, the repository role search, the
/// slim owner node and the REST repository listing name it in their APIs' shapes, each with its
/// unit and mapped row, in that order: the search node names the author as the GraphQL `author`,
/// the REST listing as the `user` object. The two APIs name the labels in two orders, neither of
/// them the order of the names.
async fn mapped_through_every_unit_kind(
    author: Value,
    user: Value,
) -> Vec<(ListUnit, PullRequestSummary)> {
    let server = MockServer::start().await;
    mount_organization(&server, "acme").await;
    let mut searched = node("acme/app", 7, "2026-10-01T10:00:00Z", Some("SUCCESS"));
    searched["author"] = author;
    searched["labels"] = json!({ "nodes": [
        { "name": "bug", "color": "d73a4a", "description": "Something is broken" },
        { "name": "ui", "color": "0e8a16", "description": null },
        { "name": "api", "color": "1d76db", "description": null } ] });
    searched["reviewRequests"] = json!({ "nodes": [{ "requestedReviewer": {
        "__typename": "User", "login": "cy", "databaseId": 3 } }] });
    searched["latestOpinionatedReviews"] = json!({ "nodes": [
        { "state": "APPROVED", "author": { "login": "bob", "databaseId": 2 } } ] });
    searched["additions"] = json!(5);
    searched["deletions"] = json!(2);
    searched["changedFiles"] = json!(1);
    graphql("is:pr").respond_with(results(&[searched])).mount(&server).await;
    Mock::given(method("GET"))
        .and(path("/api/v3/repos/acme/app/pulls"))
        .respond_with(ok_json(json!([listed_as_rest(user)])))
        .mount(&server)
        .await;
    let mine = provider_with_token(&server);
    let owners = provider(&server, &["acme"], Some(TOKEN));
    let visible = PullRequestScope::Visible;
    let in_app = |role| in_repository("acme/app", role);
    let kinds = [
        (&mine, query(visible), "mine:involved:open"),
        (&mine, in_app(PullRequestScope::ReviewRequested), ""),
        (&owners, query(visible), "owner:acme:open"),
        (&mine, in_app(PullRequestScope::Repository), "repo:acme/app:open"),
    ];
    let mut mapped = Vec::new();
    for (provider, ask, id) in kinds {
        let units = provider.list_units(&ask).units;
        let unit = if id.is_empty() { units[0].clone() } else { unit(provider, &ask, id) };
        let rows = answer(provider, UnitRequest::full(unit.clone())).await.expect("rows").rows;
        assert_eq!(rows.len(), 1, "{}", unit.id);
        mapped.push((unit, rows[0].clone()));
    }
    mapped
}

/// Regression (review of the built row reports, entry 5; closing review, entries 3 and 6): one
/// pull request in one state maps through every unit kind to rows that agree with the full node's
/// in every field each unit says it reports. The REST listing's user object has no profile name,
/// so its unit leaves the author's name out of its report and every search kind reports it,
/// checked against each row both ways (the profile name is not the login). Both mappings sort the
/// labels by name, so either sort taken out fails.
#[tokio::test]
async fn one_pull_request_maps_alike_through_every_unit_kind() {
    let avatar = "https://avatars.example/u/1?v=4";
    let author = json!({ "login": "ann", "databaseId": 1, "name": "Ann Lee", "avatarUrl": avatar });
    let user = json!({ "id": 1, "login": "ann", "avatar_url": avatar });
    let mapped = mapped_through_every_unit_kind(author, user).await;

    let (full, fullest) = &mapped[0];
    let everything = Reports {
        checks: true,
        line_counts: true,
        reviewers: ReviewerReport::WithVotes,
        author_name: true,
    };
    assert_eq!(full.reports, everything, "the full node reports every field");
    let names: Vec<bool> = mapped.iter().map(|(unit, _)| unit.reports.author_name).collect();
    assert_eq!(names, [true, true, true, false], "the searches name the author, REST does not");
    for (unit, row) in &mapped {
        assert_eq!(differences(row, fullest, unit.reports), Vec::<&str>::new(), "{}", unit.id);
        let author = &row.author;
        let is_named = author.login.as_deref() != Some(author.display_name.as_str());
        assert_eq!(is_named, unit.reports.author_name, "{}: the author's name {author:?}", unit.id);
    }
    let labels: Vec<&str> = fullest.labels.iter().map(|label| label.name.as_str()).collect();
    assert_eq!(labels, ["api", "bug", "ui"], "sorted by name");
}

/// Regression (closing review of the row reports, entry 1): a pull request of a deleted account
/// changed its author at every other answer of a search and the REST listing. The search names no
/// author for it and the REST listing GitHub's reserved `ghost` user object (from memory of
/// GitHub's API, untested on the host): every unit kind maps one author.
#[tokio::test]
async fn a_deleted_accounts_pull_request_has_one_author_in_every_unit_kind() {
    let avatar = "https://avatars.example/u/10137?v=4";
    let user = json!({ "id": 10137, "login": "ghost", "avatar_url": avatar });
    let mapped = mapped_through_every_unit_kind(Value::Null, user).await;

    let fullest = &mapped[0].1;
    for (unit, row) in &mapped {
        assert_eq!(differences(row, fullest, unit.reports), Vec::<&str>::new(), "{}", unit.id);
        assert_eq!(row.author, fullest.author, "{}: the author", unit.id);
    }
}

/// Regression (entry 17 of the second review): a row that left a full-node search but stayed in a
/// slim owner search kept answering its checks from what the full search saw. Once the full search
/// no longer lists it, the slim search drops it, and the row's statuses are asked again. While a
/// full search lists it, its kept status stays, whichever search answered last.
#[tokio::test]
async fn a_slim_search_forgets_what_no_full_search_lists_any_more() {
    let server = MockServer::start().await;
    mount_organization(&server, "acme").await;
    let mut pending = node("acme/app", 9, "2026-10-01T10:00:00Z", Some("PENDING"));
    pending["reviewDecision"] = json!("REVIEW_REQUIRED");
    let review = r#""q":"is:pr is:open review-requested:@me org:acme sort:updated""#;
    graphql(review)
        .respond_with(results(&[pending.clone()]))
        .up_to_n_times(1)
        .with_priority(1)
        .expect(1)
        .mount(&server)
        .await;
    graphql(review).respond_with(results(&[])).expect(1).mount(&server).await;
    graphql(r#""q":"is:pr is:open org:acme sort:updated""#)
        .respond_with(results(&[pending]))
        .expect(2)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/graphql"))
        .and(body_string_contains("pr9: pullRequest(number: 9)"))
        .respond_with(ok_json(json!({ "data": { "repository": { "pr9": {
            "number": 9, "reviewDecision": "APPROVED",
            "commits": { "nodes": [{ "commit": { "statusCheckRollup": { "state": "SUCCESS" } } }] }
        } } } })))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &["acme"], Some(TOKEN));
    let review =
        unit(&provider, &query(PullRequestScope::ReviewRequested), "mine:review:acme:open");
    let acme = unit(&provider, &query(PullRequestScope::Visible), "owner:acme:open");
    let status =
        async || provider.row_statuses("acme/app", &[9]).await.expect("a status")[0].1.reported;

    answer(&provider, UnitRequest::full(review.clone())).await.expect("the full search");
    answer(&provider, UnitRequest::full(acme.clone())).await.expect("the slim search");
    assert_eq!(status().await, Some(CheckState::Pending), "kept: the full search lists it");
    answer(&provider, UnitRequest::full(review)).await.expect("the request is gone");
    answer(&provider, UnitRequest::full(acme)).await.expect("the slim search");
    assert_eq!(status().await, Some(CheckState::Passed), "asked again");
}

/// Regression (entry 1 of the second review): a token that may not list its organizations (403)
/// made the reach list the own account alone and say nothing. It says why, with the token page.
#[tokio::test]
async fn a_token_without_read_org_says_why_its_organizations_are_missing() {
    let server = MockServer::start().await;
    mount_user(&server).await;
    Mock::given(method("GET"))
        .and(path("/api/v3/user/orgs"))
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({ "message": "Forbidden" })))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider_with_token(&server);
    let reach = unit(&provider, &query(PullRequestScope::Visible), "reach:open");

    let found = answer(&provider, UnitRequest::full(reach)).await.expect("the reach");
    assert_eq!(super::ids(&found.found), ["owner:mona:open"]);
    let problem = found.access.expect("the organizations are unknown");
    assert_eq!(
        problem.title,
        "Your organizations can't be listed: the token lacks the read:org scope."
    );
    assert_eq!(
        problem.fix,
        "Add the read:org scope to the token on its page, or name the organizations in the \
         connection's owners."
    );
    assert_eq!(problem.actions[0].label, "Add read:org");
    assert_eq!(problem.actions[0].url, format!("{}/settings/tokens", server.uri()));
}

/// The lead's decision on found units (rule 8): the reach answers in full only when it could list
/// the organizations, so the list store drops an organization a full answer no longer names. When
/// `/user/orgs` is refused, the answer is a delta: the own account is added, the organizations an
/// earlier answer found stay in the list (a delta only adds), and the access problem says why.
#[tokio::test]
async fn organizations_stay_when_the_token_can_no_longer_list_them() {
    let listed = MockServer::start().await;
    mount_user(&listed).await;
    Mock::given(method("GET"))
        .and(path("/api/v3/user/orgs"))
        .respond_with(ok_json(json!([{ "login": "acme" }])))
        .expect(1)
        .mount(&listed)
        .await;
    let provider = provider_with_token(&listed);
    let reach = unit(&provider, &query(PullRequestScope::Visible), "reach:open");
    let found = answer(&provider, UnitRequest::full(reach)).await.expect("the reach");
    assert_eq!(super::ids(&found.found), ["owner:mona:open", "owner:acme:open"]);
    assert_eq!(found.kind, AnswerKind::Full, "every organization named");

    let refused = MockServer::start().await;
    mount_user(&refused).await;
    Mock::given(method("GET"))
        .and(path("/api/v3/user/orgs"))
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({ "message": "Forbidden" })))
        .expect(1)
        .mount(&refused)
        .await;
    let provider = provider_with_token(&refused);
    let reach = unit(&provider, &query(PullRequestScope::Visible), "reach:open");
    let found = answer(&provider, UnitRequest::full(reach)).await.expect("the reach");
    assert_eq!(found.kind, AnswerKind::Delta, "the organizations found before stay");
    assert_eq!(super::ids(&found.found), ["owner:mona:open"], "the own account is added");
    assert!(found.access.is_some(), "the access problem says why");
}

/// A GitHub CLI token without `read:org` is not changed on the token page: the reach names the
/// `gh` command that adds the scope instead of a link there.
#[tokio::test]
async fn a_cli_token_without_read_org_names_gh_auth_refresh() {
    let server = MockServer::start().await;
    mount_user(&server).await;
    Mock::given(method("GET"))
        .and(path("/api/v3/user/orgs"))
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({ "message": "Forbidden" })))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &[], Some(CLI_TOKEN));
    let reach = unit(&provider, &query(PullRequestScope::Visible), "reach:open");

    let found = answer(&provider, UnitRequest::full(reach)).await.expect("the reach");
    let problem = found.access.expect("the organizations are unknown");
    assert_eq!(
        problem.fix,
        "Run gh auth refresh -s read:org in a terminal, then choose Fix token and Use my GitHub \
         CLI sign-in again, or name the organizations in the connection's owners."
    );
    assert!(problem.actions.is_empty(), "{:?}", problem.actions);
}

/// A fine-grained token gets an empty list of organizations whatever it can see: the reach says
/// so and names the way out, the connection's owners.
#[tokio::test]
async fn a_fine_grained_token_says_it_cannot_list_organizations() {
    let server = MockServer::start().await;
    let token = "github_pat_test";
    Mock::given(method("GET"))
        .and(path("/api/v3/user"))
        .respond_with(ok_json(json!({ "id": 1, "login": "mona" })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v3/user/orgs"))
        .respond_with(ok_json(json!([])))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &[], Some(token));
    let reach = unit(&provider, &query(PullRequestScope::Visible), "reach:open");

    let found = answer(&provider, UnitRequest::full(reach)).await.expect("the reach");
    let problem = found.access.expect("the organizations are unknown");
    assert_eq!(problem.title, "A fine-grained token can't list your organizations.");
    assert_eq!(problem.fix, "Name the token's organization in the connection's owners with Fix.");
    assert_eq!(found.kind, AnswerKind::Delta, "the empty list names no organization");
}

/// Rule 8 of found units (the fix review's blocking finding): single sign-on hid an organization
/// whose name could not be looked up, so no unit names it. The reach's answer is a delta, else the
/// list store would drop that organization's unit and rows; the problem names the unnamed one.
#[tokio::test]
async fn an_organization_hidden_without_a_name_keeps_the_reach_a_delta() {
    let server = MockServer::start().await;
    mount_user(&server).await;
    Mock::given(method("GET"))
        .and(path("/api/v3/user/orgs"))
        .respond_with(
            ok_json(json!([{ "login": "acme" }]))
                .insert_header("x-github-sso", "partial-results; organizations=4242"),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v3/organizations/4242"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    let provider = provider_with_token(&server);
    let reach = unit(&provider, &query(PullRequestScope::Visible), "reach:open");

    let found = answer(&provider, UnitRequest::full(reach)).await.expect("the reach");
    assert_eq!(super::ids(&found.found), ["owner:mona:open", "owner:acme:open"]);
    assert_eq!(found.kind, AnswerKind::Delta, "an organization is in no found unit");
    let problem = found.access.expect("the unnamed organization");
    assert_eq!(
        problem.title,
        "Pull requests from an organization are missing: the sign-in is not authorized for its \
         SAML single sign-on."
    );
}

/// Regression (blocking finding 4 of the fix review): the latest listing of a full search was kept
/// by its query, and a batch's query changes with its composition. A row an old composition listed
/// stayed "listed by a full search" for good, so a slim owner row served its old status. The
/// listing is kept by unit: `acme/a`'s own answer without #9 replaces the one with it.
#[tokio::test]
async fn a_batch_of_another_composition_replaces_its_units_listing() {
    let server = MockServer::start().await;
    mount_organization(&server, "acme").await;
    let pending = node("acme/a", 9, "2026-10-01T10:00:00Z", Some("PENDING"));
    graphql(r#""q":"is:pr is:open review-requested:@me repo:acme/a repo:acme/b sort:updated""#)
        .respond_with(results(std::slice::from_ref(&pending)))
        .expect(1)
        .mount(&server)
        .await;
    graphql(r#""q":"is:pr is:open review-requested:@me repo:acme/a sort:updated""#)
        .respond_with(results(&[]))
        .expect(1)
        .mount(&server)
        .await;
    graphql(r#""q":"is:pr is:open org:acme sort:updated""#)
        .respond_with(results(&[pending]))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/graphql"))
        .and(body_string_contains("pr9: pullRequest(number: 9)"))
        .respond_with(ok_json(json!({ "data": { "repository": { "pr9": {
            "number": 9, "reviewDecision": "APPROVED",
            "commits": { "nodes": [{ "commit": { "statusCheckRollup": { "state": "SUCCESS" } } }] }
        } } } })))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &["acme"], Some(TOKEN));
    let request = |key: &str| {
        let review = ListAsk {
            repositories: vec![key.to_owned()],
            ..query(PullRequestScope::ReviewRequested)
        };
        UnitRequest::full(provider.list_units(&review).units[0].clone())
    };
    let acme = unit(&provider, &query(PullRequestScope::Visible), "owner:acme:open");

    provider.load_units(&[request("acme/a"), request("acme/b")]).await;
    provider.load_units(&[request("acme/a")]).await;
    answer(&provider, UnitRequest::full(acme)).await.expect("the slim search");
    let status = provider.row_statuses("acme/a", &[9]).await.expect("a status")[0].1.reported;
    assert_eq!(status, Some(CheckState::Passed), "asked again");
}

/// Restored (entry 23 of the second review): "Created by me" before the login is known asks
/// `author:@me`, across the host and inside a repository.
#[tokio::test]
async fn created_by_me_before_the_login_is_known_searches_author_me() {
    let server = MockServer::start().await;
    graphql(r#""q":"is:pr is:open author:@me sort:updated""#)
        .respond_with(results(&[node("acme/app", 5, "2026-10-01T10:00:00Z", None)]))
        .expect(1)
        .mount(&server)
        .await;
    graphql(r#""q":"is:pr is:open author:@me repo:contoso/app sort:updated""#)
        .respond_with(results(&[node("contoso/app", 6, "2026-10-01T10:00:00Z", None)]))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider_with_token(&server);
    let created = unit(&provider, &query(PullRequestScope::CreatedByMe), "mine:created:open");
    let rows = answer(&provider, UnitRequest::full(created)).await.expect("across the host");
    assert_eq!(numbers(&rows.rows), [5]);
    let role = PullRequestScope::CreatedByMe.name();
    let in_app = in_repository("contoso/app", PullRequestScope::CreatedByMe);
    let inside = unit(&provider, &in_app, &format!("repo:contoso/app:{role}:open"));
    let rows = answer(&provider, UnitRequest::full(inside)).await.expect("inside the repository");
    assert_eq!(numbers(&rows.rows), [6]);
}

/// Restored (entry 23 of the second review): a role search keeps its rows beside a node single
/// sign-on hid, says what hid it once, and maps a colleague's draft with its author.
#[tokio::test]
async fn a_role_search_keeps_its_rows_beside_an_sso_hidden_node() {
    let server = MockServer::start().await;
    let mut draft = node("acme/app", 31, "2026-10-01T10:00:00Z", None);
    draft["isDraft"] = json!(true);
    draft["author"] = json!({ "login": "colleague", "databaseId": 4 });
    graphql_as(CLI_TOKEN, super::INVOLVED)
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("x-github-sso", "partial-results; organizations=4242")
                .set_body_json(json!({
                    "data": { "search": { "pageInfo": { "hasNextPage": false, "endCursor": null },
                        "nodes": [draft, null] } },
                    "errors": [{ "type": "FORBIDDEN", "path": ["search", "nodes", 1],
                        "message": "Resource protected by organization SAML enforcement. You must grant your OAuth token access to this organization." }]
                })),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v3/organizations/4242"))
        .respond_with(ok_json(json!({ "login": "secure-corp", "id": 4242 })))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &[], Some(CLI_TOKEN));
    let involved = unit(&provider, &query(PullRequestScope::Visible), "mine:involved:open");

    let rows = answer(&provider, UnitRequest::full(involved)).await.expect("the rows");
    assert_eq!(numbers(&rows.rows), [31]);
    assert!(rows.rows[0].is_draft);
    assert_eq!(rows.rows[0].author.login.as_deref(), Some("colleague"));
    assert_eq!(rows.access.expect("what hid the null node").actions.len(), 1);
    let votes: Vec<ReviewVote> =
        rows.rows[0].reviewers.iter().map(|reviewer| reviewer.vote).collect();
    assert!(votes.is_empty(), "nobody was asked");
}
