use std::time::Duration;

use cv_base::theme::{self, motion};
use egui::{Event, Modifiers, PointerButton, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use review_store::ThemePreference;

use super::{ICON_WIDTH, show_icon};
use crate::freshness::{ChipAction, Freshness, HEIGHT};

const NAME: &str = "Overview";
const EXACT: &str = "30 Nov 2026, 21:40 UTC";

/// One mark and what it answered.
struct Scene {
    freshness: Freshness<'static>,
    picked: Vec<ChipAction>,
}

fn mark(freshness: Freshness<'static>) -> Harness<'static, Scene> {
    let mut harness = Harness::builder()
        .with_size([200.0, 200.0])
        .with_context_setup(|ctx| {
            theme::fonts::install(ctx);
            theme::activate(ctx, ThemePreference::Light);
            motion::set_reduced(ctx, true);
        })
        .build_ui_state(
            |ui, scene: &mut Scene| {
                scene.picked.extend(show_icon(ui, NAME, &scene.freshness));
            },
            Scene { freshness, picked: Vec::new() },
        );
    harness.run_steps(3);
    harness
}

/// Clicks the square mark named `label` with `role` and returns what it answered.
fn click(harness: &mut Harness<'static, Scene>, role: Role, label: &str) -> Vec<ChipAction> {
    let rect = harness.get_by_role_and_label(role, label).rect();
    assert_eq!(rect.size(), egui::vec2(ICON_WIDTH, HEIGHT), "{label}: one square");
    for pressed in [true, false] {
        harness.event(Event::PointerButton {
            pos: rect.center(),
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
    }
    harness.run_steps(3);
    std::mem::take(&mut harness.state_mut().picked)
}

/// A failure is a button named after its words that retries; its tooltip gives the words, then
/// the chip's own tooltip.
#[test]
fn a_failed_mark_is_a_button_that_retries() {
    let mut harness = mark(Freshness::Failed {
        has_rows: true,
        message: "the server did not answer",
        age: Some(Duration::from_mins(14)),
        next_try: None,
    });
    let label = "Overview: Not updated";
    let rect = harness.get_by_role_and_label(Role::Button, label).rect();
    harness.hover_at(rect.center());
    harness.run_steps(8);
    let tooltip = "Not updated\nThe last refresh failed: the server did not answer.";
    assert!(harness.query_by_label_contains(tooltip).is_some(), "the words, then why");
    assert_eq!(click(&mut harness, Role::Button, label), [ChipAction::Retry]);
}

/// A pause offers its first action, "Retry now".
#[test]
fn a_waiting_mark_retries_now() {
    let mut harness = mark(Freshness::Waiting {
        host: "GitHub",
        until: Duration::from_secs(42),
        at: "22:14",
        age: None,
    });
    let label = "Overview: Waiting for GitHub · 42 s";
    assert_eq!(click(&mut harness, Role::Button, label), [ChipAction::RetryNow]);
}

/// A checked list's mark refreshes, as the chip's only word does.
#[test]
fn a_checked_mark_refreshes() {
    let mut harness = mark(Freshness::Checked { age: Duration::from_mins(3), exact: EXACT });
    let label = "Overview: Checked 3 min ago";
    assert_eq!(click(&mut harness, Role::Button, label), [ChipAction::Refresh]);
}

/// A state without an action is a status, and a click on it asks nothing.
#[test]
fn a_checking_mark_is_a_status_without_an_action() {
    let mut harness = mark(Freshness::Checking { host: "GitHub" });
    assert!(harness.query_all_by_role(Role::Button).next().is_none());
    assert_eq!(click(&mut harness, Role::Status, "Overview: Checking…"), Vec::<ChipAction>::new());
}

/// Loading spins: a status whose frames keep asking for the next while it is drawn; with reduced
/// motion its notch stands still.
#[test]
fn a_loading_mark_spins() {
    let mut harness = mark(Freshness::Loading { done: 0, of: 1, pending: &[] });
    assert!(harness.query_all_by_role(Role::Button).next().is_none());
    assert_eq!(click(&mut harness, Role::Status, "Overview: Loading…"), Vec::<ChipAction>::new());
    assert!(harness.try_run().is_ok(), "reduced motion: a still notch");
    motion::set_reduced(&harness.ctx, false);
    assert!(harness.try_run().is_err(), "the spinner turns");
}
