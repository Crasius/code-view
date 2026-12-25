//! Azure DevOps lists as units on the scripted host (`hosts::azure`): self-tests of the host's
//! features (its routes and search criteria, a failure rule, a hold, a limit answer), and the
//! whole app on the organization route, a role as the host's answer by identity id, and behind a
//! 404 of that route the per-project units.

use std::sync::Arc;
use std::time::Duration;

use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use reqwest::RequestBuilder;
use reqwest::header::HeaderMap;
use review_core::{PullRequestScope, PullRequestState, StateFilter, WallTime};
use review_store::{AppPaths, AppSettings};
use serde_json::Value;
use tokio::runtime::Runtime;

use super::super::walkthrough::{
    app_with, has, hover_until, pick_role, pump, pump_in_flight, saved_paths, set_minimized,
    wait_idle, wait_until, wait_until_saved, wait_until_unsettled,
};
use super::super::{ReviewApp, startup};
use super::hosts::azure::{
    ORGANIZATION, ORGANIZATION_LISTING, identity, project_listing, repository_listing,
};
use super::hosts::{AzureListHost, LimitAnswer, START, World};
use cv_runtime::lists::{ListKey, ListView};
use cv_testkit::ScratchDir;

/// The connection id the walkthroughs save, and its name.
const CONNECTION: &str = "azure";
const NAME: &str = "Scripted Azure DevOps";

/// A loopback client of the host on a runtime of its own, whose one worker lets a request run
/// while the test waits for something else.
struct Client {
    runtime: Runtime,
    http: reqwest::Client,
    origin: String,
}

/// An answer's status, its headers and its body.
struct Answer {
    status: u16,
    headers: HeaderMap,
    body: Value,
}

impl Answer {
    /// The header `name`'s value, empty without one.
    fn header(&self, name: &str) -> &str {
        self.headers.get(name).and_then(|value| value.to_str().ok()).unwrap_or_default()
    }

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
    let (status, headers) = (response.status().as_u16(), response.headers().clone());
    let bytes = response.bytes().await.expect("the answer's body");
    Answer { status, headers, body: serde_json::from_slice(&bytes).unwrap_or(Value::Null) }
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
    // Azure DevOps blocks with 429, `Retry-After` in seconds and its `X-RateLimit-*` headers
    // (documented: rate limits).
    let limit = LimitAnswer::AzureDevOps { retry_after: Duration::from_secs(30) };
    host.script().limit(&project_listing("org-01"), limit, 1);
    let limited = client.get(&project_listing("org-01"));
    assert_eq!((limited.status, limited.header("Retry-After")), (429, "30"));
    let quota = ["X-RateLimit-Resource", "X-RateLimit-Limit", "X-RateLimit-Remaining"];
    assert_eq!(quota.map(|name| limited.header(name)), ["Core", "200", "0"]);
    let reset: u64 = limited.header("X-RateLimit-Reset").parse().expect("Unix seconds");
    let soonest = review_core::clock::unix_seconds_ahead(Duration::from_secs(25));
    assert!(reset >= soonest, "reset in 30 s: {reset}");
    let message = limited.body["message"].as_str().unwrap_or_default();
    assert!(message.starts_with("TF400733: "), "Azure DevOps' message: {message}");
    assert_eq!(client.get(&project_listing("org-01")).status, 200, "one answer only");
}

/// One row as the self-test filters it: author, reviewers asked, state and repository.
struct Facts<'a> {
    author: &'a str,
    requested: &'a [String],
    state: PullRequestState,
    repository: &'a str,
}

