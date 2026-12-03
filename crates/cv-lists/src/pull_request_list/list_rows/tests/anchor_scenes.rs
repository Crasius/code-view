//! The scroll anchor (`list_rows/scroll/anchor.rs`) where a row changes its order by itself and
//! where the owner changes the order: scenes whose rows the tests set directly, scrolled by the
//! wheel, the rows' rectangles and the scroll offset checked frame by frame.

use super::*;

/// The top of a card's first row in the list's content: the gap above the card and its header.
const FIRST_ROW: f32 = super::super::GROUP_GAP + super::super::HEADER_HEIGHT;
/// A repository's section header.
const SECTION: f32 = super::super::cards::sections::SECTION_HEIGHT;
/// The top of a card's first row under its first section header.
const FIRST_SECTION_ROW: f32 = FIRST_ROW + SECTION;
/// Where the sections of `acme/one` and `acme/two` end in [`sectioned_card`].
const AFTER_TWO: f32 = FIRST_SECTION_ROW + 10.0 * ROW_HEIGHT + SECTION + 10.0 * ROW_HEIGHT;
/// Frames without a move that make the rows still: our number, past the wheel's smoothing.
const STILL_FRAMES: usize = 30;
/// Frames a change is watched for after it: our number, past any easing it starts.
const WATCHED_FRAMES: usize = 8;
/// Frames stepped after an owner's change: the frame that shows it and the one after, in which a
/// follow of the row at the top edge would show.
const OWNER_FRAMES: usize = 2;
/// Frames [`rest`] steps at most: our number, far past the wheel's smoothing.
const REST_CAP: usize = 600;

/// Whether the rows drawn stood still, fed once after each frame: true once they kept their
/// rectangles for [`STILL_FRAMES`] frames. Shared with the page's anchor tests, which step by real
/// time.
#[derive(Default)]
pub(in crate::pull_request_list) struct Stillness {
    last: Vec<Rect>,
    still: usize,
}

impl Stillness {
    pub(in crate::pull_request_list) fn after_frame<S>(
        &mut self,
        harness: &Harness<'_, S>,
    ) -> bool {
        let drawn: Vec<Rect> =
            harness.query_all_by_role(Role::Link).map(|node| node.rect()).collect();
        self.still = if drawn == self.last { self.still + 1 } else { 0 };
        self.last = drawn;
        self.still == STILL_FRAMES
    }
}

/// Row `number` of `repository`.
fn of(repository: &str, number: u64) -> PullRequestSummary {
    PullRequestSummary { repository_key: repository.into(), ..row(number) }
}

/// Rows `numbers` of `group/app`.
fn rows(numbers: impl IntoIterator<Item = u64>) -> Vec<PullRequestSummary> {
    numbers.into_iter().map(row).collect()
}

/// The scene with one GitLab card, `gl`, of `rows`.
fn card(rows: Vec<PullRequestSummary>) -> Scene {
    let mut scene = scene(true);
    scene.queries = ConnectionQueries::loaded_for_test("gl", ProviderKind::GitLab, rows);
    scene
}

/// The card `gl` lists `rows` from the next frame on, as when an answer landed.
fn relist(harness: &mut Harness<'_, Scene>, rows: Vec<PullRequestSummary>) {
    harness.state_mut().queries =
        ConnectionQueries::loaded_for_test("gl", ProviderKind::GitLab, rows);
}

/// Row `number`'s rectangle on screen, while it is drawn.
fn place(harness: &Harness<'_, Scene>, number: u64) -> Option<Rect> {
    let label = format!("{number} Change {number}");
    harness.query_by_role_and_label(Role::Link, &label).map(|node| node.rect())
}

/// The rectangles of rows `numbers`, while drawn.
fn places(
    harness: &Harness<'_, Scene>,
    numbers: std::ops::RangeInclusive<u64>,
) -> Vec<Option<Rect>> {
    numbers.map(|number| place(harness, number)).collect()
}

