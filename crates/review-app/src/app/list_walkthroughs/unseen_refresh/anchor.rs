//! A refresh the owner did not ask for moves nothing they look at (`cv_lists`
//! `list_rows/scroll/anchor.rs`): the overview with the Favorites lane and two GitLab cards, scrolled into
//! the second card, while the first card's scheduled refresh brings a new pull request above.

use egui::accesskit::Role;
use egui::{Rect, pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use review_core::PullRequestSummary;

use super::super::super::ReviewApp;
use super::super::super::walkthrough::{
    has, pump, pump_in_flight, step, wait_until, wait_until_unsettled,
};
use super::super::frames::{STEP, label};
use super::super::hosts::{GitLabListHost, World};
use super::started;
use cv_runtime::lists::policy::{LIST_INTERVAL, Schedule};
use cv_testkit::ScratchDir;

/// The overview's group listing.
const GROUP_LISTING: &str = "/api/v4/groups/*/merge_requests";
/// The one repository of each host's world.
const REPOSITORY: &str = "org-01/repo-01";
/// The first card's rows (1 to 6); the second card's run to 40, so its rows above 6 are its own.
const FIRST_ROWS: usize = 6;
const SECOND_ROWS: u64 = 40;
/// The pull request the refresh brings to the first card.
const NEW: u64 = 99;
/// Frames that draw a refresh the store already holds: the page syncs in the first, our bound.
const LANDING_FRAMES: usize = 3;

/// Row `number` of the repository, while it is drawn.
fn place(harness: &Harness<'_, ReviewApp>, number: u64) -> Option<Rect> {
    let label = label(REPOSITORY, number);
    harness.query_by_role_and_label(Role::Link, &label).map(|node| node.rect())
}

/// The wheel turned `delta` points (negative: down the list) over the list.
fn wheel(harness: &mut Harness<'_, ReviewApp>, delta: f32) {
    harness.hover_at(pos2(720.0, 600.0));
    harness.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, delta),
        phase: egui::TouchPhase::Move,
        modifiers: egui::Modifiers::NONE,
        source: egui::MouseWheelSource::Wheel,
    });
}

/// The second card's rows drawn, top first.
fn second_rows_drawn(harness: &Harness<'_, ReviewApp>) -> Vec<(u64, Rect)> {
    let first = u64::try_from(FIRST_ROWS).expect("a count fits") + 1;
    let mut drawn: Vec<(u64, Rect)> = (first..=SECOND_ROWS)
        .filter_map(|number| place(harness, number).map(|rect| (number, rect)))
        .collect();
    drawn.sort_by(|a, b| a.1.top().total_cmp(&b.1.top()));
    drawn
}

/// The first card's scheduled refresh is held at the host while the owner scrolls into the second
/// card; it lands with a new pull request at the top of the first card. A row of the second card
/// keeps its rectangle in every frame from before the landing to after it, the new row is the
/// first card's, and no request leaves beyond the refresh's.
#[test]
fn a_refresh_that_adds_a_pull_request_above_moves_nothing_on_screen() {
    let first = GitLabListHost::start(World::generated(1, 1, FIRST_ROWS));
    let second = GitLabListHost::start(World::generated(1, 1, 40));
    let scratch = ScratchDir::new("anchor-refresh-above");
    let connections = [
        first.connection("anchor-first", "First GitLab"),
        second.connection("anchor-second", "Second GitLab"),
    ];
    let mut harness =
        started(&scratch, &connections, &[], ([1440.0, 900.0], STEP as f32), |_, _| {});
    wait_until(&mut harness, "both cards' rows", |harness| {
        place(harness, 6).is_some() && !second_rows_drawn(harness).is_empty()
    });
    assert!(has(&harness, "Star a repository"), "the Favorites lane leads the overview");

    let new = first.script().read(|world| {
        let newest = world.rows.iter().find(|row| row.summary.number == 6).expect("a row");
        PullRequestSummary {
            number: NEW,
            title: format!("Change {NEW} of {REPOSITORY}"),
            ..newest.summary.clone()
        }
    });
    first.script().change(|world| world.add(new));
    let held = first.script().hold(GROUP_LISTING);
    let (first_log, second_log) = (first.script().log(), second.script().log());
    first_log.enter("refresh");
    second_log.enter("refresh");
    // Its answer is held, so nothing here waits for work to end.
    pump_in_flight(
        &mut harness,
        LIST_INTERVAL.as_secs_f64() * (1.0 + Schedule::unseen().interval_jitter),
    );
    wait_until_unsettled(&mut harness, "the first card's refresh at the host", |_| {
        first_log.count("refresh", GROUP_LISTING) == 1
    });

    wheel(&mut harness, -900.0);
    // Still for 30 frames: the wheel's smooth scroll ends in steps of less than a point.
    let (mut last, mut still, mut frames) = (Vec::new(), 0, 0);
    while still < 30 {
        step(&mut harness);
        let drawn = second_rows_drawn(&harness);
        still = if drawn == last { still + 1 } else { 0 };
        last = drawn;
        frames += 1;
        assert!(frames < 2_000, "the list did not stand still");
    }
    assert!(place(&harness, 1).is_none(), "the first card is above the screen");
    let (watched, before) = last[1];

    held.release();
    // The store takes the answer on the runtime's threads: no frame, so no list time passes.
    cv_testkit::poll_until("the refresh in the lists", || harness.state().services.lists.quiet());
    let mut frames = 0;
    while !harness.state().my_pull_requests.rows_for_test().iter().any(|row| row.number == NEW) {
        assert!(frames < LANDING_FRAMES, "the landed refresh was not drawn");
        step(&mut harness);
        frames += 1;
        assert_eq!(place(&harness, watched), Some(before), "frame {frames} of the landing");
    }
    for frame in 0..8 {
        step(&mut harness);
        assert_eq!(place(&harness, watched), Some(before), "frame {frame} after the landing");
    }
    let in_second =
        second.script().read(|world| world.rows.iter().any(|row| row.summary.number == NEW));
    assert!(!in_second, "the new row is the first card's");

    first_log.enter("after");
    second_log.enter("after");
    pump(&mut harness, 10.0);
    assert_eq!(place(&harness, watched), Some(before));
    assert_eq!(first_log.in_phase("after").len(), 0, "{first_log}");
    assert_eq!(second_log.in_phase("after").len(), 0, "{second_log}");
}
