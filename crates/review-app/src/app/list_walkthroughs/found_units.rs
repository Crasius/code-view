//! The units an answer found belong to the unit that found them, in the whole app on the scripted
//! GitHub host across a restart: an organization the reach no longer names leaves the overview
//! with its rows, and organizations the token can no longer list stay, with the reach saying why.
//! Each test asserts what the overview shows and its list's units; the restart holds the reach's
//! organization list until the saved units are back, so each test starts from the restored unit.

use egui_kittest::Harness;
use review_core::{PullRequestScope, StateFilter};
use review_store::AppPaths;

use super::super::walkthrough::{
    app_with, has, saved_paths, wait_idle, wait_until, wait_until_saved,
};
use super::super::{ReviewApp, startup};
use super::hosts::{GitHubListHost, World};
use cv_runtime::lists::{ListKey, ListView};
use cv_testkit::ScratchDir;

/// The reach's organization list.
const ORGANIZATIONS: &str = "/api/v3/user/orgs";
/// The connection id the walkthroughs save.
const CONNECTION: &str = "github";
/// The organization the second run no longer reaches.
const LEFT: &str = "org-02";

/// The overview's label of pull request 2 of `owner`'s first repository: written by Grace, asking
/// Alan, so only the owner's own unit lists it, not the user's role searches.
fn row_of(host: &GitHubListHost, owner: &str) -> String {
    let repository = format!("{owner}/repo-01");
    host.script().read(|world| {
        let row = world
            .rows
            .iter()
            .find(|row| row.summary.repository_key == repository && row.summary.number == 2)
            .expect("a row of the world");
        assert!(row.author() != world.me && !row.requested.contains(&world.me), "no role row");
        format!("{} {}", row.summary.number, row.summary.title)
    })
}

/// The overview's list of open pull requests as the store shows it now.
fn overview(harness: &Harness<'_, ReviewApp>) -> Option<std::sync::Arc<ListView>> {
    let lists = &harness.state().services.lists;
    let key = ListKey {
        connection: lists.stamp(CONNECTION)?,
        scope: PullRequestScope::Visible,
        state: StateFilter::Open,
        repository: None,
    };
    lists.view_kept(&key)
}

/// The unit ids of the overview's list.
fn units(harness: &Harness<'_, ReviewApp>) -> Vec<String> {
    let view = overview(harness);
    view.map(|view| view.units.iter().map(|note| note.id.to_string()).collect()).unwrap_or_default()
}

/// Whether an entry file on the disk saves `unit` as found by the reach: the pair as the entry
/// layout writes it.
fn saves_found(paths: &AppPaths, unit: &str) -> bool {
    let pair = format!("[\"reach:open\",\"{unit}\"]");
    let Ok(files) = std::fs::read_dir(paths.cold_cache_dir().join("list-entry")) else {
        return false;
    };
    files.flatten().any(|file| {
        std::fs::read(file.path())
            .is_ok_and(|bytes| bytes.windows(pair.len()).any(|window| window == pair.as_bytes()))
    })
}

/// A first run on two organizations: both rows show and the lists reach the disk, the entry with
/// the organization the reach found.
fn first_run(host: &GitHubListHost, scratch: &ScratchDir) -> AppPaths {
    let paths = saved_paths(scratch, &[host.connection(CONNECTION, "Scripted GitHub")]);
    let (kept, left) = (row_of(host, "org-01"), row_of(host, LEFT));
    let builder = Harness::builder().with_size([1440.0, 900.0]).with_step_dt(0.25);
    let mut harness = app_with(builder, paths.clone(), cv_providers::create_provider);
    wait_until(&mut harness, "both organizations' rows", |harness| {
        has(harness, &kept) && has(harness, &left)
    });
    wait_idle(&mut harness);
    let files = |kind: &str| {
        std::fs::read_dir(paths.cold_cache_dir().join(kind)).map_or(0, Iterator::count)
    };
    // The user's two role searches, the reach, and the units of the user and the two organizations.
    wait_until_saved(&mut harness, "the lists on the disk", |_| {
        files("list-unit") >= 6 && saves_found(&paths, &format!("owner:{LEFT}:open"))
    });
    paths
}

/// The app started again on `paths`: the reach's organization list is held until the saved units
/// are back, the organization `LEFT` among them, then the run goes on until the reach's answer
/// landed.
fn restarted(host: &GitHubListHost, paths: AppPaths) -> Harness<'static, ReviewApp> {
    let log = host.script().log();
    log.enter("restart");
    let held = host.script().hold(ORGANIZATIONS);
    let builder = Harness::builder().with_size([1440.0, 900.0]).with_step_dt(0.25);
    let mut harness = startup::first_frames(builder, |creation| {
        ReviewApp::new(creation, paths, cv_providers::create_provider)
    });
    let restored = format!("owner:{LEFT}:open");
    wait_until(&mut harness, "the saved organization unit, the reach held", |harness| {
        units(harness).contains(&restored) && held.waiting() >= 1
    });
    held.release();
    wait_until(&mut harness, "the reach's answer", |harness| {
        log.count("restart", ORGANIZATIONS) >= 1 && harness.state().services.lists.quiet()
    });
    wait_until(&mut harness, "the loads after it", |harness| {
        harness.state().services.lists.quiet()
    });
    harness
}

/// Regression (second review of the Azure DevOps units): units a reach found never left. The user
/// left an organization between two runs; its unit comes back from the disk, the reach's next
/// answer no longer names it, and its unit and rows leave the overview. The other organization
/// stays.
#[test]
fn an_organization_the_reach_no_longer_names_leaves_the_overview() {
    let host = GitHubListHost::start(World::generated(2, 1, 3));
    let scratch = ScratchDir::new("found-units-left");
    let paths = first_run(&host, &scratch);
    let (kept, left) = (row_of(&host, "org-01"), row_of(&host, LEFT));

    host.script().change(|world| world.owners.retain(|owner| owner != LEFT));
    let harness = restarted(&host, paths);
    let log = host.script().log();
    assert!(!has(&harness, &left), "the organization's rows left: {log}");
    assert!(has(&harness, &kept), "the other organization's rows stay");
    let units = units(&harness);
    assert!(units.contains(&"owner:org-01:open".to_owned()), "{units:?}");
    assert!(!units.contains(&format!("owner:{LEFT}:open")), "{units:?}");
}

/// The lead's decision on the reach: a token that can no longer list its organizations (403) gets
/// a delta from the reach. The organizations found before stay with their rows, and the reach's
/// note says why the list is incomplete.
#[test]
fn organizations_stay_when_the_organization_list_is_refused() {
    let host = GitHubListHost::start(World::generated(2, 1, 3));
    let scratch = ScratchDir::new("found-units-refused");
    let paths = first_run(&host, &scratch);
    let (kept, left) = (row_of(&host, "org-01"), row_of(&host, LEFT));

    host.script().fail(ORGANIZATIONS, 403, usize::MAX);
    let harness = restarted(&host, paths);
    assert!(has(&harness, &kept) && has(&harness, &left), "both organizations' rows stay");
    let units = units(&harness);
    for owner in ["org-01", LEFT] {
        assert!(units.contains(&format!("owner:{owner}:open")), "{units:?}");
    }
    let view = overview(&harness).expect("the overview's list");
    let reach = view.units.iter().find(|note| note.id.as_str() == "reach:open");
    let problem = reach.and_then(|note| note.access.as_ref()).expect("the reach says why");
    assert_eq!(
        problem.title,
        "Your organizations can't be listed: the token lacks the read:org scope."
    );
}
