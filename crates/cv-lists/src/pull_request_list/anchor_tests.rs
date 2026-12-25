//! What the owner looks at stays where it is while the list changes above it by itself
//! (`list_rows/scroll/anchor.rs`): real pages over scripted hosts, scrolled by the wheel into a lower
//! card, a row's rectangle on screen checked in every frame.

use std::sync::Arc;
use std::time::Duration;

use cv_runtime::route::PullRequestKey;
use cv_services::writes::{self, Effect};
use cv_testkit::ScratchDir;
use cv_testkit::provider::{Hold, UnitAnswers};
use egui::accesskit::Role;
use egui::{Rect, pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use review_core::{PullRequestState, PullRequestSummary, StateFilter};

use super::{
    Host, Scene, Setup, longest_interval, overview_unit, page_of, repository_source,
    repository_unit, row, settle, step_until,
};
use crate::pull_request_list::ListSource;
use crate::pull_request_list::list_rows::tests::anchor_scenes::Stillness;
use crate::pull_request_list::list_rows::{GROUP_GAP, ListAction};

/// A window that shows about seven rows of a card.
const SIZE: [f32; 2] = [1280.0, 700.0];
/// Frames a card's opening is watched for at most, until the rows drawn stand still: our number,
/// far past `motion::MEDIUM` (12 frames at the harness's step of 1/60 s) and the stillness after
/// it.
const OPENING_CAP: usize = 120;
/// The frame of the opening in which test (o)'s row lands above: the third, the opening under way.
const LANDING_FRAME: usize = 2;

/// The rows `numbers` of `repository`, in the host's order.
fn rows(repository: &str, numbers: impl IntoIterator<Item = u64>) -> Vec<PullRequestSummary> {
    numbers.into_iter().map(|number| row(repository, number)).collect()
}

/// Row `number`'s rectangle on screen, while it is drawn.
fn place(harness: &Harness<'_, Scene>, number: u64) -> Option<Rect> {
    let label = format!("{number} Change {number}");
    harness.query_by_role_and_label(Role::Link, &label).map(|node| node.rect())
}

/// The first of `numbers` drawn: the row at the viewport's top edge.
fn at_top_edge(harness: &Harness<'_, Scene>, numbers: std::ops::RangeInclusive<u64>) -> u64 {
    numbers.into_iter().find(|number| place(harness, *number).is_some()).expect("a row drawn")
}

/// Within half a pixel and egui's own rounding step: egui puts the scrolled content on the pixel
/// grid and sizes on multiples of the step, and a row that leaves is a fraction of a pixel tall in
/// most frames.
fn is_near(a: Rect, b: Rect) -> bool {
    let apart = 0.5 + egui::emath::GUI_ROUNDING;
    (a.top() - b.top()).abs() <= apart && (a.bottom() - b.bottom()).abs() <= apart
}

/// The wheel turned by `delta` points (negative: down the list) over the list. kittest hands the
/// pointer's move to one frame and the turn to the next.
fn wheel(harness: &mut Harness<'_, Scene>, delta: f32) {
    harness.hover_at(pos2(640.0, 400.0));
    wheel_here(harness, delta);
}

/// The wheel turned by `delta` points where the pointer is, in the next frame.
fn wheel_here(harness: &mut Harness<'_, Scene>, delta: f32) {
    harness.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, delta),
        phase: egui::TouchPhase::Move,
        modifiers: egui::Modifiers::NONE,
        source: egui::MouseWheelSource::Wheel,
    });
}

/// Steps until the rows drawn stood still ([`Stillness`]): the wheel's smooth scroll ends in steps
/// of less than a point.
fn rest(harness: &mut Harness<'_, Scene>) {
    let mut stillness = Stillness::default();
    step_until(harness, "the rows to stand still", |harness| stillness.after_frame(harness));
}

/// Scrolls the list `by` points down with the wheel and waits until it stands still.
fn scroll(harness: &mut Harness<'_, Scene>, by: f32) {
    wheel(harness, -by);
    rest(harness);
}