/// The numbers `keep` keeps of the world's listed rows (given "me"), newest created first.
fn expected(host: &AzureListHost, keep: impl Fn(&Facts<'_>, &str) -> bool) -> Vec<u64> {
    host.script().read(|world| {
        let mut rows: Vec<_> = world
            .listed()
            .into_iter()
            .filter(|row| {
                let facts = Facts {
                    author: row.author(),
                    requested: &row.requested,
                    state: row.summary.state,
                    repository: &row.summary.repository_key,
                };
                keep(&facts, &world.me)
            })
            .collect();
        rows.sort_by_key(|row| std::cmp::Reverse((row.summary.created_at, row.summary.number)));
        rows.iter().map(|row| row.summary.number).collect()
    })
}

/// Regression (C16): the host's own features had no self-test. `connectionData` names "me" by id
/// and account; the organization route answers by `creatorId` and `reviewerId` exactly the
/// rows of "me", pages by `$top` and `$skip`, keeps each state; a repository's route lists only
/// that repository and answers 404 for a gone one; the switch answers the organization route 404.
#[test]
fn the_azure_host_follows_its_search_criteria() {
    let host = AzureListHost::start(World::generated(1, 2, 8));
    let client = Client::to(host.uri());
    let me = host.script().read(|world| world.me.clone());
    let data = client.get(&format!("/{ORGANIZATION}/_apis/connectionData"));
    assert_eq!(data.body["authenticatedUser"]["id"], identity(&me).as_str());
    assert_eq!(data.body["authenticatedUser"]["properties"]["Account"]["$value"], me.as_str());

    let open = |row: &Facts<'_>| row.state == PullRequestState::Open;
    let list = |query: &str| client.get(&format!("{ORGANIZATION_LISTING}?{query}")).numbers();
    let created = list(&format!("searchCriteria.creatorId={}", identity(&me)));
    assert_eq!(created, expected(&host, |row, me| open(row) && row.author == me));
    assert!(!created.is_empty(), "me wrote rows");
    let review = list(&format!("searchCriteria.reviewerId={}", identity(&me)));
    let asks_me = |row: &Facts<'_>, me: &str| row.requested.iter().any(|login| login == me);
    assert_eq!(review, expected(&host, |row, me| open(row) && asks_me(row, me)));
    let newest = expected(&host, |row, _| open(row));
    assert_eq!(list("$top=1&$skip=1"), newest[1..2]);

    let (merged, closed) = host.script().change(|world| {
        let rows: Vec<(String, u64)> = world
            .rows
            .iter()
            .take(2)
            .map(|row| (row.summary.repository_key.clone(), row.summary.number))
            .collect();
        world.merge(&rows[0].0, rows[0].1);
        world.close(&rows[1].0, rows[1].1);
        (rows[0].1, rows[1].1)
    });
    assert_eq!(list("searchCriteria.status=completed"), [merged]);
    assert_eq!(list("searchCriteria.status=abandoned"), [closed]);
    assert_eq!(list("searchCriteria.status=all").len(), 16, "every state");

    let repository = host.script().read(|world| world.repositories[1].clone());
    let in_repository = client.get(&repository_listing(&repository)).numbers();
    let only_there = |row: &Facts<'_>, _: &str| open(row) && row.repository == repository;
    assert_eq!(in_repository, expected(&host, only_there));
    host.script().change(|world| world.gone.insert(repository.clone()));
    assert_eq!(client.get(&repository_listing(&repository)).status, 404, "a gone repository");

    assert_eq!(client.get(ORGANIZATION_LISTING).status, 200);
    host.without_organization_list();
    assert_eq!(client.get(ORGANIZATION_LISTING).status, 404, "the switch");
    assert_eq!(client.get(&project_listing("org-01")).status, 200, "projects still list");
}

/// The overview's list of `scope` in Open as the store shows it now.
fn view(harness: &Harness<'_, ReviewApp>, scope: PullRequestScope) -> Option<Arc<ListView>> {
    let lists = &harness.state().services.lists;
    let key = ListKey {
        connection: lists.stamp(CONNECTION)?,
        scope,
        state: StateFilter::Open,
        repository: None,
    };
    lists.view_kept(&key)
}

fn row_count(harness: &Harness<'_, ReviewApp>, scope: PullRequestScope) -> usize {
    view(harness, scope).map_or(0, |view| view.rows.len())
}

/// The label a list row of the pull request `number` of `repository` carries.
fn label_of(host: &AzureListHost, repository: &str, number: u64) -> String {
    host.script().read(|world| {
        let row = world
            .rows
            .iter()
            .find(|row| row.summary.repository_key == repository && row.summary.number == number);
        let row = row.expect("a row of the world");
        format!("{} {}", row.summary.number, row.summary.title)
    })
}

/// A busy organization: its newest hundred rows show from the page unit while the deep unit's walk
/// is held, the card says it is loading and no footer says the list is cut; once the walk lands
/// every row is there and nothing is cut.
#[test]
fn the_newest_rows_show_while_the_rest_loads() {
    let host = AzureListHost::start(World::generated(1, 1, 150));
    let first = host.script().hold(ORGANIZATION_LISTING);
    let scratch = ScratchDir::new("azure-units-deep");
    let mut harness = host.harness(&scratch);
    // The page unit and the two role units.
    wait_until_unsettled(&mut harness, "the first list requests", |_| first.waiting() == 3);
    // No frame runs between the release and the next hold: the deep unit, found by the page's
    // answer, is asked only on a later frame, so its walk meets the second hold while it lasts.
    first.release();
    let walk = host.script().hold(ORGANIZATION_LISTING);
    // A role unit's answer may meet the second hold too; the deep unit's walk is what counts.
    let deep_is_held = |harness: &Harness<'_, ReviewApp>| {
        view(harness, PullRequestScope::Visible).is_some_and(|list| {
            list.units.iter().any(|note| {
                note.id.as_str() == "org:fabrikam:deep:open" && note.answered_at.is_none()
            })
        }) && walk.waiting() >= 1
    };
    wait_until_unsettled(&mut harness, "the newest page shown, the walk held", |harness| {
        row_count(harness, PullRequestScope::Visible) >= 100 && deep_is_held(harness)
    });
    let list = view(&harness, PullRequestScope::Visible).expect("the overview's list");
    assert_eq!(list.truncated, None, "the page unit says no cut");
    let units: Vec<&str> = list.units.iter().map(|note| note.id.as_str()).collect();
    assert!(units.contains(&"org:fabrikam:deep:open"), "{units:?}");
    assert!(has(&harness, &format!("{NAME}: Loading")), "the card is loading");
    assert!(!has(&harness, "Showing the newest"), "no footer");

    walk.release();
    wait_until(&mut harness, "every row", |harness| {
        row_count(harness, PullRequestScope::Visible) == 150
    });
    let list = view(&harness, PullRequestScope::Visible);
    assert_eq!(list.and_then(|list| list.truncated), None, "nothing is cut");
}

