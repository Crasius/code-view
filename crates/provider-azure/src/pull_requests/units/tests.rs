//! The recipes of the module doc, without a request.

use review_core::listing::{Keep, ListAsk, Listed, Rank, ReviewerReport, UnitId, UnitKind};
use review_core::{Connection, ProviderKind, PullRequestScope, ReviewVote, StateFilter};

use super::{Spec, list};
use crate::client::Client;
use crate::dto::pull_request::PullRequest;

fn client(token: Option<&str>) -> Client {
    let connection = Connection {
        id: "c".to_owned(),
        name: "c".to_owned(),
        kind: ProviderKind::AzureDevOps,
        base_url: "https://dev.azure.com".to_owned(),
        organizations: vec!["north".to_owned(), "south".to_owned()],
        token: token.map(str::to_owned),
        password: None,
    };
    Client::new(connection, reqwest::Client::new())
}

fn ask(scope: PullRequestScope, state: StateFilter) -> ListAsk {
    ListAsk { scope, state, repository: None, repositories: Vec::new(), reviewed_by: None }
}

/// Each unit as `id rank kind`, and the keep rule.
fn shown(listed: &Listed) -> (Vec<String>, &Keep) {
    let units = listed
        .units
        .iter()
        .map(|unit| format!("{} {:?} {:?}", unit.id, unit.rank, unit.kind))
        .collect();
    (units, &listed.keep)
}

/// Every row of the recipe table: exact ids, ranks, kinds, and every list keeps all rows.
#[test]
fn the_recipes_follow_the_ask() {
    let signed_in = client(Some("pat"));
    let all = list(&signed_in, &ask(PullRequestScope::Visible, StateFilter::Open));
    assert_eq!(
        shown(&all),
        (
            vec![
                "org:north:created:open Mine Role".to_owned(),
                "org:north:review:open Mine Role".to_owned(),
                "org:north:all:open Mine Owner".to_owned(),
                "org:south:created:open Mine Role".to_owned(),
                "org:south:review:open Mine Role".to_owned(),
                "org:south:all:open Mine Owner".to_owned(),
            ],
            &Keep::All
        )
    );
    let merged = list(&signed_in, &ask(PullRequestScope::Visible, StateFilter::Merged));
    assert_eq!(
        shown(&merged).0[..3],
        [
            "org:north:created:merged Mine Role",
            "org:north:review:merged Mine Role",
            "org:north:all:merged Mine Owner",
        ]
    );
    // A role in Open names exactly the role units "All" names beside the page: the switch sends
    // nothing while they are fresh.
    let created = list(&signed_in, &ask(PullRequestScope::CreatedByMe, StateFilter::Open));
    assert_eq!(
        shown(&created),
        (
            vec![
                "org:north:created:open Mine Role".to_owned(),
                "org:south:created:open Mine Role".to_owned()
            ],
            &Keep::All
        )
    );
    let review = list(&signed_in, &ask(PullRequestScope::ReviewRequested, StateFilter::All));
    assert_eq!(
        shown(&review),
        (
            vec![
                "org:north:review:all Mine Role".to_owned(),
                "org:south:review:all Mine Role".to_owned()
            ],
            &Keep::All
        )
    );
    let repository = |scope| ListAsk {
        repository: Some("north/Web/site".to_owned()),
        ..ask(scope, StateFilter::Open)
    };
    let page = list(&signed_in, &repository(PullRequestScope::Repository));
    let id = "repo:north/Web/site:repository:open Favorite Repository";
    assert_eq!(shown(&page), (vec![id.to_owned()], &Keep::All));
    let starred = ListAsk {
        repositories: vec!["north/Web/site".to_owned()],
        ..ask(PullRequestScope::CreatedByMe, StateFilter::Open)
    };
    let id = "repo:north/Web/site:created:open Favorite Repository";
    assert_eq!(shown(&list(&signed_in, &starred)), (vec![id.to_owned()], &Keep::All));
    let nothing = ListAsk { repository: None, ..repository(PullRequestScope::Repository) };
    assert!(list(&signed_in, &nothing).units.is_empty(), "a repository list without one");
    // A repository beside a visible list leaves the organization units named.
    let beside = list(&signed_in, &repository(PullRequestScope::Visible));
    assert_eq!(beside.units.len(), 6);

    let anonymous = client(None);
    let all = list(&anonymous, &ask(PullRequestScope::Visible, StateFilter::Open));
    assert_eq!(
        shown(&all).0,
        ["org:north:all:open Mine Owner", "org:south:all:open Mine Owner"],
        "without a token All asks no role"
    );
}

const STATES: [StateFilter; 4] =
    [StateFilter::Open, StateFilter::Merged, StateFilter::Closed, StateFilter::All];

/// Regression (one description per unit id): the repository page planned its repository's unit
/// `Named` and a star planned the same id `Favorite`, so the two recipes rewrote each other's
/// record. Both plan it alike, field by field, with a token and without.
#[test]
fn the_page_and_a_star_plan_one_repository_unit_alike() {
    for client in [client(Some("pat")), client(None)] {
        for state in STATES {
            let page = ListAsk {
                repository: Some("north/Web/site".to_owned()),
                ..ask(PullRequestScope::Repository, state)
            };
            let star = ListAsk {
                repositories: vec!["north/Web/site".to_owned()],
                ..ask(PullRequestScope::Visible, state)
            };
            let (page, star) = (list(&client, &page), list(&client, &star));
            let ([page_unit], [star_unit]) = (page.units.as_slice(), star.units.as_slice()) else {
                panic!("one unit each: {page:?} {star:?}");
            };
            assert_eq!(page_unit, star_unit, "{state:?}");
            assert_eq!(page.keep, star.keep);
        }
    }
}

