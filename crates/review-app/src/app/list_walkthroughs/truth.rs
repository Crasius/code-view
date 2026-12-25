//! Every list says how current it is (plan section 3), in the whole app on mock GitLab groups:
//! a quiet refresh moves the check time and leaves the pull requests' own activity alone, rows of
//! an earlier run say they are a saved copy, and a failed card stays named while another one
//! refreshes. Time moves with `pump`; list code runs on the harness's clock (`FrameClock`).

use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use review_core::{Connection, ProviderKind};
use serde_json::{Value, json};
use wiremock::{Request, Respond, ResponseTemplate};

use super::super::gitlab_mock::{GROUP, GitLabProject, PROJECT, merge_request};
use super::super::mock_host::MockHost;
use super::super::relay::PathHold;
use super::super::walkthrough::{
    app_with, has, pump, pump_in_flight, saved_paths, wait_idle, wait_until, wait_until_saved,
    wait_until_unsettled,
};
use super::super::{ReviewApp, startup};
use cv_lists::pull_request_list::LIST_INTERVAL;
use cv_testkit::{Clicks, ScratchDir, samples};

const LISTING: &str = "/api/v4/groups/team/merge_requests";

/// A GitLab group whose listing can fail or be held, and counts how often it was asked.
struct Group {
    host: MockHost,
    state: Arc<GroupState>,
    /// Keeps the listing's answers while closed.
    answers: Arc<PathHold>,
}

#[derive(Default)]
struct GroupState {
    listings: AtomicUsize,
    fails: AtomicBool,
}

impl Group {
    fn start() -> Self {
        let state = Arc::new(GroupState::default());
        let answers = PathHold::new(|path| path == LISTING);
        let host = MockHost::relayed(
            |base_url| Listing { base_url: base_url.to_owned(), state: state.clone() },
            answers.clone(),
        );
        Self { host, state, answers }
    }

    fn connection(&self, id: &str, name: &str) -> Connection {
        Connection {
            name: name.to_owned(),
            organizations: vec![GROUP.to_owned()],
            token: Some("glpat-mock-only".to_owned()),
            ..samples::connection(id, ProviderKind::GitLab, &self.host.uri())
        }
    }

    fn listings(&self) -> usize {
        self.state.listings.load(Ordering::SeqCst)
    }
}

struct Listing {
    base_url: String,
    state: Arc<GroupState>,
}

impl Respond for Listing {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let path = request.url.path();
        if path != LISTING {
            let body = if path == "/api/v4/user" {
                json!({ "id": 1, "username": "ada", "name": "Ada" })
            } else {
                json!([])
            };
            return ResponseTemplate::new(200).set_body_json(body);
        }
        self.state.listings.fetch_add(1, Ordering::SeqCst);
        cv_testkit::signal::notify();
        if self.state.fails.load(Ordering::SeqCst) {
            return ResponseTemplate::new(500)
                .set_body_json(json!({ "message": "500 Internal Server Error" }));
        }
        let rows: Vec<Value> = (1..=2)
            .rev()
            .map(|iid| {
                merge_request(&self.base_url, PROJECT, iid, &"a".repeat(40), &"b".repeat(40))
            })
            .collect();
        ResponseTemplate::new(200).set_body_json(Value::Array(rows))
    }
}

fn harness(connections: &[Connection], scratch: &ScratchDir) -> Harness<'static, ReviewApp> {
    let builder = Harness::builder().with_size([1440.0, 900.0]).with_step_dt(0.25);
    app_with(builder, saved_paths(scratch, connections), cv_providers::create_provider)
}

/// The label containing `text`, in full: a button's name, or a plain label's text (its value).
fn label_with(harness: &Harness<'_, ReviewApp>, text: &str) -> String {
    let node = harness.query_all_by_label_contains(text).next().map(|node| node.accesskit_node());
    node.and_then(|node| node.label().or_else(|| node.value())).unwrap_or_default()
}

/// The scheduled refresh lands: the chip's check time moves to now, the section's "Last activity"
/// (the pull requests' own change on the host) stays as it was.
#[test]
fn a_quiet_refresh_moves_checked_and_not_last_activity() {
    let group = Group::start();
    let scratch = ScratchDir::new("truth-quiet-refresh");
    let mut harness = harness(&[group.connection("quiet", "Mock GitLab")], &scratch);
    wait_until(&mut harness, "the rows", |harness| has(harness, "Change 2"));
    let activity = label_with(&harness, "Last activity");
    assert!(!activity.is_empty(), "the section names the rows' activity");

    pump(&mut harness, LIST_INTERVAL.as_secs_f64() - 10.0);
    assert!(
        has(&harness, "Pull requests: Checked 1 min ago"),
        "{}",
        label_with(&harness, "Pull requests:")
    );
    assert_eq!(group.listings(), 1);
    // The answer is held, so the frames below see the refresh while it runs.
    group.answers.close();
    pump_in_flight(&mut harness, 15.0);
    wait_until(&mut harness, "the scheduled refresh", |_| group.listings() >= 2);
    let shows = |text: &str| harness.query_by_label_contains(text).is_some();
    assert!(!shows("Checking"), "a running scheduled refresh shows no note");
    assert!(!shows("Updating the pull requests"), "and no bar");
    let slot = label_with(&harness, "Pull requests: ");
    let keeps = slot.starts_with("Pull requests: Checked ") && !slot.ends_with("just now");
    assert!(keeps, "the slot keeps the last answer's time: {slot}");
    group.answers.open();
    wait_until(&mut harness, "its answer", |harness| {
        has(harness, "Pull requests: Checked just now")
    });
    assert_eq!(label_with(&harness, "Last activity"), activity, "the rows did not change");
}