/// Puts the window in the background before a request count is taken after a settle: minimized,
/// where the lists keep current only at the slow interval (`UNSEEN_INTERVAL`, 300 s), so a slow
/// settle cannot step into the list's periodic refresh (rule `testing`, Writing a walkthrough). An
/// unfocused window that is still visible keeps its lists current at the normal interval, so it
/// would not hold them. The one place that picks the window for counted settles.
fn to_background(harness: &mut Harness<'_, ReviewApp>) {
    set_minimized(harness, true);
}

/// Brings the window back from [`to_background`] for a step that needs the screen: a hover, a key.
fn to_foreground(harness: &mut Harness<'_, ReviewApp>) {
    set_minimized(harness, false);
}

/// Each unit of the overview's "All" with the time it answered; `None` until every one answered.
fn answered_units(harness: &Harness<'_, ReviewApp>) -> Option<Vec<(String, WallTime)>> {
    let all = view(harness, PullRequestScope::Visible)?;
    all.units.iter().map(|note| Some((note.id.to_string(), note.answered_at?))).collect()
}

/// Regression (C9): "All" names the role units, so switching to a role sends nothing while they
/// are fresh, and the user's rows show at once. The window stays focused, where a lease's load
/// could go out, and nothing settles or pumps: simulated time stays far below the lease's and the
/// interval's loads, so only a recipe that names another unit sends something.
#[test]
fn a_role_switch_after_all_sends_nothing() {
    let host = AzureListHost::start(World::generated(2, 1, 8));
    let mine = label_of(&host, "org-01/repo-01", 1);
    let scratch = ScratchDir::new("azure-units-switch");
    let mut harness = host.harness(&scratch);
    let log = host.script().log();
    wait_until_unsettled(&mut harness, "the overview's rows and every unit answered", |harness| {
        has(harness, &mine) && answered_units(harness).is_some_and(|units| units.len() == 3)
    });
    let before = answered_units(&harness).expect("every unit of All answered");
    log.enter("switch");
    pick_role(&mut harness, "Created by me");
    wait_until_unsettled(&mut harness, "the user's own rows", |harness| {
        row_count(harness, PullRequestScope::CreatedByMe) > 0 && has(harness, &mine)
    });
    let lists = log.in_phase("switch").into_iter().filter(|entry| {
        entry.path.ends_with("/pullrequests") || entry.path.ends_with("/connectionData")
    });
    assert_eq!(lists.count(), 0, "no list request: {log}");
    // From the store: every unit of the role's list is a unit of "All", answered before the
    // switch and not since, and none is being fetched again: a re-fetch still on its way to the
    // host leaves `answered_at` as it was and the host's log without it, but marks the unit.
    let role = view(&harness, PullRequestScope::CreatedByMe).expect("the role's list");
    for note in &role.units {
        assert!(!note.is_checking, "{} is fetched again after the switch", note.id);
        let unit = (note.id.to_string(), note.answered_at.expect("answered before the switch"));
        assert!(before.contains(&unit), "{unit:?} is no unit of All as answered: {before:?}");
    }
    assert!(!has(&harness, &label_of(&host, "org-01/repo-01", 2)), "another author's row left");
}

