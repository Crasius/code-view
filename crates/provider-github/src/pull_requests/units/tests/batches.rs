//! The grouped searches (repository roles and owners), the chosen owners and the login unit.

use review_core::listing::{Keep, ListAsk, Truncated, UnitKind, UnitRequest};
use review_core::{Provider, PullRequestScope, StateFilter};
use serde_json::{Value, json};
use wiremock::matchers::{body_string_contains, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::{
    TOKEN, answer, graphql, ids, invalid_search, mount_organization, mount_user, node, numbers,
    ok_json, provider, provider_with_token, query, results, unit,
};

/// The Favorites card of `repository` for `role`: one ask per starred repository.
fn favorite(repository: &str, role: PullRequestScope) -> ListAsk {
    ListAsk { repositories: vec![repository.to_owned()], ..query(role) }
}

/// Regression (entries 4 and 11 of the second review): "Review requested" in Favorites sent one
/// full-node search of 100 per starred repository. The units share a batch of ten; one load of
/// them is one search with every repository, a small first page, the rows split by repository.
#[tokio::test]
async fn review_requested_in_starred_repositories_shares_one_search() {
    let server = MockServer::start().await;
    let shared = r#""q":"is:pr is:open review-requested:@me repo:acme/app repo:acme/site repo:tools/cli sort:updated""#;
    graphql(shared)
        .and(body_string_contains(r#""first":20"#))
        .respond_with(results(&[
            node("acme/site", 8, "2026-10-02T10:00:00Z", None),
            node("ACME/App", 7, "2026-10-01T10:00:00Z", None),
        ]))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider_with_token(&server);
    let units: Vec<_> = ["acme/app", "acme/site", "tools/cli"]
        .iter()
        .map(|key| {
            let listed = provider.list_units(&favorite(key, PullRequestScope::ReviewRequested));
            assert_eq!(listed.units.len(), 1, "{:?}", ids(&listed.units));
            listed.units[0].clone()
        })
        .collect();
    assert!(units.iter().all(|unit| unit.batch == 10 && unit.kind == UnitKind::Repository));

    let answers =
        provider.load_units(&units.into_iter().map(UnitRequest::full).collect::<Vec<_>>()).await;
    let rows: Vec<Vec<u64>> = answers
        .iter()
        .map(|answer| numbers(&answer.outcome.as_ref().expect("an answer").rows))
        .collect();
    assert_eq!(rows, [vec![7], vec![8], vec![]], "each repository's own rows, in request order");
}

/// A repository the token cannot see fails the grouped search with a validation error: the same
/// load asks each repository alone, so only that one fails.
#[tokio::test]
async fn a_repository_the_token_cannot_see_fails_alone() {
    let server = MockServer::start().await;
    let review = |repositories: &str| {
        graphql(&format!(r#""q":"is:pr is:open review-requested:@me {repositories} sort:updated""#))
    };
    review("repo:acme/app repo:acme/gone")
        .respond_with(invalid_search())
        .expect(1)
        .mount(&server)
        .await;
    review("repo:acme/app")
        .respond_with(results(&[node("acme/app", 7, "2026-10-01T10:00:00Z", None)]))
        .expect(1)
        .mount(&server)
        .await;
    review("repo:acme/gone").respond_with(invalid_search()).expect(1).mount(&server).await;
    let provider = provider_with_token(&server);
    let request = |key: &str| {
        let listed = provider.list_units(&favorite(key, PullRequestScope::ReviewRequested));
        UnitRequest::full(listed.units[0].clone())
    };

    let answers = provider.load_units(&[request("acme/app"), request("acme/gone")]).await;
    assert_eq!(numbers(&answers[0].outcome.as_ref().expect("acme/app answers").rows), [7]);
    assert_eq!(answers[1].outcome.as_ref().expect_err("acme/gone fails").status(), Some(422));
}

/// Regression (the request bill of the second review): thirteen owners were thirteen to thirty-nine
/// searches two seconds apart. The owners the reach finds share a batch of ten, and one load of
/// them is one slim search with every owner's qualifier, the rows split by owner.
#[tokio::test]
async fn found_owners_share_one_slim_search() {
    let server = MockServer::start().await;
    mount_user(&server).await;
    Mock::given(method("GET"))
        .and(path("/api/v3/user/orgs"))
        .respond_with(ok_json(json!([{ "login": "acme" }, { "login": "tools" }])))
        .expect(1)
        .mount(&server)
        .await;
    graphql(r#""q":"is:pr is:open user:mona org:acme org:tools sort:updated""#)
        .and(body_string_contains("statusCheckRollup { state } }"))
        .respond_with(results(&[
            node("tools/cli", 3, "2026-10-03T10:00:00Z", None),
            node("mona/dotfiles", 2, "2026-10-02T10:00:00Z", None),
            node("acme/app", 1, "2026-10-01T10:00:00Z", None),
        ]))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &[], Some(TOKEN));
    let reach = unit(&provider, &query(PullRequestScope::Visible), "reach:open");
    let found = answer(&provider, UnitRequest::full(reach)).await.expect("the reach").found;
    assert!(found.iter().all(|owner| owner.batch == 10));

    let answers =
        provider.load_units(&found.into_iter().map(UnitRequest::full).collect::<Vec<_>>()).await;
    let rows: Vec<(&str, Vec<u64>)> = answers
        .iter()
        .map(|answer| (answer.unit.as_str(), numbers(&answer.outcome.as_ref().expect("rows").rows)))
        .collect();
    assert_eq!(
        rows,
        [("owner:mona:open", vec![2]), ("owner:acme:open", vec![1]), ("owner:tools:open", vec![3])]
    );
}

/// A batch of owners cut at its limit says so on each unit, with the unit's own rows and no total:
/// the host's count is the batch's, not the unit's.
#[tokio::test]
async fn an_owner_batch_cut_at_its_limit_says_truncated_on_each_unit() {
    let server = MockServer::start().await;
    mount_organization(&server, "acme").await;
    mount_organization(&server, "tools").await;
    let nodes: Vec<_> =
        (1..=100).map(|number| node("acme/app", number, "2026-10-01T10:00:00Z", None)).collect();
    graphql(r#""q":"is:pr is:merged org:acme org:tools sort:updated""#)
        .respond_with(ok_json(json!({ "data": { "search": { "issueCount": 400,
            "pageInfo": { "hasNextPage": true, "endCursor": "c" }, "nodes": nodes } } })))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &["acme", "tools"], Some(TOKEN));
    let merged = ListAsk { state: StateFilter::Merged, ..query(PullRequestScope::Visible) };
    let owners = ["owner:acme:merged", "owner:tools:merged"]
        .map(|id| UnitRequest::full(unit(&provider, &merged, id)));

    let answers = provider.load_units(&owners).await;
    let cut: Vec<_> =
        answers.iter().map(|answer| answer.outcome.as_ref().expect("rows").truncated).collect();
    assert_eq!(
        cut,
        [Some(Truncated { shown: 100, total: None }), Some(Truncated { shown: 0, total: None })]
    );
}

/// Regression (blocking finding 3 of the fix review): one chosen owner the host does not know
/// failed every role search of the connection. The owner is left out of the search, and its own
/// `owner:` unit says why.
#[tokio::test]
async fn a_chosen_owner_that_cannot_be_looked_up_leaves_the_role_search_to_the_others() {
    let server = MockServer::start().await;
    mount_organization(&server, "acme").await;
    Mock::given(method("GET"))
        .and(path("/api/v3/users/gone"))
        .respond_with(ResponseTemplate::new(404).set_body_json(json!({ "message": "Not Found" })))
        .expect(1)
        .mount(&server)
        .await;
    graphql(r#""q":"is:pr is:open involves:@me org:acme sort:updated""#)
        .respond_with(results(&[node("acme/app", 4, "2026-10-01T10:00:00Z", None)]))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &["acme", "gone"], Some(TOKEN));
    let all = query(PullRequestScope::Visible);
    let involved = unit(&provider, &all, "mine:involved:acme,gone:open");

    let rows = answer(&provider, UnitRequest::full(involved)).await.expect("acme's rows");
    assert_eq!(numbers(&rows.rows), [4]);
}

/// A narrowed role search the host refuses as a whole for one of its owners asks each owner alone
/// and merges what answered, the most recently updated first.
#[tokio::test]
async fn a_refused_role_search_asks_each_chosen_owner_alone() {
    let server = MockServer::start().await;
    mount_organization(&server, "acme").await;
    mount_organization(&server, "tools").await;
    mount_organization(&server, "hidden").await;
    let involved = |owners: &str| {
        graphql(&format!(r#""q":"is:pr is:open involves:@me {owners} sort:updated""#))
    };
    involved("org:acme org:tools org:hidden")
        .respond_with(invalid_search())
        .expect(1)
        .mount(&server)
        .await;
    involved("org:acme")
        .respond_with(results(&[node("acme/app", 1, "2026-10-01T10:00:00Z", None)]))
        .expect(1)
        .mount(&server)
        .await;
    involved("org:tools")
        .respond_with(results(&[node("tools/cli", 2, "2026-10-02T10:00:00Z", None)]))
        .expect(1)
        .mount(&server)
        .await;
    involved("org:hidden").respond_with(invalid_search()).expect(1).mount(&server).await;
    let provider = provider(&server, &["acme", "tools", "hidden"], Some(TOKEN));
    let unit =
        unit(&provider, &query(PullRequestScope::Visible), "mine:involved:acme,tools,hidden:open");

    let rows = answer(&provider, UnitRequest::full(unit)).await.expect("the owners that answered");
    assert_eq!(numbers(&rows.rows), [2, 1]);
    // Regression (review of prl-row-status round b2, point 7): the merge's statuses had no test.
    // Each row the owners' full searches brought keeps its status, once.
    let mut statuses: Vec<(&str, u64)> = rows
        .statuses
        .iter()
        .map(|status| (status.repository_key.as_str(), status.number))
        .collect();
    statuses.sort_unstable();
    assert_eq!(statuses, [("acme/app", 1), ("tools/cli", 2)], "each owner's statuses, once");
}

/// Regression (should-fix finding 2 of the fix review): a repository the token cannot see cost a
/// refused grouped search and one search per repository on every load. The refused one is kept
/// out of the group: the next load is one grouped search, and its refusal, also when asked alone,
/// is answered from memory until our wait passed; then it is asked alone once.
#[tokio::test]
async fn a_refused_repository_is_kept_out_of_its_batch() {
    let server = MockServer::start().await;
    let review = |repositories: &str| {
        graphql(&format!(r#""q":"is:pr is:open review-requested:@me {repositories} sort:updated""#))
    };
    review("repo:acme/app repo:acme/site repo:acme/gone")
        .respond_with(invalid_search())
        .expect(1)
        .mount(&server)
        .await;
    review("repo:acme/app repo:acme/site")
        .respond_with(results(&[node("acme/site", 8, "2026-10-02T10:00:00Z", None)]))
        .expect(1)
        .mount(&server)
        .await;
    for key in ["acme/app", "acme/site"] {
        review(&format!("repo:{key}")).respond_with(results(&[])).expect(1).mount(&server).await;
    }
    review("repo:acme/gone").respond_with(invalid_search()).expect(2).mount(&server).await;
    let provider = provider_with_token(&server);
    let request = |key: &str| {
        let listed = provider.list_units(&favorite(key, PullRequestScope::ReviewRequested));
        UnitRequest::full(listed.units[0].clone())
    };
    let batch = [request("acme/app"), request("acme/site"), request("acme/gone")];

    for load in 0..2 {
        let answers = provider.load_units(&batch).await;
        assert!(answers[0].outcome.is_ok() && answers[1].outcome.is_ok(), "load {load}");
        assert_eq!(answers[2].outcome.as_ref().expect_err("gone").status(), Some(422));
    }
    let again = provider.load_units(&batch[2..]).await;
    assert_eq!(again[0].outcome.as_ref().expect_err("from memory").status(), Some(422));
    provider.client.age_refusals();
    let after = provider.load_units(&batch[2..]).await;
    assert_eq!(after[0].outcome.as_ref().expect_err("asked alone once").status(), Some(422));
}

/// Regression (should-fix finding 3 of the fix review): rows no unit of a grouped search owns
/// (`acme/old` was renamed to `acme/new`, and its search answers the new name) were dropped. The
/// batch asks each repository alone, where every row is the unit's own, and keeps the renamed one
/// alone from then on.
#[tokio::test]
async fn a_renamed_repository_keeps_its_rows() {
    let server = MockServer::start().await;
    let review = |repositories: &str| {
        graphql(&format!(r#""q":"is:pr is:open review-requested:@me {repositories} sort:updated""#))
    };
    let renamed = node("acme/new", 3, "2026-10-01T10:00:00Z", None);
    review("repo:acme/old repo:acme/site")
        .respond_with(results(std::slice::from_ref(&renamed)))
        .expect(1)
        .mount(&server)
        .await;
    review("repo:acme/old").respond_with(results(&[renamed])).expect(2).mount(&server).await;
    review("repo:acme/site").respond_with(results(&[])).expect(2).mount(&server).await;
    let provider = provider_with_token(&server);
    let request = |key: &str| {
        let listed = provider.list_units(&favorite(key, PullRequestScope::ReviewRequested));
        UnitRequest::full(listed.units[0].clone())
    };
    let batch = [request("acme/old"), request("acme/site")];

    for load in 0..2 {
        let answers = provider.load_units(&batch).await;
        let rows: Vec<Vec<u64>> = answers
            .iter()
            .map(|answer| numbers(&answer.outcome.as_ref().expect("rows").rows))
            .collect();
        assert_eq!(rows, [vec![3], vec![]], "load {load}");
    }
}

/// Regression (entry 18 of the second review): on a connection that chose owners, the role lists
/// and "All" listed pull requests outside them. Their searches carry the owners' qualifiers, and
/// the unit ids name the owners.
#[tokio::test]
async fn a_connection_with_chosen_owners_lists_nothing_outside_them() {
    let server = MockServer::start().await;
    // The three role units look the owner's kind up side by side and share one lookup (should-fix
    // finding 7 of the fix review: each asked on its own).
    Mock::given(method("GET"))
        .and(path("/api/v3/users/contoso"))
        .respond_with(ok_json(json!({ "login": "contoso", "type": "Organization" })))
        .expect(1)
        .mount(&server)
        .await;
    for role in ["involves:@me", "review-requested:@me", "author:@me"] {
        graphql(&format!(r#""q":"is:pr is:open {role} org:contoso sort:updated""#))
            .respond_with(results(&[node("contoso/app", 4, "2026-10-01T10:00:00Z", None)]))
            .expect(1)
            .mount(&server)
            .await;
    }
    graphql("sort:updated")
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .with_priority(9)
        .mount(&server)
        .await;
    let provider = provider(&server, &["contoso"], Some(TOKEN));
    let all = provider.list_units(&query(PullRequestScope::Visible));
    assert_eq!(
        ids(&all.units),
        [
            "mine:involved:contoso:open",
            "mine:review:contoso:open",
            "reach:open",
            "owner:contoso:open"
        ]
    );
    let created = provider.list_units(&query(PullRequestScope::CreatedByMe));
    assert_eq!(ids(&created.units), ["mine:created:contoso:open", "login"]);
    let review = provider.list_units(&query(PullRequestScope::ReviewRequested));
    assert_eq!(ids(&review.units), ["mine:review:contoso:open"]);

    let roles = [&all.units[0], &created.units[0], &review.units[0]];
    let requests: Vec<UnitRequest> = roles.into_iter().cloned().map(UnitRequest::full).collect();
    for answer in provider.load_units(&requests).await {
        assert_eq!(numbers(&answer.outcome.expect("rows").rows), [4]);
    }
}

/// Points 1 to 4 of the login lane: the overview's "Created by me" in state Open while the login
/// is unknown names the `login` unit beside its search; that unit asks `GET /user` once and
/// answers no rows. The next list is the shared one (`mine:involved` kept by author), and no later
/// load asks `GET /user`.
#[tokio::test]
async fn a_created_by_me_list_learns_the_login_once() {
    let server = MockServer::start().await;
    mount_user(&server).await;
    graphql(r#""q":"is:pr is:open author:@me sort:updated""#)
        .respond_with(results(&[node("acme/app", 5, "2026-10-01T10:00:00Z", None)]))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider_with_token(&server);
    let mine = query(PullRequestScope::CreatedByMe);
    let before = provider.list_units(&mine);
    assert_eq!(ids(&before.units), ["mine:created:open", "login"]);
    assert_eq!(before.units[1].kind, UnitKind::Reach);

    let requests: Vec<UnitRequest> = before.units.into_iter().map(UnitRequest::full).collect();
    let answers = provider.load_units(&requests).await;
    assert_eq!(numbers(&answers[0].outcome.as_ref().expect("the search").rows), [5]);
    assert_eq!(answers[1].outcome.as_ref().expect("the login").rows, []);
    let after = provider.list_units(&mine);
    assert_eq!(ids(&after.units), ["mine:involved:open"]);
    assert_eq!(after.keep, Keep::AuthoredBy("mona".to_owned()));
    let again = provider.load_units(&requests[1..]).await;
    assert!(again[0].outcome.is_ok(), "answered from memory");
}

/// A login unit that fails leaves the other units' rows, and the list's next load asks it again.
#[tokio::test]
async fn a_failing_login_unit_fails_alone() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v3/user"))
        .respond_with(ResponseTemplate::new(500))
        .expect(2)
        .mount(&server)
        .await;
    graphql(r#""q":"is:pr is:open author:@me sort:updated""#)
        .respond_with(results(&[node("acme/app", 5, "2026-10-01T10:00:00Z", None)]))
        .expect(2)
        .mount(&server)
        .await;
    let provider = provider_with_token(&server);
    let created = provider.list_units(&query(PullRequestScope::CreatedByMe));
    let requests: Vec<UnitRequest> = created.units.into_iter().map(UnitRequest::full).collect();

    for _ in 0..2 {
        let answers = provider.load_units(&requests).await;
        assert_eq!(numbers(&answers[0].outcome.as_ref().expect("mine:created").rows), [5]);
        assert_eq!(answers[1].outcome.as_ref().expect_err("login").status(), Some(500));
    }
}

/// Point 4 of the login lane: the current user's lookup remembers the login, so the lists that
/// need it are the shared ones without a login unit.
#[tokio::test]
async fn the_current_user_remembers_the_login() {
    let server = MockServer::start().await;
    mount_user(&server).await;
    let provider = provider_with_token(&server);

    let user = provider.current_user().await.expect("the user");
    assert_eq!(user.login.as_deref(), Some("mona"));
    let created = provider.list_units(&query(PullRequestScope::CreatedByMe));
    assert_eq!(ids(&created.units), ["mine:involved:open"]);
    assert_eq!(created.keep, Keep::AuthoredBy("mona".to_owned()));
}

/// The reach's `GET /user` also answers the current user (the repository page's person filter
/// asks it for "Me"): asking afterwards sends nothing, and the whole user comes back.
#[tokio::test]
async fn the_current_user_after_the_reach_sends_nothing() {
    let server = MockServer::start().await;
    super::mount_reach(&server, ok_json(json!([]))).await;
    let provider = provider_with_token(&server);
    let all = query(PullRequestScope::Visible);
    answer(&provider, UnitRequest::full(unit(&provider, &all, "reach:open"))).await.expect("reach");

    let user = provider.current_user().await.expect("the user");
    assert_eq!((user.id.as_str(), user.login.as_deref()), ("1", Some("mona")));
    let requests = server.received_requests().await.expect("recorded");
    let users = requests.iter().filter(|request| request.url.path() == "/api/v3/user").count();
    assert_eq!(users, 1, "the reach's alone");
}

/// The states in which a unit lists only its newest rows.
const SETTLED: [StateFilter; 3] = [StateFilter::Merged, StateFilter::Closed, StateFilter::All];

/// Regression (the release check of 0.1.12): in every state but Open the overview's "Created by
/// me" kept the login's rows of `mine:involved`, whose unit lists only the newest 100 rows of
/// everyone's. It asks the host's author search there, with and without the login, narrowed to the
/// chosen owners where the connection chose some: a final plan that awaits nothing.
#[tokio::test]
async fn created_by_me_outside_open_asks_the_author_search() {
    for owners in [&[][..], &["acme"][..]] {
        let server = MockServer::start().await;
        mount_user(&server).await;
        let provider = provider(&server, owners, Some(TOKEN));
        let narrowed =
            if owners.is_empty() { String::new() } else { format!("{}:", owners.join(",")) };
        for is_known in [false, true] {
            if is_known {
                provider.current_user().await.expect("the user");
            }
            for state in SETTLED {
                let listed =
                    provider.list_units(&ListAsk { state, ..query(PullRequestScope::CreatedByMe) });
                let id = format!("mine:created:{narrowed}{}", state.name());
                let case = format!("{owners:?}, login known: {is_known}, {state:?}");
                assert_eq!(ids(&listed.units), [id.as_str()], "{case}");
                assert_eq!(listed.keep, Keep::All, "{case}");
                assert!(listed.awaits.is_empty() && listed.is_final(), "{case}");
            }
        }
    }
}

/// Regression (the release check of 0.1.12): once the login was known, "Created by me" in a
/// repository, the overview's repository filter and Favorites kept the login's rows of the
/// repository's one REST page of 100, the most recently updated of everyone's. Each repository is
/// its author search in every state, with and without the login: a final plan with no `login`.
#[tokio::test]
async fn created_by_me_in_repositories_searches_them_in_every_state() {
    let server = MockServer::start().await;
    mount_user(&server).await;
    let provider = provider_with_token(&server);
    let role = PullRequestScope::CreatedByMe.name();
    let starred = vec!["acme/app".to_owned(), "acme/site".to_owned()];
    for is_known in [false, true] {
        if is_known {
            provider.current_user().await.expect("the user");
        }
        for state in [StateFilter::Open, StateFilter::Merged, StateFilter::Closed] {
            let page = ListAsk {
                state,
                ..super::in_repository("acme/app", PullRequestScope::CreatedByMe)
            };
            let favorites = ListAsk {
                state,
                repositories: starred.clone(),
                ..query(PullRequestScope::CreatedByMe)
            };
            for ask in [page, favorites] {
                let listed = provider.list_units(&ask);
                let expected: Vec<String> = ask
                    .repositories
                    .iter()
                    .map(|key| format!("repo:{key}:{role}:{}", state.name()))
                    .collect();
                let case = format!("{:?}, login known: {is_known}, {state:?}", ask.repositories);
                assert_eq!(ids(&listed.units), expected, "{case}");
                assert_eq!(listed.keep, Keep::All, "{case}");
                assert!(listed.awaits.is_empty() && listed.is_final(), "{case}");
            }
        }
    }
}

/// Without a token search is closed: "Created by me" plans as before in every state, the
/// overview's one unit that fails with the search's refusal, and each repository's REST list
/// with the role not applied.
#[test]
fn without_a_token_created_by_me_plans_as_before() {
    let provider = super::offline(None, &[]);
    for state in [StateFilter::Open, StateFilter::Merged, StateFilter::Closed] {
        let overview =
            provider.list_units(&ListAsk { state, ..query(PullRequestScope::CreatedByMe) });
        let involved = format!("mine:involved:{}", state.name());
        assert_eq!(ids(&overview.units), [involved.as_str()], "{state:?}");
        assert_eq!(overview.keep, Keep::All, "{state:?}");
        let favorites = ListAsk {
            state,
            repositories: vec!["acme/app".to_owned(), "acme/site".to_owned()],
            ..query(PullRequestScope::CreatedByMe)
        };
        let listed = provider.list_units(&favorites);
        let expected = ["acme/app", "acme/site"].map(|key| format!("repo:{key}:{}", state.name()));
        assert_eq!(ids(&listed.units), expected, "{state:?}");
        assert_eq!(listed.keep, Keep::All, "{state:?}");
        assert!(listed.is_final(), "{state:?}");
    }
}

/// Regression (the release check of 0.1.12): the user is involved in more than 100 merged pull
/// requests of others, all updated after their own merged pull request #7. "Created by me" in
/// Merged kept the login's rows of `mine:involved`, which lists the newest 100, so #7 never showed.
/// It asks `author:@me`, and #7 shows.
#[tokio::test]
async fn an_own_merged_pull_request_behind_a_hundred_newer_ones_of_others_shows() {
    let server = MockServer::start().await;
    mount_user(&server).await;
    let merged = |number: u64, updated: &str, author: Value| {
        let mut row = node("acme/app", number, "2026-09-01T10:00:00Z", None);
        row["state"] = json!("MERGED");
        row["updatedAt"] = json!(updated);
        row["author"] = author;
        row
    };
    let colleague = json!({ "login": "colleague", "databaseId": 4 });
    let others: Vec<Value> = (101..=200)
        .map(|number| merged(number, "2026-11-01T10:00:00Z", colleague.clone()))
        .collect();
    graphql(r#""q":"is:pr is:merged involves:@me sort:updated""#)
        .respond_with(super::page_of(&others, true))
        .mount(&server)
        .await;
    let own = merged(7, "2026-10-01T10:00:00Z", json!({ "login": "mona", "databaseId": 1 }));
    graphql(r#""q":"is:pr is:merged author:@me sort:updated""#)
        .respond_with(results(&[own]))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider_with_token(&server);
    provider.current_user().await.expect("the user");
    let ask = ListAsk { state: StateFilter::Merged, ..query(PullRequestScope::CreatedByMe) };

    let listed = provider.list_units(&ask);
    let requests: Vec<UnitRequest> = listed.units.iter().cloned().map(UnitRequest::full).collect();
    let answers = provider.load_units(&requests).await;
    let shown: Vec<u64> = answers
        .iter()
        .flat_map(|answer| answer.outcome.as_ref().expect("rows").rows.iter())
        .filter(|row| listed.keep.keeps(row))
        .map(|row| row.number)
        .collect();
    assert_eq!(shown, [7], "the user's own merged pull request");
    let requests = server.received_requests().await.expect("recorded");
    let searched: Vec<String> = requests
        .iter()
        .filter_map(|request| request.body_json::<Value>().ok())
        .filter_map(|body| body["variables"]["q"].as_str().map(str::to_owned))
        .collect();
    assert!(searched.iter().any(|q| q.contains("author:@me")), "the author search: {searched:?}");
}

/// How many `GET /user` `server` received.
async fn user_reads(server: &MockServer) -> usize {
    let requests = server.received_requests().await.expect("recorded");
    requests.iter().filter(|request| request.url.path() == "/api/v3/user").count()
}

/// Regression (review of prl-units-tidy, entry 6): the reach read `GET /user` again although the
/// client remembered the user from the current user's read. Its first lookup takes the remembered
/// login: one read in all.
#[tokio::test]
async fn the_reach_after_the_current_user_sends_no_second_read() {
    let server = MockServer::start().await;
    super::mount_reach(&server, ok_json(json!([]))).await;
    let provider = provider_with_token(&server);
    provider.current_user().await.expect("the user");

    let all = query(PullRequestScope::Visible);
    answer(&provider, UnitRequest::full(unit(&provider, &all, "reach:open"))).await.expect("reach");
    assert_eq!(user_reads(&server).await, 1, "the current user's alone");
}

/// The same after the `login` unit of a "Created by me" list: one read of the user in all.
#[tokio::test]
async fn the_reach_after_the_login_unit_sends_no_second_read() {
    let server = MockServer::start().await;
    super::mount_reach(&server, ok_json(json!([]))).await;
    let provider = provider_with_token(&server);
    let created = query(PullRequestScope::CreatedByMe);
    answer(&provider, UnitRequest::full(unit(&provider, &created, "login"))).await.expect("login");

    let all = query(PullRequestScope::Visible);
    answer(&provider, UnitRequest::full(unit(&provider, &all, "reach:open"))).await.expect("reach");
    assert_eq!(user_reads(&server).await, 1, "the login unit's alone");
}