/// Steps frame by frame until `is_done`, then three frames more: row `number` is where it was in
/// every one of them.
fn holds_place(
    harness: &mut Harness<'_, Scene>,
    number: u64,
    what: &str,
    mut is_done: impl FnMut(&Harness<'_, Scene>) -> bool,
) {
    let before = place(harness, number).expect("the watched row is drawn");
    let mut frame = 0;
    let mut check = |harness: &Harness<'_, Scene>| {
        frame += 1;
        let now = place(harness, number);
        assert!(
            now.is_some_and(|now| is_near(now, before)),
            "{what}, frame {frame}: row {number} at {now:?}, was at {before:?}, by {:?}",
            now.map(|now| now.min - before.min)
        );
    };
    step_until(harness, what, |harness| {
        check(harness);
        is_done(harness)
    });
    for _ in 0..3 {
        harness.step();
        check(harness);
    }
}

/// The card of `connection_id` shows row `number`.
fn shows(harness: &Harness<'_, Scene>, connection_id: &str, number: u64) -> bool {
    let card = harness.state().card(connection_id);
    card.rows().is_some_and(|rows| rows.iter().any(|row| row.number == number))
}

/// Two GitLab cards: `gl-1` with rows 1 to 6 of `acme/a` and `gl-2` with rows 101 to 130 of
/// `acme/b`, settled at the top.
fn two_cards(name: &str) -> (Harness<'static, Scene>, Host) {
    let open = overview_unit(StateFilter::Open);
    let first = Host::new(UnitAnswers::default().rows(&open, rows("acme/a", 1..=6)));
    let second = Host::new(UnitAnswers::default().rows(&open, rows("acme/b", 101..=130)));
    let setup = Setup::new(&[("gl-1", &first), ("gl-2", &second)]);
    let mut harness = page_of(ListSource::Overview, Arc::new(ScratchDir::new(name)), setup, SIZE);
    settle(&mut harness);
    (harness, first)
}

/// `host`'s next answer of the overview's list is `rows`, held by the hold returned; the clock
/// moves past the interval, and the frames run until `connection_id`'s card loads it.
fn scheduled_and_held(
    harness: &mut Harness<'_, Scene>,
    (host, connection_id): (&Host, &str),
    unit: &str,
    rows: Vec<PullRequestSummary>,
) -> Hold {
    let hold = Hold::default();
    host.answer(UnitAnswers::default().rows(unit, rows).held(unit, &hold));
    harness.state().clock.advance(longest_interval());
    step_until(harness, "the scheduled load", |harness| {
        let is_loading = harness.state().card(connection_id).is_loading();
        if !is_loading {
            // Past the stagger between loads due at once.
            harness.state().clock.advance(Duration::from_millis(250));
        }
        is_loading
    });
    hold
}

/// (a) A load of the first card flies while the owner scrolls into the second; its answer adds a
/// row above: the row at the top edge stays where it is in every frame from the landing on.
#[test]
fn an_answer_that_adds_a_row_above_moves_nothing_on_screen() {
    let (mut harness, first) = two_cards("lists-anchor-added-above");
    let open = overview_unit(StateFilter::Open);
    let grown = rows("acme/a", [7].into_iter().chain(1..=6));
    let hold = scheduled_and_held(&mut harness, (&first, "gl-1"), &open, grown);
    scroll(&mut harness, 800.0);
    let watched = at_top_edge(&harness, 101..=130);
    assert!(place(&harness, 6).is_none(), "the first card is above the screen");

    hold.release();
    holds_place(&mut harness, watched, "the added row", |harness| shows(harness, "gl-1", 7));
}

/// (b) A merge of the owner's moves a row of the first card out of the open list while the owner
/// looks at the second: it leaves eased over several frames, and nothing on screen moves.
#[test]
fn a_row_that_leaves_above_moves_nothing_on_screen() {
    let (mut harness, _) = two_cards("lists-anchor-leaving-above");
    scroll(&mut harness, 800.0);
    let watched = at_top_edge(&harness, 101..=130);

    let merged =
        PullRequestKey { connection_id: "gl-1".into(), repository_key: "acme/a".into(), number: 3 };
    let merge = Effect::State(PullRequestState::Merged);
    assert!(writes::record(harness.state_mut().services(), &merged, merge, None));
    harness.step();
    assert_eq!(harness.state().page.leaving_for_test(), 1, "the row leaves eased");
    holds_place(&mut harness, watched, "the leaving row", |harness| {
        harness.state().page.leaving_for_test() == 0
    });
    assert!(!shows(&harness, "gl-1", 3));
}

