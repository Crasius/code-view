//! How current each card says it is: the chip in its header, the section headers' activity, and
//! what a scheduled refresh leaves alone (plan section 3).

use std::time::Duration;

use cv_testkit::Clicks;
use egui::ViewportId;
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use review_core::http::Api;
use review_core::{ProviderKind, PullRequestSummary, WallTime};
use review_store::RepositorySections;
use time::OffsetDateTime;

use super::{Scene, harness, row, scene};
use crate::pull_request_list::pauses::Pauses;
use crate::pull_request_list::queries::{
    ConnectionQueries, ConnectionResult, Moment, card_freshness,
};
use crate::pull_request_list::toolbar::{HeaderAsks, HeaderLayout, header_tools};

const NOW: WallTime = WallTime::from_unix_millis(1_700_000_000_000);
const MINUTE: Duration = Duration::from_secs(60);

fn ago(span: Duration) -> WallTime {
    WallTime::from_unix_millis(NOW.unix_millis() - i64::try_from(span.as_millis()).unwrap())
}

fn date(at: WallTime) -> OffsetDateTime {
    at.to_date_time().unwrap()
}

/// `kind`'s card `id` with `rows`, answered `age` ago in this run.
fn card(
    id: &str,
    kind: ProviderKind,
    rows: Vec<PullRequestSummary>,
    age: Duration,
) -> ConnectionResult {
    ConnectionResult::loaded_for_test(id, kind, rows).answered_at_for_test(ago(age), false)
}

fn with_cards(cards: Vec<ConnectionResult>) -> Scene {
    Scene { queries: ConnectionQueries::of_cards_for_test(cards), ..scene(true) }
}

fn has(harness: &Harness<'_, Scene>, label: &str) -> bool {
    harness.query_by_label(label).is_some()
}

/// The section's time is the newest pull request's change on the host, not when the list was
/// checked; the card's chip says that, and the time's tooltip repeats it.
#[test]
fn a_section_names_last_activity_and_the_card_its_check_time() {
    let mut rows = vec![row(1), row(2)];
    rows[0].updated_at = Some(date(ago(180 * MINUTE)));
    rows[1].updated_at = Some(date(ago(300 * MINUTE)));
    let mut scene = with_cards(vec![card("gl", ProviderKind::GitLab, rows, 2 * MINUTE)]);
    scene.sections = Some(RepositorySections::default());
    let mut harness = harness(1300.0, scene);
    harness.run();
    assert!(has(&harness, "Last activity 3 h ago"), "the newest change among the rows");
    assert!(harness.query_by_label_contains("Updated").is_none());
    assert!(has(&harness, "gl: Checked 2 min ago"), "the card's own check time");
}

/// Azure DevOps rows carry no update time: the section says what its time is.
#[test]
fn an_azure_section_names_creation_not_activity() {
    let mut rows = vec![row(1)];
    rows[0].updated_at = None;
    rows[0].created_at = date(ago(2 * 24 * 60 * MINUTE));
    let mut scene = with_cards(vec![card("ado", ProviderKind::AzureDevOps, rows, MINUTE)]);
    scene.sections = Some(RepositorySections::default());
    let mut harness = harness(1300.0, scene);
    harness.run();
    assert!(has(&harness, "Newest created 2 d ago"));
    assert!(harness.query_by_label_contains("Last activity").is_none());
}

/// One card's refresh failed while the user's refresh of another runs: the failure stays named
/// on its card and wins the page's slot; its Retry retries that card.
#[test]
fn a_failed_card_shows_while_another_refreshes() {
    let mut failed = card("gl", ProviderKind::GitLab, vec![row(1)], 5 * MINUTE);
    failed.failed_for_test("502 Bad Gateway");
    let mut checking = card("gh", ProviderKind::GitHub, vec![row(2)], MINUTE);
    checking.loading_for_test(true);
    let scene = with_cards(vec![checking, failed]);

    let slot = card_freshness::roll_up(scene.queries.cards(), &scene.moment);
    assert!(
        matches!(slot, Some(card_freshness::CardFreshness::Failed { has_rows: true, .. })),
        "failure first: {slot:?}"
    );
    let mut harness = harness(1300.0, scene);
    harness.run_steps(3);
    assert!(has(&harness, "gl: Not updated"));
    assert!(has(&harness, "gh: Checking…"));
    assert!(has(&harness, "Updating the pull requests of gh"), "the user's refresh shows its bar");
    harness.click_at(harness.get_by_role_and_label(Role::Button, "Retry gl").rect());
    harness.run_steps(3);
    assert_eq!(harness.state().chip_asks, ["refresh gl"]);
}