/// Steps until the rows drawn stood still ([`Stillness`]).
fn rest(harness: &mut Harness<'_, Scene>) {
    let mut stillness = Stillness::default();
    for _ in 0..REST_CAP {
        harness.step();
        if stillness.after_frame(harness) {
            return;
        }
    }
    panic!("the rows did not stand still");
}

/// Scrolls with the wheel from the list's top until what starts at `top` in the content starts
/// `into` points above the viewport's top edge.
fn scroll_to(harness: &mut Harness<'_, Scene>, top: f32, into: f32) {
    assert_eq!(harness.state().offset, 0.0, "from the top");
    harness.hover_at(pos2(640.0, 300.0));
    harness.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, -(top + into)),
        phase: egui::TouchPhase::Move,
        modifiers: egui::Modifiers::NONE,
        source: egui::MouseWheelSource::Wheel,
    });
    rest(harness);
    let offset = harness.state().offset;
    assert!((offset - (top + into)).abs() <= 0.5, "scrolled to {offset}, not {}", top + into);
}

/// For [`WATCHED_FRAMES`] frames: `numbers` keep their rectangles, and the offset is `offset`.
fn holds(
    harness: &mut Harness<'_, Scene>,
    numbers: std::ops::RangeInclusive<u64>,
    offset: f32,
    what: &str,
) {
    let before = places(harness, numbers.clone());
    assert!(before.iter().all(Option::is_some), "{what}: the rows are drawn");
    for frame in 0..WATCHED_FRAMES {
        harness.step();
        assert_eq!(places(harness, numbers.clone()), before, "{what}, frame {frame}: the rows");
        assert_eq!(harness.state().offset, offset, "{what}, frame {frame}: the offset");
    }
}

/// (i) Row 12 is at the top edge, the rows below it on screen; an answer gives it the newest
/// activity, so it sorts to the card's first place. The rows below it stay where they are in every
/// frame from the landing on, and the offset does not follow row 12 up the card.
#[test]
fn a_row_at_the_top_edge_that_sorts_to_the_top_leaves_the_rows_below_in_place() {
    let mut harness = harness(1300.0, card(rows(1..=30)));
    harness.run();
    scroll_to(&mut harness, FIRST_ROW + 11.0 * ROW_HEIGHT, 20.0);
    let offset = harness.state().offset;
    let below = places(&harness, 13..=17);
    assert!(below.iter().all(Option::is_some), "the rows are drawn");

    relist(&mut harness, rows([12].into_iter().chain(1..=11).chain(13..=30)));
    harness.step();
    assert_eq!(places(&harness, 13..=17), below, "the landing frame");
    holds(&mut harness, 13..=17, offset, "after the landing");
}

/// (j) As (i), with two rows added above in the same answer: the rows below row 12 stay where they
/// are, so the added rows' height is taken up and row 12's way is not.
#[test]
fn a_row_that_sorts_to_the_top_with_rows_added_above_leaves_the_rows_below_in_place() {
    let mut harness = harness(1300.0, card(rows(1..=30)));
    harness.run();
    scroll_to(&mut harness, FIRST_ROW + 11.0 * ROW_HEIGHT, 20.0);
    let offset = harness.state().offset;
    let below = places(&harness, 13..=17);
    assert!(below.iter().all(Option::is_some), "the rows are drawn");

    relist(&mut harness, rows([12, 31, 32].into_iter().chain(1..=11).chain(13..=30)));
    harness.step();
    assert_eq!(places(&harness, 13..=17), below, "the landing frame");
    holds(&mut harness, 13..=17, offset + 2.0 * ROW_HEIGHT, "after the landing");
}

/// Sections in the order of their first rows: `acme/one` 1 to 10, `acme/two` 11 to 20, then
/// `middle`, then `acme/four` 23 to 40.
fn sectioned_card(middle: &[PullRequestSummary]) -> Vec<PullRequestSummary> {
    let mut rows: Vec<_> = (1..=10).map(|number| of("acme/one", number)).collect();
    rows.extend((11..=20).map(|number| of("acme/two", number)));
    rows.extend_from_slice(middle);
    rows.extend((23..=40).map(|number| of("acme/four", number)));
    rows
}