/// (c) The first card's first answer is held: it shows its skeleton while the owner scrolls into
/// the second card. It answers with more rows than the skeleton held, and nothing on screen moves.
#[test]
fn a_skeleton_above_that_turns_into_more_rows_moves_nothing_on_screen() {
    let open = overview_unit(StateFilter::Open);
    let hold = Hold::default();
    let answers = UnitAnswers::default().rows(&open, rows("acme/a", 1..=6)).held(&open, &hold);
    let first = Host::new(answers);
    let second = Host::new(UnitAnswers::default().rows(&open, rows("acme/b", 101..=130)));
    let setup = Setup::new(&[("gl-1", &first), ("gl-2", &second)]);
    let dir = Arc::new(ScratchDir::new("lists-anchor-skeleton-above"));
    let mut harness = page_of(ListSource::Overview, dir, setup, SIZE);
    step_until(&mut harness, "the second card's rows", |harness| place(harness, 101).is_some());
    scroll(&mut harness, 600.0);
    let watched = at_top_edge(&harness, 101..=130);
    assert!(harness.state().card("gl-1").rows().is_none(), "the first card is a skeleton");

    hold.release();
    holds_place(&mut harness, watched, "the first card's rows", |harness| {
        shows(harness, "gl-1", 6)
    });
}

/// (d) At the top nothing is taken up: a new first row shows at the top, the card's header stays
/// at the top, and the rows below move down by the new row.
#[test]
fn at_the_top_a_new_first_row_shows_at_the_top() {
    let (mut harness, first) = two_cards("lists-anchor-at-the-top");
    let open = overview_unit(StateFilter::Open);
    let header = |harness: &Harness<'_, Scene>| harness.get_by_label_contains("gl-1, ").rect();
    let (header_before, first_before) = (header(&harness), place(&harness, 1).expect("drawn"));
    let grown = rows("acme/a", [7].into_iter().chain(1..=6));
    let hold = scheduled_and_held(&mut harness, (&first, "gl-1"), &open, grown);
    hold.release();
    step_until(&mut harness, "the new row", |harness| place(harness, 7).is_some());
    rest(&mut harness);
    assert!(is_near(header(&harness), header_before), "the list stays at its top");
    assert!(is_near(place(&harness, 7).expect("drawn"), first_before), "the new row leads");
    let moved = place(&harness, 1).expect("drawn").top() - first_before.top();
    assert!((moved - first_before.height()).abs() < 0.01, "the old first row moved: {moved}");
}

/// (e) A row added below the screen moves nothing on it.
#[test]
fn a_row_added_below_the_screen_moves_nothing() {
    let (mut harness, _) = two_cards("lists-anchor-below");
    let open = overview_unit(StateFilter::Open);
    let second = harness.state().setup.hosts[1].1.clone();
    let grown = rows("acme/b", 101..=131);
    scroll(&mut harness, 800.0);
    let hold = scheduled_and_held(&mut harness, (&second, "gl-2"), &open, grown);
    let watched = at_top_edge(&harness, 101..=130);
    assert!(place(&harness, 130).is_none(), "the end of the second card is below the screen");

    hold.release();
    holds_place(&mut harness, watched, "the row below", |harness| shows(harness, "gl-2", 131));
}

/// (f) The owner turns the wheel in the frame in which an answer that adds a row above is first
/// drawn: the row at the top edge moves by the wheel's turn, no more and no less.
#[test]
fn a_wheel_turn_as_an_answer_lands_moves_the_rows_by_the_turn() {
    let (mut harness, first) = two_cards("lists-anchor-wheel");
    let open = overview_unit(StateFilter::Open);
    let grown = rows("acme/a", [7].into_iter().chain(1..=6));
    let hold = scheduled_and_held(&mut harness, (&first, "gl-1"), &open, grown);
    scroll(&mut harness, 800.0);
    // Four rows down: on screen after both turns.
    let watched = at_top_edge(&harness, 101..=130) + 4;
    // What the turn does alone: up and back down.
    let before_turn = place(&harness, watched).expect("drawn");
    scroll(&mut harness, -150.0);
    let turn = place(&harness, watched).expect("drawn").top() - before_turn.top();
    assert!(turn > 0.0, "{turn}");
    scroll(&mut harness, 150.0);
    let before = place(&harness, watched).expect("drawn");

    hold.release();
    let key = harness.state().card("gl-1").key().cloned().expect("a key");
    // The store takes the answer on the runtime's thread: no frame passes meanwhile.
    cv_testkit::poll_until("the answer in the lists", || {
        let services = harness.state().services.as_ref().expect("made");
        let view = services.lists.view_kept(&key);
        view.is_some_and(|view| view.rows.iter().any(|row| row.number == 7))
    });
    assert!(!shows(&harness, "gl-1", 7), "no frame drew the answer yet");
    // The next frame draws the new row; the wheel turns in it, the pointer over the list since
    // the turns above.
    wheel_here(&mut harness, -150.0);
    harness.step();
    assert!(shows(&harness, "gl-1", 7), "the wheel's frame draws the answer");
    rest(&mut harness);
    assert!(shows(&harness, "gl-1", 7));
    let moved = place(&harness, watched).expect("drawn").top() - before.top();
    assert!((moved + turn).abs() <= 0.5, "moved {moved}, the turn alone {turn}");
}