/// Regression (C11): a pull request stayed under "Assigned to me" after the user was removed as
/// its reviewer. The role is the host's answer: the row leaves that list and stays in "All".
#[test]
fn a_removed_reviewer_leaves_review_requested() {
    let host = AzureListHost::start(World::generated(1, 1, 8));
    // Ada reviews what Edsger wrote: number 4.
    let asked = label_of(&host, "org-01/repo-01", 4);
    let scratch = ScratchDir::new("azure-units-reviewer");
    let mut harness = host.harness(&scratch);
    wait_idle(&mut harness);
    pick_role(&mut harness, "Assigned to me");
    wait_until(&mut harness, "the review request", |harness| has(harness, &asked));

    host.script().change(|world| {
        let row = world.rows.iter_mut().find(|row| row.summary.number == 4);
        row.expect("number 4").requested = Vec::new();
    });
    harness.key_press(egui::Key::F5);
    wait_until(&mut harness, "the review request gone", |harness| !has(harness, &asked));
    let all = view(&harness, PullRequestScope::Visible).expect("All is kept");
    assert!(all.rows.iter().any(|row| row.number == 4), "All still lists it");
}

/// The first run of `host` on "All", then on "Created by me", with both lists on the disk; its
/// paths.
fn first_run(host: &AzureListHost, scratch: &ScratchDir) -> AppPaths {
    let paths = saved_paths(scratch, &[host.connection(CONNECTION, NAME)]);
    let builder = Harness::builder().with_size([1440.0, 900.0]).with_step_dt(0.25);
    let mut harness = app_with(builder, paths.clone(), cv_providers::create_provider);
    wait_until(&mut harness, "the overview's rows", |harness| {
        row_count(harness, PullRequestScope::Visible) > 0
    });
    let files = |kind: &str| {
        std::fs::read_dir(paths.cold_cache_dir().join(kind)).map_or(0, Iterator::count)
    };
    wait_until_saved(&mut harness, "the lists on the disk", |_| files("list-unit") >= 3);
    wait_idle(&mut harness);
    let entries = files("list-entry");
    pick_role(&mut harness, "Created by me");
    wait_until_saved(&mut harness, "the role's list on the disk", |harness| {
        row_count(harness, PullRequestScope::CreatedByMe) > 0 && files("list-entry") > entries
    });
    paths
}

/// Regression (C6, C10): after a restart on "Created by me" the restored project units showed
/// everyone's rows. The role unit is the host's answer by id: only the user's rows show, and no
/// list request goes out without `creatorId`.
#[test]
fn a_restart_on_created_by_me_shows_only_my_rows() {
    let host = AzureListHost::start(World::generated(2, 1, 8));
    let scratch = ScratchDir::new("azure-units-restart");
    let paths = first_run(&host, &scratch);
    let mut settings = AppSettings::load(&paths.settings_file()).unwrap_or_default();
    settings.list_filters.scope = PullRequestScope::CreatedByMe;
    settings.save(&paths.settings_file()).expect("save the role");

    let log = host.script().log();
    log.enter("restart");
    let builder = Harness::builder().with_size([1440.0, 900.0]).with_step_dt(0.25);
    let mut harness = startup::first_frames(builder, |creation| {
        ReviewApp::new(creation, paths, cv_providers::create_provider)
    });
    let mine = label_of(&host, "org-01/repo-01", 1);
    wait_until(&mut harness, "the user's rows and the role unit's request", |harness| {
        has(harness, &mine) && log.count("restart", ORGANIZATION_LISTING) >= 1
    });
    wait_idle(&mut harness);
    let others: Vec<String> = host.script().read(|world| {
        let rows = world.rows.iter().filter(|row| row.author() != world.me);
        rows.map(|row| format!("{} {}", row.summary.number, row.summary.title)).collect()
    });
    for label in &others {
        assert!(!has(&harness, label), "another author's row shows: {label}");
    }
    let lists: Vec<_> = log
        .in_phase("restart")
        .into_iter()
        .filter(|entry| entry.path.ends_with("/pullrequests"))
        .collect();
    assert!(!lists.is_empty(), "the role unit asked the host: {log}");
    assert!(
        lists.iter().all(|entry| entry.query.contains("creatorId")),
        "every list request asks by role: {log}"
    );
}