/// A GitHub overview lists through the GraphQL search; its pause holds the card, which says so
/// with the time left and offers "Retry now" for that origin.
#[test]
fn a_card_held_by_the_graphql_pause_says_waiting_with_the_time() {
    let mut scene = with_cards(vec![card("gh", ProviderKind::GitHub, vec![row(1)], 3 * MINUTE)]);
    scene.moment = Moment::at(NOW).holding("gh", Api::GraphQl, 5 * MINUTE);
    let mut harness = harness(1300.0, scene);
    harness.run();
    assert!(harness.query_by_label_contains("gh: Waiting for GitHub · 5 min").is_some());
    harness.click_at(harness.get_by_role_and_label(Role::Button, "Retry now gh").rect());
    harness.run();
    assert_eq!(harness.state().chip_asks, ["resume https://gh.example.com"]);

    // A REST pause does not hold the search.
    harness.state_mut().moment = Moment::at(NOW).holding("gh", Api::Rest, 5 * MINUTE);
    harness.run();
    assert!(has(&harness, "gh: Checked 3 min ago"));
}

/// Regression (review of prl-list-races): a card with the rows of one unit while a pause holds the
/// other kept its skeleton's height with a skeleton that shimmered for the whole pause. It keeps
/// the height with the still "Waiting" note and placeholder rows held still: nothing below moves
/// up, and no frame is asked for the sweep.
#[test]
fn a_card_a_pause_holds_in_part_keeps_its_height_and_holds_still() {
    use super::super::{GROUP_GAP, HEADER_HEIGHT, SKELETON_HEIGHT};
    let held = card("gl", ProviderKind::GitLab, vec![row(1)], 3 * MINUTE).unanswered_for_test();
    let below = card("gh", ProviderKind::GitHub, vec![row(2)], MINUTE);
    let mut scene = with_cards(vec![held, below]);
    scene.pauses = Pauses::of_test("gl", Api::Rest);
    scene.moment = Moment::at(NOW).holding("gl", Api::Rest, 5 * MINUTE);
    let mut harness = harness(1300.0, scene);
    harness.run();
    let waiting = "Waiting for GitLab to accept requests again";
    assert!(harness.query_by_label_contains(waiting).is_some(), "the still note");
    // The chips of the two cards' headers.
    let top = |label: &str| harness.get_by_label_contains(label).rect().top();
    let (held_top, below_top) = (top("gl: Waiting for GitLab"), top("gh: Checked"));
    assert!(
        below_top - held_top >= HEADER_HEIGHT + SKELETON_HEIGHT + GROUP_GAP,
        "not shorter than its skeleton: {held_top} {below_top}"
    );
    let delay = harness.output().viewport_output[&ViewportId::ROOT].repaint_delay;
    assert!(delay > Duration::from_millis(1), "no sweep asks for frames: {delay:?}");
}

/// Rows from this computer's copy of an earlier run say so, with their age.
#[test]
fn a_saved_card_says_saved_with_its_age() {
    let saved = ConnectionResult::loaded_for_test("gl", ProviderKind::GitLab, vec![row(1)])
        .answered_at_for_test(ago(180 * MINUTE), true);
    let mut harness = harness(1300.0, with_cards(vec![saved]));
    harness.run();
    assert!(has(&harness, "gl: Saved 3 h ago"));
    assert!(has(&harness, "Refresh gl"), "a click checks it");
}