/// (g) The row at the top edge leaves (a merge of the owner's): the row after it keeps its place
/// in every frame of the easing.
#[test]
fn when_the_row_at_the_top_edge_leaves_the_next_one_keeps_its_place() {
    let (mut harness, _) = two_cards("lists-anchor-top-row-leaves");
    scroll(&mut harness, 800.0);
    let top = at_top_edge(&harness, 101..=130);

    let merged = PullRequestKey {
        connection_id: "gl-2".into(),
        repository_key: "acme/b".into(),
        number: top,
    };
    let merge = Effect::State(PullRequestState::Merged);
    assert!(writes::record(harness.state_mut().services(), &merged, merge, None));
    holds_place(&mut harness, top + 1, "the row at the top edge leaving", |harness| {
        harness.state().page.leaving_for_test() == 0 && place(harness, top).is_none()
    });
}

/// The rectangle of the button whose label starts with `start`: a card's header, which collapses
/// and expands it.
fn button(harness: &Harness<'_, Scene>, start: &str) -> Rect {
    let mut buttons = harness
        .query_all_by_role(Role::Button)
        .filter(|node| node.accesskit_node().label().is_some_and(|label| label.starts_with(start)));
    buttons.next().unwrap_or_else(|| panic!("a button \"{start}…\" drawn")).rect()
}

/// The rectangle of the header of `connection_id`'s card.
fn header(harness: &Harness<'_, Scene>, connection_id: &str) -> Rect {
    button(harness, &format!("{connection_id}, "))
}

/// Below the Favorites card, three GitLab cards: `gl-1` with rows 1 and 2 of `acme/a`; `gl-2`
/// collapsed and never asked, so its body is skeleton rows, which have no identity, and its first
/// answer waits at the first hold returned; `gl-3` with rows 201 to 230 of `acme/c`. Settled,
/// `gl-1`'s next answer (row 7 above its rows) held by the second hold, then scrolled until
/// `gl-2`'s header starts 10 points above the top edge, at an offset above 0.
fn a_collapsed_card_at_the_top_edge(name: &str) -> (Harness<'static, Scene>, [Hold; 2]) {
    let open = overview_unit(StateFilter::Open);
    let opened = Hold::default();
    let first = Host::new(UnitAnswers::default().rows(&open, rows("acme/a", 1..=2)));
    let second = Host::new(UnitAnswers::default().rows(&open, Vec::new()).held(&open, &opened));
    let third = Host::new(UnitAnswers::default().rows(&open, rows("acme/c", 201..=230)));
    let mut setup = Setup::new(&[("gl-1", &first), ("gl-2", &second), ("gl-3", &third)]);
    setup.collapsed.push("gl-2".into());
    let mut harness = page_of(ListSource::Overview, Arc::new(ScratchDir::new(name)), setup, SIZE);
    settle(&mut harness);
    let grown = rows("acme/a", [7].into_iter().chain(1..=2));
    let above = scheduled_and_held(&mut harness, (&first, "gl-1"), &open, grown);
    // At the list's top its first card, the Favorites card, starts one gap below the top edge.
    let edge = button(&harness, "Favorites (").top() - GROUP_GAP;
    let below_the_edge = header(&harness, "gl-2").top() - edge;
    scroll(&mut harness, below_the_edge + 10.0);
    let top = header(&harness, "gl-2").top();
    assert!((top - (edge - 10.0)).abs() <= 0.5, "the header starts at {top}, the edge at {edge}");
    assert!(place(&harness, 2).is_none(), "the first card is above the screen");
    assert!(harness.state().card("gl-2").rows().is_none(), "the collapsed card never answered");
    (harness, [opened, above])
}