/// Regression (C7, C14): under a role a starred repository named its listing and, while that was
/// not known whole, a role unit, decided when the card was built. The Favorites card, loaded under
/// "All" first, asks each starred repository once by `creatorId` after the switch to the role.
#[test]
fn favorites_under_a_role_ask_once_per_repository() {
    let host = AzureListHost::start(World::generated(3, 1, 4));
    let starred: Vec<String> = host.script().read(|world| world.repositories.clone());
    let scratch = ScratchDir::new("azure-units-favorites");
    let paths = saved_paths(&scratch, &[host.connection(CONNECTION, NAME)]);
    let mut settings = AppSettings::default();
    for repository in &starred {
        settings.favorites.toggle(CONNECTION, &format!("{ORGANIZATION}/{repository}"));
    }
    settings.save(&paths.settings_file()).expect("save the favorites");
    let builder = Harness::builder().with_size([1440.0, 900.0]).with_step_dt(0.25);
    let mut harness = app_with(builder, paths, cv_providers::create_provider);
    let log = host.script().log();
    let asked_in = |phase: &str| {
        let asked = |repository: &String| log.count(phase, &repository_listing(repository)) > 0;
        starred.iter().all(asked)
    };
    wait_until(&mut harness, "every starred repository listed", |_| asked_in(START));
    wait_idle(&mut harness);
    log.enter("role");
    pick_role(&mut harness, "Created by me");
    wait_until(&mut harness, "every starred repository asked by role", |_| asked_in("role"));
    // Every role request went out before the wait returned; the background hides none of them.
    to_background(&mut harness);
    wait_idle(&mut harness);
    for repository in &starred {
        let asked: Vec<_> = log
            .in_phase("role")
            .into_iter()
            .filter(|entry| entry.is(&repository_listing(repository)))
            .collect();
        assert_eq!(asked.len(), 1, "{repository}: {log}");
        assert!(asked[0].query.contains("creatorId"), "{repository}: {log}");
    }
}

/// A quiet organization: "All" sends three list requests (the page and the two roles) and one
/// `connectionData`, nothing to the repository list.
#[test]
fn a_quiet_all_sends_three_list_requests() {
    let host = AzureListHost::start(World::generated(2, 1, 3));
    let mine = label_of(&host, "org-01/repo-01", 1);
    let scratch = ScratchDir::new("azure-units-quiet");
    let mut harness = host.harness(&scratch);
    let log = host.script().log();
    // The role lists beside "All" can wait for the focus too: wait for them first, then
    // settle in the background, where the periodic refresh waits for the focus.
    wait_until(&mut harness, "the overview's rows and the role lists", |harness| {
        has(harness, &mine) && log.count(START, ORGANIZATION_LISTING) >= 3
    });
    to_background(&mut harness);
    wait_idle(&mut harness);
    assert_eq!(log.count(START, ORGANIZATION_LISTING), 3, "{log}");
    assert_eq!(log.count(START, &format!("/{ORGANIZATION}/_apis/connectionData")), 1, "{log}");
    assert_eq!(log.count(START, &format!("/{ORGANIZATION}/_apis/git/repositories")), 0, "{log}");
}