/// A scheduled refresh changes nothing on screen until its answer lands: no "Checking", no bar,
/// no waiting edge, and no frame asked for while it runs. One the user asked for shows all three.
#[test]
fn a_scheduled_refresh_shows_no_bar_and_no_checking() {
    let mut harness = harness(
        1300.0,
        with_cards(vec![card("gl", ProviderKind::GitLab, vec![row(1)], 2 * MINUTE)]),
    );
    harness.run();
    harness.state_mut().queries.cards_mut()[0].loading_for_test(false);
    // Settles: `run` fails when a frame keeps asking for the next.
    harness.run();
    assert!(has(&harness, "gl: Checked 2 min ago"));
    assert!(harness.query_by_label_contains("Checking").is_none());
    assert!(harness.query_by_label_contains("Updating the pull requests").is_none());
    assert!(harness.query_by_label_contains("waits for the list's refresh").is_none());

    harness.state_mut().queries.cards_mut()[0].loading_for_test(true);
    harness.run_steps(3);
    assert!(has(&harness, "gl: Checking…"));
    assert!(has(&harness, "Updating the pull requests of gl"));
    assert!(harness.query_by_label_contains("waits for the list's refresh").is_some());
}

/// The page header's tools with `slot` in their freshness slot, `compact` as at narrow widths,
/// and what they asked for.
struct Tools {
    slot: Option<card_freshness::CardFreshness>,
    compact: bool,
    asks: HeaderAsks,
}

fn page_slot(
    slot: Option<card_freshness::CardFreshness>,
    compact: bool,
) -> Harness<'static, Tools> {
    Harness::builder()
        .with_size([1200.0, 60.0])
        .with_context_setup(cv_base::theme::fonts::install)
        .build_ui_state(
            |ui, state: &mut Tools| {
                let layout = HeaderLayout {
                    compact_status: state.compact,
                    ..HeaderLayout::plan(
                        ui.available_width(),
                        120.0,
                        300.0,
                        false,
                        cv_widgets::freshness::width(ui.ctx()),
                    )
                };
                let mut asks = HeaderAsks::default();
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    header_tools(
                        ui,
                        layout,
                        ("Pull requests", state.slot.as_ref()),
                        None,
                        &mut asks,
                    );
                });
                state.asks.wants_refresh |= asks.wants_refresh;
                if asks.resume.is_some() {
                    state.asks.resume = asks.resume;
                }
            },
            Tools { slot, compact, asks: HeaderAsks::default() },
        )
}

/// The page's slot shows the oldest answer among its cards; under a pause its "Retry now" lets go
/// of the paused origin.
#[test]
fn the_page_slot_shows_the_oldest_answer() {
    // The leased cards' oldest answer; the collapsed card's older one is not what the user sees.
    let cards = [
        card("gl", ProviderKind::GitLab, vec![row(1)], 2 * MINUTE).leased_for_test(),
        card("gh", ProviderKind::GitLab, vec![row(2)], 10 * MINUTE).leased_for_test(),
        card("ado", ProviderKind::AzureDevOps, vec![row(3)], 4 * MINUTE).leased_for_test(),
        card("collapsed", ProviderKind::GitLab, vec![row(4)], 30 * MINUTE),
    ];
    let mut harness = page_slot(card_freshness::page_slot(&cards, &Moment::at(NOW)), false);
    harness.run();
    assert!(harness.query_by_label("Pull requests: Checked 10 min ago").is_some());

    let held = [card("gh", ProviderKind::GitHub, vec![row(1)], 3 * MINUTE).leased_for_test()];
    let moment = Moment::at(NOW).holding("gh", Api::GraphQl, 5 * MINUTE);
    harness.state_mut().slot = card_freshness::page_slot(&held, &moment);
    harness.run();
    harness.click_at(harness.get_by_role_and_label(Role::Button, "Retry now Pull requests").rect());
    harness.run();
    assert_eq!(harness.state().asks.resume.as_deref(), Some("https://gh.example.com"));
    assert!(!harness.state().asks.wants_refresh);
}