/// (k) Grouped by repository, the two rows of `acme/three` are at the top edge; an answer gives
/// row 21 the newest activity, and the section moves up to the card's top as a block: its two rows
/// keep their place. Passes before the change too, by design: the other side of (i).
#[test]
fn a_section_at_the_top_edge_that_moves_up_as_a_block_keeps_its_place() {
    let three = [of("acme/three", 21), of("acme/three", 22)];
    let mut scene = card(sectioned_card(&three));
    scene.sections = Some(RepositorySections::default());
    let mut harness = harness(1300.0, scene);
    harness.run();
    scroll_to(&mut harness, AFTER_TWO + SECTION, 20.0);
    let offset = harness.state().offset;
    let section = places(&harness, 21..=22);
    assert!(section.iter().all(Option::is_some), "the rows are drawn");

    let mut moved = vec![three[0].clone()];
    moved.extend(sectioned_card(&three[1..]));
    relist(&mut harness, moved);
    harness.step();
    assert_eq!(places(&harness, 21..=22), section, "the landing frame");
    assert!(harness.state().offset < offset, "the offset follows the section up");
    let offset = harness.state().offset;
    holds(&mut harness, 21..=22, offset, "after the landing");
}

/// (l) The closed section `acme/three`'s header is at the top edge at an offset above 0. The
/// section opens, and then a new first row of it lands below its header: the header keeps its
/// rectangle in every frame. Passes before the change too, by design: the row at the top edge did
/// not move, so nothing is placed ("never weaken" in the anchor's module doc).
#[test]
fn what_opens_or_lands_below_a_header_at_the_top_edge_leaves_the_header_in_place() {
    let three: Vec<_> = (41..=44).map(|number| of("acme/three", number)).collect();
    let key = SectionKey {
        card: SectionCard::Connection,
        connection_id: "gl".into(),
        repository_key: "acme/three".into(),
    };
    let mut sections = RepositorySections::default();
    sections.toggle(key.clone());
    let mut scene = card(sectioned_card(&three));
    scene.sections = Some(sections);
    let mut harness = harness(1300.0, scene);
    harness.run();
    let header = |harness: &Harness<'_, Scene>, state: &str| {
        let label = format!("acme/three, {state}");
        harness.query_by_role_and_label(Role::Button, &label).map(|node| node.rect())
    };
    // The closed header starts 10 points above the edge.
    let edge = place(&harness, 1).expect("drawn").top() - FIRST_SECTION_ROW;
    scroll_to(&mut harness, AFTER_TWO, 10.0);
    let closed = header(&harness, "4 pull requests, collapsed").expect("the closed header");
    assert!((closed.top() - (edge - 10.0)).abs() <= 0.5, "{closed:?}, the edge at {edge}");
    assert!(harness.state().offset > 0.0);

    if let Some(sections) = harness.state_mut().sections.as_mut() {
        sections.toggle(key);
    }
    for frame in 0..WATCHED_FRAMES {
        harness.step();
        let open = header(&harness, "4 pull requests, expanded");
        assert_eq!(open, Some(closed), "the section opens, frame {frame}");
    }
    assert!(place(&harness, 41).is_some(), "its rows show below it");

    let mut landed = vec![of("acme/three", 45)];
    landed.extend(three);
    relist(&mut harness, sectioned_card(&landed));
    for frame in 0..WATCHED_FRAMES {
        harness.step();
        let open = header(&harness, "5 pull requests, expanded");
        assert_eq!(open, Some(closed), "a new first row lands, frame {frame}");
    }
}