/// The owner expands `gl-2`; frame by frame until the rows drawn stand still ([`Stillness`]),
/// within [`OPENING_CAP`] frames, `gl-2`'s header keeps its rectangle, and once they rest `gl-3`'s
/// first row (201) stands lower than before, or below the screen: the card opened. `before_frame`
/// runs before each frame with its number.
fn opens_in_place(
    harness: &mut Harness<'_, Scene>,
    what: &str,
    mut before_frame: impl FnMut(&mut Harness<'_, Scene>, usize),
) {
    let before = header(harness, "gl-2");
    let below = place(harness, 201).expect("gl-3's first row drawn below the closed card");
    harness.state_mut().apply(ListAction::ToggleConnectionCard("gl-2".into()));
    let mut stillness = Stillness::default();
    for frame in 0..OPENING_CAP {
        before_frame(harness, frame);
        harness.step();
        let now = header(harness, "gl-2");
        assert!(
            is_near(now, before),
            "{what}, frame {frame}: the header at {now:?}, was at {before:?}"
        );
        if stillness.after_frame(harness) {
            let now = place(harness, 201);
            assert!(
                now.is_none_or(|now| now.top() > below.top() + 0.5),
                "{what}: gl-3's first row at {now:?}, was at {below:?}: the card did not open"
            );
            return;
        }
    }
    panic!("{what}: the rows did not stand still within {OPENING_CAP} frames");
}

/// (o) The owner opens a card whose body has no pull request rows (skeleton rows) below its header
/// at the top edge, and in a frame of the opening an answer adds a row to the card above: the
/// header moved by that row alone and is followed as it is, so it keeps its rectangle in every
/// frame until the opening rests.
#[test]
fn a_card_opening_below_its_header_at_the_top_edge_keeps_it_when_a_row_lands_above() {
    let (mut harness, [opened, above]) = a_collapsed_card_at_the_top_edge("lists-anchor-opens");
    let key = harness.state().card("gl-1").key().cloned().expect("a key");
    opens_in_place(&mut harness, "a row lands above", |harness, frame| {
        if frame != LANDING_FRAME {
            return;
        }
        above.release();
        // The store takes the answer on the runtime's thread: no frame passes meanwhile.
        cv_testkit::poll_until("the answer in the lists", || {
            let services = harness.state().services.as_ref().expect("made");
            let view = services.lists.view_kept(&key);
            view.is_some_and(|view| view.rows.iter().any(|row| row.number == 7))
        });
    });
    assert!(shows(&harness, "gl-1", 7), "the row above landed");
    opened.release();
}

/// (q) As (o), with nothing changing above: the header keeps its rectangle in every frame of the
/// card's eased opening, and the opening moves the next card's rows down. Passes before the change
/// too, by design: the header did not move, so nothing is placed.
#[test]
fn a_card_opening_below_its_header_at_the_top_edge_leaves_the_header_in_place() {
    let (mut harness, [opened, above]) =
        a_collapsed_card_at_the_top_edge("lists-anchor-opens-still");
    opens_in_place(&mut harness, "the opening alone", |_, _| {});
    opened.release();
    above.release();
}

/// (h) A repository's page, one list: an answer that adds a row above the screen moves nothing on
/// it.
#[test]
fn a_repository_page_keeps_its_place_when_a_row_comes_above() {
    let unit = repository_unit("acme/app");
    let host = Host::new(UnitAnswers::default().rows(&unit, rows("acme/app", 1..=30)));
    let dir = Arc::new(ScratchDir::new("lists-anchor-repository-page"));
    let setup = Setup::new(&[("gl", &host)]);
    let mut harness = page_of(repository_source("acme/app"), dir, setup, SIZE);
    settle(&mut harness);
    let grown = rows("acme/app", [31].into_iter().chain(1..=30));
    let hold = scheduled_and_held(&mut harness, (&host, "gl"), &unit, grown);
    scroll(&mut harness, 800.0);
    let watched = at_top_edge(&harness, 1..=30);
    assert!(watched > 1, "scrolled into the list");

    hold.release();
    holds_place(&mut harness, watched, "the added row", |harness| shows(harness, "gl", 31));
}