/// A card without rows that loads nothing (collapsed, off screen, without a provider) has no
/// state: the page's slot, here the narrow window's mark, names the checked card and stays still.
#[test]
fn an_unloaded_card_leaves_the_page_slot_to_the_checked_one() {
    let idle =
        ConnectionResult::loaded_for_test("gh", ProviderKind::GitHub, Vec::new()).without_rows();
    assert_eq!(card_freshness::of(&idle, &Moment::at(NOW)), None, "no load runs");
    let checked = card("gl", ProviderKind::GitLab, vec![row(1)], 3 * MINUTE).leased_for_test();
    let cards = [idle, checked];
    let mut harness = page_slot(card_freshness::page_slot(&cards, &Moment::at(NOW)), true);
    // Settles: `run` fails when a frame keeps asking for the next, as a spinner does.
    harness.run();
    let label = "Pull requests: Checked 3 min ago";
    harness.get_by_role_and_label(Role::Button, label);
    assert!(harness.query_by_label_contains("Loading").is_none());
}

/// Regression (review of prl-schedule, finding 18): a card nobody leases shares a unit with a kept
/// list our quota guard holds; its "slowed" with its own old age won the page's slot over the
/// leased cards' fresh "Checked", and a click on it asked nothing. While a leased card has a state,
/// an unleased card's "slowed" stays out of the slot as its age does; a set of that card alone (the
/// collapsed lane) still says it.
#[test]
fn an_unleased_cards_slowed_leaves_the_slot_to_the_leased_ones() {
    let leased = card("gl", ProviderKind::GitLab, vec![row(1)], MINUTE).leased_for_test();
    let slowed = card("repo", ProviderKind::GitLab, vec![row(2)], 47 * MINUTE)
        .slowed_for_test(NOW.plus(55 * MINUTE));
    let moment = Moment::at(NOW);
    let both = card_freshness::roll_up([&leased, &slowed], &moment);
    assert!(
        matches!(both, Some(card_freshness::CardFreshness::Checked { age, .. }) if age == MINUTE),
        "the leased card's age: {both:?}"
    );
    let alone = card_freshness::roll_up([&slowed], &moment);
    assert!(
        matches!(alone, Some(card_freshness::CardFreshness::Slowed { .. })),
        "alone it says slowed: {alone:?}"
    );
    // The page's slot names an age only from a leased card (finding 21 over finding 18's "a slot
    // with only that card still says it"): an unleased card's "slowed" alone leaves it empty.
    let slot = card_freshness::page_slot([&slowed], &moment);
    assert!(slot.is_none(), "the page's slot with only the unleased slowed card: {slot:?}");
}

/// Regression (review of prl-schedule's fix rounds, finding 6): a card nobody leases (collapsed)
/// whose host paused named "Waiting for GitHub" in the page's slot over the leased cards' fresh
/// "Checked", and its "Retry now" and F5 asked nothing, since only leased cards load. The slot
/// counts a pause, as an age, only from a leased card; the lane's roll-up still says it.
#[test]
fn the_page_slot_names_no_pause_of_a_card_nobody_leases() {
    let collapsed = card("gh", ProviderKind::GitHub, vec![row(1)], 180 * MINUTE);
    let open = card("gl", ProviderKind::GitLab, vec![row(2)], MINUTE).leased_for_test();
    let moment = Moment::at(NOW).holding("gh", Api::GraphQl, 20 * MINUTE);
    let slot = card_freshness::page_slot([&collapsed, &open], &moment);
    assert!(
        matches!(slot, Some(card_freshness::CardFreshness::Checked { age, .. }) if age == MINUTE),
        "the leased card's state: {slot:?}"
    );
    let alone = card_freshness::page_slot([&collapsed], &moment);
    assert!(alone.is_none(), "no leased card, no pause: {alone:?}");
    let lane = card_freshness::roll_up([&collapsed, &open], &moment);
    assert!(
        matches!(lane, Some(card_freshness::CardFreshness::Waiting { .. })),
        "a lane's roll-up still names the pause: {lane:?}"
    );
}