/// Two GitLab cards: `gl-1` with rows 1 to 6 of `acme/one`, `gl-2` with rows 101 to 140, those of
/// even numbers of `acme/three`, the others of `acme/two`.
fn two_cards() -> Scene {
    let first = (1..=6).map(|number| of("acme/one", number)).collect();
    let second = (101..=140)
        .map(|number| of(if number % 2 == 0 { "acme/three" } else { "acme/two" }, number))
        .collect();
    let mut scene = scene(true);
    scene.queries = ConnectionQueries::of_cards_for_test(vec![
        ConnectionResult::loaded_for_test("gl-1", ProviderKind::GitLab, first),
        ConnectionResult::loaded_for_test("gl-2", ProviderKind::GitLab, second),
    ]);
    scene
}

/// Scrolled so that row 120 of the second card is at the top edge.
fn into_the_second_card(scene: Scene) -> Harness<'static, Scene> {
    let mut harness = harness(1300.0, scene);
    harness.run();
    // Below the first card, its gap and the second card's header, 19 rows down.
    let top = FIRST_ROW + 6.0 * ROW_HEIGHT + FIRST_ROW + 19.0 * ROW_HEIGHT;
    scroll_to(&mut harness, top, 20.0);
    harness
}

/// (m) The owner groups the rows by repository: the list keeps its offset, as before the anchor,
/// rather than following row 120 to its place in its section.
#[test]
fn grouping_by_repository_keeps_the_offset() {
    let mut harness = into_the_second_card(two_cards());
    let offset = harness.state().offset;
    harness.state_mut().sections = Some(RepositorySections::default());
    harness.run_steps(OWNER_FRAMES);
    assert_eq!(harness.state().offset, offset);
}

/// (n) The Favorites lane is hidden, so starred repositories' rows lead each card: the owner stars
/// `acme/three`, whose rows are above the screen and on it. The list keeps its offset, rather than
/// following row 120 up the card.
#[test]
fn a_star_keeps_the_offset() {
    let mut scene = two_cards();
    scene.lifts_favorites = true;
    let mut harness = into_the_second_card(scene);
    let offset = harness.state().offset;
    let at_edge = place(&harness, 120);
    assert!(at_edge.is_some(), "row 120 is at the top edge");
    harness.state_mut().favorites.toggle("gl-2", "acme/three");
    harness.run_steps(OWNER_FRAMES);
    // The starred rows lead the card, so row 120 went up the card, off the screen.
    assert_ne!(place(&harness, 120), at_edge, "the star reorders the card");
    assert_eq!(harness.state().offset, offset);
}

/// Card `gl` of rows 1 to 60, scrolled so that row 12 starts 20 points above the top edge.
fn at_row_twelve() -> Harness<'static, Scene> {
    let mut harness = harness(1300.0, card(rows(1..=60)));
    harness.run();
    scroll_to(&mut harness, FIRST_ROW + 11.0 * ROW_HEIGHT, 20.0);
    assert!(place(&harness, 41).is_none(), "the screen ends above row 41");
    harness
}

/// Row 12 sorts to the card's first place and two rows come above, while every kept row below
/// row 13 leaves: the two rows still found moved differently, so neither counts and the offset
/// stays.
#[test]
fn a_row_that_moved_alone_with_the_last_found_row_moving_otherwise_places_nothing() {
    let mut harness = at_row_twelve();
    let offset = harness.state().offset;

    relist(&mut harness, rows([12, 61, 62].into_iter().chain(1..=11).chain([13]).chain(41..=60)));
    for frame in 0..WATCHED_FRAMES {
        harness.step();
        assert_eq!(harness.state().offset, offset, "frame {frame}: the offset");
    }
}

/// Two rows come above, and every kept row but row 12 leaves: the only row found is followed, so
/// it keeps its rectangle.
#[test]
fn the_only_kept_row_found_keeps_its_place() {
    let mut harness = at_row_twelve();
    let offset = harness.state().offset;
    let twelve = place(&harness, 12);

    relist(&mut harness, rows([61, 62].into_iter().chain(1..=12).chain(41..=60)));
    harness.step();
    assert_eq!(place(&harness, 12), twelve, "the landing frame");
    holds(&mut harness, 12..=12, offset + 2.0 * ROW_HEIGHT, "after the landing");
}