/// Behind a 404 of the organization route: an organization of four projects is listed per
/// project, the project lists go out two at a time, the one that fails stays alone with its
/// Retry, its failure is named in the chip's tooltip, and the others' rows show.
#[test]
fn azure_projects_load_two_at_a_time_and_one_failure_stays_alone() {
    let host = AzureListHost::start(World::generated(4, 1, 2));
    host.without_organization_list();
    let shown = label_of(&host, "org-01/repo-01", 1);
    // Enough failures for the whole walkthrough: the engine's retries fail too.
    host.script().fail(&project_listing("org-03"), 500, 50);
    let held = host.script().hold(&format!("/{ORGANIZATION}/*/_apis/git/pullrequests"));
    let scratch = ScratchDir::new("azure-units-two-at-a-time");
    let mut harness = host.harness(&scratch);
    wait_until_unsettled(&mut harness, "two project lists in flight", |_| held.waiting() == 2);
    pump_in_flight(&mut harness, 3.0);
    assert_eq!(held.waiting(), 2, "never more than two project lists in flight");

    held.release();
    // The user's own project lists go first (rank Mine), so the failure can reach the card before
    // another project's "all" list answered: wait for both. A failure that hid the other
    // projects' rows never shows them beside it.
    wait_until(&mut harness, "the failed project on the card beside the others' rows", |harness| {
        has(harness, &format!("{NAME}: Not updated")) && has(harness, &shown)
    });
    assert!(has(&harness, &format!("Retry {NAME}")), "the card's way out");
    assert!(has(&harness, "Newest created"), "the section names the newest creation");

    // The role lists beside "All" can wait for the focus too (a run that went to the background
    // as soon as the card failed counted two lists of a project): wait for every
    // project's three lists first. Then, in the background, the list's periodic refresh waits
    // for the focus, so the settle adds nothing a slow machine stepped into.
    let log = host.script().log();
    let projects = ["org-01", "org-02", "org-04"];
    wait_until(&mut harness, "every project's three lists", |_| {
        projects.iter().all(|project| log.count(START, &project_listing(project)) >= 3)
    });
    to_background(&mut harness);
    wait_idle(&mut harness);
    // Each project once per part (all, created, review); the organization route at most as often,
    // as the parts leave it out once one of them brought its 404.
    for project in projects {
        assert_eq!(log.count(START, &project_listing(project)), 3, "{project}: {log}");
    }
    assert!((1..=3).contains(&log.count(START, ORGANIZATION_LISTING)), "{log}");

    to_foreground(&mut harness);
    let failure = format!("{ORGANIZATION}/org-03");
    let before = harness.query_all_by_label_contains(&failure).count();
    let chip = format!("{NAME}: Not updated");
    hover_until(&mut harness, Role::Status, &chip, "the failed project's name", |harness| {
        harness.query_all_by_label_contains(&failure).count() > before
    });
}

/// Item 12 of the acceptance (C5, C12): behind the 404 a project that is gone leaves the overview
/// with its rows. Its project units answer 404, which drops the kept project names; the next
/// answer of the organization units no longer finds it, so its units and rows leave and the card
/// says it is checked; nothing more goes to its list.
#[test]
fn a_project_that_is_gone_leaves_with_its_rows() {
    let host = AzureListHost::start(World::generated(3, 1, 2));
    host.without_organization_list();
    let (kept, left) = (label_of(&host, "org-01/repo-01", 1), label_of(&host, "org-02/repo-01", 1));
    let scratch = ScratchDir::new("azure-units-gone");
    let mut harness = host.harness(&scratch);
    wait_until(&mut harness, "both projects' rows", |harness| {
        has(harness, &kept) && has(harness, &left)
    });
    wait_idle(&mut harness);

    host.script().change(|world| {
        world.owners.retain(|owner| owner != "org-02");
        world.gone.insert("org-02/repo-01".to_owned());
    });
    let log = host.script().log();
    log.enter("refresh");
    harness.key_press(egui::Key::F5);
    // The first refusal drops the kept project names, so the project's other lists may go unasked.
    wait_until(&mut harness, "a list of the project refused", |_| {
        log.count("refresh", &project_listing("org-02")) >= 1
    });
    wait_idle(&mut harness);
    log.enter("again");
    harness.key_press(egui::Key::F5);
    wait_until(&mut harness, "the project gone", |harness| {
        !has(harness, &left) && has(harness, &format!("{NAME}: Checked"))
    });
    assert!(has(&harness, &kept), "the other projects' rows stay");
    let units: Vec<String> = view(&harness, PullRequestScope::Visible)
        .map(|view| view.units.iter().map(|note| note.id.to_string()).collect())
        .unwrap_or_default();
    assert!(units.iter().all(|unit| !unit.contains("org-02")), "{units:?}");
    // In the background the list's periodic refresh waits for the focus, so a slow settle cannot
    // step into it (rule `testing`, Writing a walkthrough).
    to_background(&mut harness);
    wait_idle(&mut harness);
    log.enter("after");
    pump(&mut harness, 3.0);
    to_foreground(&mut harness);
    harness.key_press(egui::Key::F5);
    // The F5 asks the remaining project's three lists: shown to have gone out, so the gone
    // project's count below is no count of a refresh that never ran (review of prl-schedule's fix
    // rounds, finding 15).
    wait_until(&mut harness, "the remaining project's lists asked", |_| {
        log.count("after", &project_listing("org-01")) >= 3
    });
    wait_idle(&mut harness);
    assert_eq!(log.count("after", &project_listing("org-02")), 0, "{log}");
}