/// No ask plans `Named`: it comes from the store alone, for the unit of a repository a shown lease
/// names. Every ask kind of the recipe table in each state.
#[test]
fn no_ask_plans_a_named_unit() {
    use PullRequestScope::{CreatedByMe, Repository, ReviewRequested, Visible};
    for client in [client(Some("pat")), client(None)] {
        for state in STATES {
            let page =
                ListAsk { repository: Some("north/Web/site".to_owned()), ..ask(Repository, state) };
            let mut asks = vec![page];
            for role in [Visible, CreatedByMe, ReviewRequested] {
                asks.push(ask(role, state));
                let starred = vec!["north/Web/site".to_owned(), "north/Web/app".to_owned()];
                asks.push(ListAsk { repositories: starred, ..ask(role, state) });
            }
            for ask in asks {
                for unit in list(&client, &ask).units {
                    assert_ne!(unit.rank, Rank::Named, "{} of {ask:?}", unit.id);
                }
            }
        }
    }
}

/// Regression (C7, C14): a starred repository under a role named two units, its listing and its
/// role unit, decided once when its card was built. Now it is one unit, the host's answer by role.
#[test]
fn a_starred_repository_under_a_role_names_one_unit() {
    let repositories: Vec<String> =
        (1..=25).map(|index| format!("north/Web/repo-{index}")).collect();
    let favorites =
        ListAsk { repositories, ..ask(PullRequestScope::CreatedByMe, StateFilter::Open) };
    let listed = list(&client(Some("pat")), &favorites);
    assert_eq!(listed.units.len(), 25);
    assert!(listed.units.iter().all(|unit| unit.rank == Rank::Favorite
        && unit.kind == UnitKind::Repository
        && unit.id.as_str().ends_with(":created:open")));
    assert_eq!(listed.units[0].repository.as_deref(), Some("north/Web/repo-1"));
    assert_eq!(listed.keep, Keep::All);
}

#[test]
fn unit_ids_name_their_listing() {
    for id in [
        "org:north:all:open",
        "org:north:deep:open",
        "org:north:created:merged",
        "org:north:review:all",
        "project:north/Web:all:open",
        "project:north/Web:created:closed",
        "repo:north/Web/site:repository:open",
        "repo:north/Web/site:review:open",
    ] {
        let spec = Spec::parse(&UnitId::new(id)).unwrap_or_else(|| panic!("{id} parses"));
        assert_eq!(spec.id().as_str(), id);
    }
    for foreign in [
        "org:north:deep:merged",
        "org:north:repository:open",
        "project:north:all:open",
        "repo:north/Web:repository:open",
        "repo:north/Web/site:all:open",
        "projects:north:open",
        "org::all:open",
    ] {
        assert_eq!(Spec::parse(&UnitId::new(foreign)), None, "{foreign}");
    }
}

/// What every kind of unit says its rows report is what the listing's mapping fills: a row the
/// host lists with an approving and an asked reviewer names both with their votes, names its
/// author by the display name, and carries no checks and no line counts. Every kind maps its rows
/// with this one function (`walk::read`), so one pull request is one row whichever kind lists it:
/// the kinds report alike.
#[test]
fn each_unit_says_what_its_rows_report() {
    let listed = serde_json::json!({
        "pullRequestId": 7, "status": "active", "creationDate": "2026-10-16T01:53:46Z",
        "title": "Change", "repository": { "name": "site", "project": { "name": "Web" } },
        "createdBy": { "id": "ann-id", "displayName": "Ann Lee", "uniqueName": "ann@example.com" },
        "reviewers": [
            { "id": "ann", "displayName": "Ann", "vote": 10 },
            { "id": "cy", "displayName": "Cy", "vote": 0 }
        ]
    });
    let dto: PullRequest = serde_json::from_value(listed).expect("a row");
    let row = dto.to_summary("north", |_, _| String::new());
    let votes: Vec<ReviewVote> = row.reviewers.iter().map(|reviewer| reviewer.vote).collect();
    assert_eq!(votes, [ReviewVote::Approved, ReviewVote::None]);
    assert_eq!(row.author.display_name, "Ann Lee", "the author by name");
    let mut claims = Vec::new();
    // The host's reviewers field lists every reviewer with their vote.
    for (id, expected) in [
        ("org:north:all:open", ReviewerReport::WithVotes),
        ("org:north:deep:open", ReviewerReport::WithVotes),
        ("org:north:review:open", ReviewerReport::WithVotes),
        ("project:north/Web:all:open", ReviewerReport::WithVotes),
        ("repo:north/Web/site:repository:open", ReviewerReport::WithVotes),
        ("repo:north/Web/site:created:open", ReviewerReport::WithVotes),
    ] {
        let spec = Spec::parse(&UnitId::new(id)).unwrap_or_else(|| panic!("{id} parses"));
        let reports = spec.unit(Rank::Mine).reports;
        assert_eq!(row.checks.is_some(), reports.checks, "{id}");
        assert_eq!(row.diff_stat.lines.is_some(), reports.line_counts, "{id}");
        assert_eq!(reports.reviewers, expected, "{id}");
        assert!(reports.author_name, "{id}: the author by name");
        claims.push(reports);
    }
    claims.dedup();
    assert_eq!(claims.len(), 1, "one mapping, one report: {claims:?}");
}