/// After a restart, rows from the disk say they are this computer's copy, with their age, while
/// the host has not answered yet. A fresh answer never says so: the overview's list has three
/// units (the group's listing and the two role lists), its rows show with the group's answer and
/// its slot says "Checked" only once every unit answered. The host holds the role lists until the
/// group's rows show, so the frames between always come.
#[test]
fn rows_of_an_earlier_run_say_saved_with_their_age() {
    let host = GitLabProject::start(2);
    host.hold_role_lists();
    let scratch = ScratchDir::new("truth-saved-rows");
    let paths = saved_paths(&scratch, &[host.connection("saved")]);
    {
        let builder = Harness::builder().with_size([1440.0, 900.0]);
        let mut harness = app_with(builder, paths.clone(), cv_providers::create_provider);
        let said_saved = Cell::new(false);
        let saw = |harness: &Harness<'_, ReviewApp>| {
            said_saved.set(said_saved.get() || has(harness, "Pull requests: Saved"));
        };
        wait_until_unsettled(&mut harness, "the group's rows", |harness| {
            saw(harness);
            has(harness, "Change 2")
        });
        assert!(
            !has(&harness, "Pull requests: Checked"),
            "the slot waits for the held role lists: {}",
            label_with(&harness, "Pull requests: ")
        );
        host.release_role_lists();
        wait_until_unsettled(&mut harness, "every unit's answer", |harness| {
            saw(harness);
            has(harness, "Pull requests: Checked")
        });
        assert!(!said_saved.get(), "a fresh answer is no saved copy");
        assert!(has(&harness, "Change 2"));
        wait_idle(&mut harness);
        let files = |kind: &str| {
            std::fs::read_dir(paths.cold_cache_dir().join(kind)).map_or(0, Iterator::count)
        };
        wait_until_saved(&mut harness, "the list on the disk tier", |_| {
            files("list-unit") >= 1 && files("list-entry") >= 1
        });
    }
    host.hold_answers();
    let builder = Harness::builder().with_size([1440.0, 900.0]);
    let mut harness = startup::first_frames(builder, |creation| {
        ReviewApp::new(creation, paths, cv_providers::create_provider)
    });
    wait_until(&mut harness, "the saved list", |harness| has(harness, "Change 2"));
    let slot = label_with(&harness, "Pull requests: ");
    assert!(slot.starts_with("Pull requests: Saved "), "{slot}");
    assert!(has(&harness, "Mock GitLab: Saved"), "the card says so too");
}

/// One card's refresh failed; while the other card's refresh runs, the failure stays named on its
/// card and in the page's slot, failure first.
#[test]
fn a_failed_card_stays_named_while_another_refreshes() {
    let (failing, slow) = (Group::start(), Group::start());
    let scratch = ScratchDir::new("truth-failed-card");
    let connections =
        [failing.connection("failing", "Alpha GitLab"), slow.connection("slow", "Beta GitLab")];
    let mut harness = harness(&connections, &scratch);
    wait_until(&mut harness, "both cards' rows", |harness| {
        has(harness, "Alpha GitLab: Checked") && has(harness, "Beta GitLab: Checked")
    });

    failing.state.fails.store(true, Ordering::SeqCst);
    harness.click_at(harness.get_by_label("Refresh (F5)").rect());
    wait_until(&mut harness, "the failed refresh", |harness| {
        has(harness, "Alpha GitLab: Not updated")
    });

    slow.answers.close();
    let asked = slow.listings();
    harness.click_at(harness.get_by_label("Refresh (F5)").rect());
    wait_until_unsettled(&mut harness, "the other card's refresh", |harness| {
        has(harness, "Beta GitLab: Checking…")
    });
    // The page's slot is drawn before the click that started the refresh is handled: one frame on.
    harness.step();
    assert!(has(&harness, "Alpha GitLab: Not updated"), "the failure stays on its card");
    let slot = label_with(&harness, "Pull requests: ");
    assert!(
        slot.starts_with("Pull requests: Not updated"),
        "the failure wins the page's slot: {slot}"
    );
    wait_until(&mut harness, "the slow listing", |_| slow.listings() > asked);
    slow.answers.open();
    wait_until(&mut harness, "the refresh to end", |harness| {
        !has(harness, "Beta GitLab: Checking…")
    });
    assert!(has(&harness, "Pull requests: Not updated"));
}
