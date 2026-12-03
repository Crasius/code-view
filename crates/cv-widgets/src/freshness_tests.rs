use std::time::Duration;

use cv_base::platform::FontSources;
use cv_base::theme::{self, motion, style};
use egui::{
    Align, Color32, Context, Event, FontFamily, FontId, Layout, Modifiers, PointerButton, RawInput,
    Rect, Role, ViewportId, vec2,
};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use review_store::ThemePreference;

use super::slot::{Measured, all_fixed_texts, fixed_texts, memory_id, text_width};
use super::words::{Mark, parts};
use super::{
    ChipAction, FailedSource, Freshness, HEIGHT, Label, Next, SourceAction, label_and_mark,
    precedence, roll_up, show, show_compact, state_suffix, width,
};

const NAME: &str = "Overview";
/// Frames the pointer rests before a tooltip is looked for: two simulated seconds at kittest's
/// quarter second a frame, several times the tooltip delay.
const HOVER_FRAMES: usize = 8;
const EXACT: &str = "30 Nov 2026, 21:40 UTC";

/// One chip and what it answered.
struct Scene {
    freshness: Freshness<'static>,
    picked: Vec<ChipAction>,
    /// Where the slot starts and where what the chip took ends.
    slot: (f32, f32),
    /// Draws a widget before the chip, as a badge that appears in a card header.
    has_badge: bool,
}

fn chip(freshness: Freshness<'static>) -> Harness<'static, Scene> {
    chip_in(freshness, theme::fonts::install)
}

/// The app's fonts with egui's bundled monospace face as the proportional family: wider than
/// every platform's UI font.
fn wide_fonts(ctx: &Context) {
    let mut fonts = theme::fonts::definitions(&FontSources::default());
    let monospace = fonts.families[&FontFamily::Monospace].clone();
    fonts.families.insert(FontFamily::Proportional, monospace);
    ctx.set_fonts(fonts);
}

/// [`chip`] with the fonts `install` sets.
fn chip_in(freshness: Freshness<'static>, install: fn(&Context)) -> Harness<'static, Scene> {
    let scene = Scene { freshness, picked: Vec::new(), slot: (0.0, 0.0), has_badge: false };
    let mut harness = Harness::builder()
        .with_size([640.0, 420.0])
        .with_context_setup(move |ctx| {
            install(ctx);
            theme::activate(ctx, ThemePreference::Light);
            motion::set_reduced(ctx, true);
        })
        .build_ui_state(
            |ui, scene: &mut Scene| {
                ui.horizontal(|ui| {
                    if scene.has_badge {
                        ui.label("New");
                    }
                    let start = ui.cursor().min.x;
                    if let Some(action) = show(ui, NAME, &scene.freshness) {
                        scene.picked.push(action);
                    }
                    scene.slot = (start, ui.min_rect().right());
                });
            },
            scene,
        );
    harness.run();
    harness
}

fn click(harness: &mut Harness<'static, Scene>, rect: Rect) {
    for pressed in [true, false] {
        harness.event(Event::PointerButton {
            pos: rect.center(),
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
    }
    harness.run();
}

/// Clicks the button named `label` and returns what the chip answered.
fn press(harness: &mut Harness<'static, Scene>, label: &str) -> Vec<ChipAction> {
    let rect = harness.get_by_role_and_label(Role::Button, label).rect();
    click(harness, rect);
    std::mem::take(&mut harness.state_mut().picked)
}

/// The tooltip shown while the pointer rests on the button or status named `label`.
fn tooltip_of(harness: &mut Harness<'static, Scene>, label: &str, tooltip: &str) -> bool {
    let rect = harness.get_by_label(label).rect();
    harness.hover_at(rect.center());
    harness.run_steps(HOVER_FRAMES);
    harness.query_by_label(tooltip).is_some()
}

fn status(harness: &Harness<'static, Scene>, label: &str) -> Rect {
    harness.get_by_role_and_label(Role::Status, label).rect()
}

const FAILED_SOURCES: &[FailedSource<'static>] = &[
    FailedSource {
        name: "contoso/app",
        message: "timed out",
        age: Some(Duration::from_hours(3)),
        action: SourceAction::Retry,
    },
    FailedSource {
        name: "fabrikam",
        message: "SSO required",
        age: None,
        action: SourceAction::Authorize,
    },
    FailedSource {
        name: "octo/gone",
        message: "not found",
        age: None,
        action: SourceAction::RemoveStar,
    },
    FailedSource {
        name: "acme/tools",
        message: "unsupported answer",
        age: None,
        action: SourceAction::None,
    },
];

/// One of every state of plan section 3, with the chip's words and its action buttons.
fn every_state() -> Vec<(Freshness<'static>, &'static str, &'static [&'static str])> {
    vec![
        (
            Freshness::SignInNeeded { host: "GitHub", message: "Bad credentials", age: None },
            "Sign-in needed",
            &["Fix Overview"],
        ),
        (
            Freshness::NeedsSso { host: "GitHub", org: "contoso", age: None },
            "Needs SSO for contoso",
            &["Authorize Overview"],
        ),
        (
            Freshness::NotFound {
                repository: "octo/gone",
                host: "GitHub",
                on_repository_page: false,
            },
            "Repository not found",
            &["Remove star Overview", "Open repositories Overview"],
        ),
        (
            Freshness::NotFound {
                repository: "octo/gone",
                host: "GitHub",
                on_repository_page: true,
            },
            "Repository not found",
            &["Open repositories Overview"],
        ),
        (
            Freshness::Failed { has_rows: false, message: "timed out", age: None, next_try: None },
            "Not loaded",
            &["Retry Overview"],
        ),
        (
            Freshness::Failed {
                has_rows: true,
                message: "timed out",
                age: Some(Duration::from_mins(14)),
                next_try: None,
            },
            "Not updated",
            &["Retry Overview"],
        ),
        (
            Freshness::PartlyFailed { failed: 2, of: 5, sources: FAILED_SOURCES, can_retry: true },
            "2 of 5 not updated",
            &["Show Overview"],
        ),
        (
            Freshness::Waiting {
                host: "Azure DevOps",
                until: Duration::from_secs(845),
                at: "22:14",
                age: None,
            },
            "Waiting for Azure DevOps · 15 min",
            &["Retry now Overview"],
        ),
        (Freshness::Loading { done: 0, of: 1, pending: &["contoso"] }, "Loading…", &[]),
        (Freshness::Loading { done: 2, of: 5, pending: &["a", "b", "c"] }, "Loading 2 of 5", &[]),
        (Freshness::Checking { host: "GitHub" }, "Checking…", &[]),
        (
            Freshness::Saved { age: Duration::from_hours(72), exact: EXACT, next: Next::WhenShown },
            "Saved 3 d ago",
            &["Refresh Overview"],
        ),
        (
            Freshness::Slowed { age: Duration::from_mins(14), host: "GitHub", until: "22:30" },
            "Checked 14 min ago · slowed",
            &["Refresh Overview"],
        ),
        (
            Freshness::Checked { age: Duration::from_secs(20), exact: EXACT },
            "Checked just now",
            &["Refresh Overview"],
        ),
    ]
}

/// Every state says its words as "{name}: {words}" and offers its actions as buttons of their
/// own, named "{action} {name}"; nothing else on the chip is a button.
#[test]
fn every_state_names_its_words_and_its_actions() {
    for (freshness, words, actions) in every_state() {
        let harness = chip(freshness);
        status(&harness, &format!("{NAME}: {words}"));
        for action in actions {
            harness.get_by_role_and_label(Role::Button, action);
        }
        let buttons = harness.query_all_by_role(Role::Button).count();
        assert_eq!(buttons, actions.len(), "{words}");
    }
}

/// Every state, in precedence order, takes the one width the slot measured, and draws inside it:
/// a change of state moves nothing beside the chip.
#[test]
fn the_slot_keeps_its_width_across_states() {
    let mut widths = Vec::new();
    for (freshness, words, actions) in every_state() {
        let harness = chip(freshness);
        let (start, end) = harness.state().slot;
        let slot = width(&harness.ctx);
        assert!(
            (end - start - slot).abs() < 0.01,
            "{words}: the slot is {} of {slot}",
            end - start
        );
        widths.push(end - start);
        let parts = std::iter::once(status(&harness, &format!("{NAME}: {words}")))
            .chain(actions.iter().map(|action| harness.get_by_label(action).rect()));
        for part in parts {
            let inside = part.left() >= start - 0.01 && part.right() <= start + slot + 0.01;
            assert!(inside, "{words}: {part:?} inside {start}..{}", start + slot);
        }
    }
    assert!(widths.windows(2).all(|pair| (pair[0] - pair[1]).abs() < 0.01), "{widths:?}");
}

/// The status of `harness`'s chip shows its label whole: as wide as the label laid out unelided.
fn shows_whole(harness: &Harness<'static, Scene>, freshness: &Freshness<'_>) -> bool {
    let label = parts(freshness).label;
    let shown = status(harness, &format!("{NAME}: {label}")).width();
    let font = FontId::proportional(style::SMALL_SIZE);
    let whole = harness
        .ctx
        .fonts_mut(|fonts| fonts.layout_no_wrap(label, font, egui::Color32::PLACEHOLDER).size().x);
    shown >= whole - 0.01
}

#[test]
fn a_failed_list_with_rows_says_not_updated_and_retries() {
    let mut harness = chip(Freshness::Failed {
        has_rows: true,
        message: "the server did not answer",
        age: Some(Duration::from_mins(14)),
        next_try: Some(Duration::from_secs(15)),
    });
    let tooltip = "The last refresh failed: the server did not answer. Rows were checked 14 min \
                   ago. Next try in 15 s.";
    assert!(tooltip_of(&mut harness, "Overview: Not updated", tooltip));
    assert_eq!(press(&mut harness, "Retry Overview"), [ChipAction::Retry]);
}

#[test]
fn a_saved_copy_says_checking_now_only_while_a_load_runs() {
    let saved = |next| Freshness::Saved { age: Duration::from_hours(72), exact: EXACT, next };
    let copy = format!("From this computer's copy of {EXACT}.");
    for (next, sentence) in [
        (Next::CheckingNow, "Checking now."),
        (Next::WhenShown, "Checks when shown."),
        (Next::WaitingFor { host: "GitHub", until: "22:14" }, "Waiting for GitHub until 22:14."),
        (
            Next::Slowed { host: "GitHub", until: "22:30" },
            "Paused to stay inside GitHub's limit until 22:30.",
        ),
    ] {
        assert_eq!(next.sentence(), sentence);
        let mut harness = chip(saved(next));
        assert!(tooltip_of(&mut harness, "Refresh Overview", &format!("{copy} {sentence}")));
        let says_checking = harness.query_by_label_contains("Checking now").is_some();
        assert_eq!(says_checking, next == Next::CheckingNow, "{sentence}");
        assert_eq!(press(&mut harness, "Refresh Overview"), [ChipAction::Refresh]);
    }
}

#[test]
fn a_waiting_list_counts_down_and_offers_retry_now() {
    let waiting = |seconds| Freshness::Waiting {
        host: "GitHub",
        until: Duration::from_secs(seconds),
        at: "22:14",
        age: Some(Duration::from_hours(2)),
    };
    let mut harness = chip(waiting(185));
    status(&harness, "Overview: Waiting for GitHub · 3 min 5 s");
    harness.state_mut().freshness = waiting(42);
    harness.run();
    status(&harness, "Overview: Waiting for GitHub · 42 s");
    let tooltip = "GitHub is rate-limiting this connection. Rows were checked 2 h ago. The list \
                   refreshes on its own at 22:14.";
    assert!(tooltip_of(&mut harness, "Retry now Overview", tooltip));
    assert_eq!(press(&mut harness, "Retry now Overview"), [ChipAction::RetryNow]);
}

#[test]
fn a_blocked_organisation_offers_authorize() {
    let mut harness = chip(Freshness::NeedsSso {
        host: "GitHub",
        org: "contoso",
        age: Some(Duration::from_mins(2)),
    });
    let tooltip = "GitHub hides contoso's pull requests until this token is authorized for single \
                   sign-on. The other rows were checked 2 min ago.";
    assert!(tooltip_of(&mut harness, "Overview: Needs SSO for contoso", tooltip));
    assert_eq!(press(&mut harness, "Authorize Overview"), [ChipAction::Authorize]);

    let mut refused =
        chip(Freshness::SignInNeeded { host: "GitHub", message: "Bad credentials", age: None });
    let tooltip = "GitHub refused this connection: Bad credentials.";
    assert!(tooltip_of(&mut refused, "Overview: Sign-in needed", tooltip), "no age, no sentence");
    assert_eq!(press(&mut refused, "Fix Overview"), [ChipAction::Fix]);
}

#[test]
fn a_missing_repository_offers_remove_star_and_open_repositories() {
    let gone = |on_repository_page| Freshness::NotFound {
        repository: "octo/gone",
        host: "GitHub",
        on_repository_page,
    };
    let mut harness = chip(gone(false));
    let tooltip = "octo/gone no longer exists on GitHub, or this token cannot see it.";
    assert!(tooltip_of(&mut harness, "Overview: Repository not found", tooltip));
    assert_eq!(press(&mut harness, "Remove star Overview"), [ChipAction::RemoveStar]);
    assert_eq!(press(&mut harness, "Open repositories Overview"), [ChipAction::OpenRepositories]);

    let mut page = chip(gone(true));
    assert!(page.query_by_label("Remove star Overview").is_none(), "nothing to unstar there");
    assert_eq!(press(&mut page, "Open repositories Overview"), [ChipAction::OpenRepositories]);
}

#[test]
fn a_partly_failed_list_lists_each_source_with_its_action() {
    let partly = |can_retry| Freshness::PartlyFailed {
        failed: 4,
        of: 9,
        sources: FAILED_SOURCES,
        can_retry,
    };
    let mut harness = chip(partly(true));
    assert!(press(&mut harness, "Show Overview").is_empty(), "Show only opens the list");
    harness.get_by_label("contoso/app");
    harness.get_by_label("timed out · checked 3 h ago");
    harness.get_by_label("unsupported answer");
    harness.get_by_role_and_label(Role::Button, "Retry all");
    assert!(harness.query_by_label_contains("acme/tools").is_some());
    assert!(harness.query_by_role_and_label(Role::Button, "Retry acme/tools").is_none());
    assert_eq!(press(&mut harness, "Authorize fabrikam"), [ChipAction::AuthorizeSource(1)]);

    for (button, action) in [
        ("Retry all", ChipAction::RetryAll),
        ("Retry contoso/app", ChipAction::RetrySource(0)),
        ("Remove star octo/gone", ChipAction::RemoveStarOf(2)),
    ] {
        press(&mut harness, "Show Overview");
        assert_eq!(press(&mut harness, button), [action], "{button}");
    }

    let mut harness = chip(partly(false));
    press(&mut harness, "Show Overview");
    harness.get_by_label("contoso/app");
    assert!(harness.query_by_label("Retry all").is_none(), "nothing to retry");
}

/// Regression (review of prl-interest-b-fix2): a gone repository's line answered
/// `OpenRepositories`, which names no line, so with gone repositories of two connections the page
/// could not tell whose repositories to open. Each line's button names its line.
#[test]
fn each_gone_repository_line_names_its_line() {
    const GONE: &[FailedSource<'static>] = &[
        FailedSource {
            name: "contoso/gone",
            message: "not found",
            age: None,
            action: SourceAction::OpenRepositories,
        },
        FailedSource {
            name: "octo/gone",
            message: "not found",
            age: None,
            action: SourceAction::OpenRepositories,
        },
    ];
    let partly = Freshness::PartlyFailed { failed: 2, of: 2, sources: GONE, can_retry: false };
    let mut harness = chip(partly);
    for (button, action) in [
        ("Open repositories contoso/gone", ChipAction::OpenRepositoriesOf(0)),
        ("Open repositories octo/gone", ChipAction::OpenRepositoriesOf(1)),
    ] {
        press(&mut harness, "Show Overview");
        assert_eq!(press(&mut harness, button), [action], "{button}");
    }
}

/// The list behind "Show" stays open when a widget appears before the chip, as a badge in a card
/// header does: the chip's ids hang on the list's name, not on the slot's place.
#[test]
fn the_sources_list_stays_open_when_the_header_gains_a_widget() {
    let mut harness = chip(Freshness::PartlyFailed {
        failed: 4,
        of: 9,
        sources: FAILED_SOURCES,
        can_retry: true,
    });
    press(&mut harness, "Show Overview");
    harness.get_by_label("contoso/app");
    harness.state_mut().has_badge = true;
    harness.run();
    harness.get_by_label("New");
    harness.get_by_label("contoso/app");
    assert_eq!(press(&mut harness, "Retry contoso/app"), [ChipAction::RetrySource(0)]);
}

/// Every fixed text, with its mark and action words, fits the slot in this system's fonts and
/// is drawn whole: an elided countdown would lose its live end.
#[test]
fn the_longest_fixed_texts_fit_the_slot() {
    for freshness in fixed_texts() {
        let harness = chip(freshness);
        let (start, end) = harness.state().slot;
        let (taken, slot) = (text_width(&harness.ctx, &freshness), end - start);
        let label = parts(&freshness).label;
        assert!(taken <= slot + 0.01, "{label}: {taken} px of the {slot} the chip allocates");
        assert!(shows_whole(&harness, &freshness), "{label} is cut in a slot of {slot}");
    }
}

/// A second action word is a rare state's and sets no width: the slot is narrower than the text
/// with two action words and still holds every text with one action word or none.
#[test]
fn a_second_action_word_does_not_widen_the_slot() {
    let harness = chip(WAITING);
    let slot = width(&harness.ctx);
    let (two_words, others): (Vec<_>, Vec<_>) =
        all_fixed_texts().into_iter().partition(|state| parts(state).words.len() > 1);
    assert!(!two_words.is_empty(), "the chip has a state with two action words");
    for state in two_words {
        let taken = text_width(&harness.ctx, &state);
        assert!(taken > slot, "{}: {taken} within the slot of {slot}", parts(&state).label);
    }
    for state in others {
        let taken = text_width(&harness.ctx, &state);
        assert!(taken <= slot, "{}: {taken} beyond the slot of {slot}", parts(&state).label);
    }
}

/// A starred repository that is gone keeps both ways out whole and pressable in the slot; its
/// label is cut at its end and stays whole in the accessible name.
#[test]
fn the_gone_starred_repository_keeps_both_ways_out_whole() {
    let gone =
        Freshness::NotFound { repository: "octo/gone", host: "GitHub", on_repository_page: false };
    let mut harness = chip(gone);
    let font = FontId::proportional(style::SMALL_SIZE);
    let (start, _) = harness.state().slot;
    let slot = width(&harness.ctx);
    for word in ["Remove star", "Open repositories"] {
        let shown = harness.get_by_role_and_label(Role::Button, &format!("{word} {NAME}")).rect();
        let whole = harness.ctx.fonts_mut(|fonts| {
            fonts.layout_no_wrap(word.to_owned(), font.clone(), egui::Color32::PLACEHOLDER).size().x
        });
        assert!(shown.width() >= whole - 0.01, "{word}: {} of {whole}", shown.width());
        assert!(shown.left() >= start - 0.01 && shown.right() <= start + slot + 0.01, "{word}");
    }
    assert!(!shows_whole(&harness, &gone), "the label is cut in a slot of {slot}");
    let label = status(&harness, "Overview: Repository not found");
    assert!(label.width() > 0.0, "the label keeps some room: {label:?}");
    let inside = label.left() >= start - 0.01 && label.right() <= start + slot + 0.01;
    assert!(inside, "the label {label:?} inside {start}..{}", start + slot);
    assert_eq!(press(&mut harness, "Remove star Overview"), [ChipAction::RemoveStar]);
    assert_eq!(press(&mut harness, "Open repositories Overview"), [ChipAction::OpenRepositories]);
}

/// Every fixed label with a hundredth of a point to spare is allocated whole: a truncating
/// layout reports some of them narrower than the text it draws, which ones depends on the fonts.
#[test]
fn a_label_that_barely_fits_is_allocated_whole() {
    let mut labels: Vec<String> =
        all_fixed_texts().iter().map(|state| parts(state).label).collect();
    labels.sort();
    labels.dedup();
    let font = FontId::proportional(style::SMALL_SIZE);
    let whole = move |ctx: &Context, text: &str| {
        ctx.fonts_mut(|fonts| {
            fonts.layout_no_wrap(text.to_owned(), font.clone(), Color32::PLACEHOLDER).size().x
        })
    };
    let room = whole.clone();
    let shown = labels.clone();
    let mut harness = Harness::builder()
        .with_size([640.0, 1200.0])
        .with_context_setup(|ctx| {
            theme::fonts::install(ctx);
            theme::activate(ctx, ThemePreference::Light);
        })
        .build_ui(move |ui| {
            for text in &shown {
                let size = vec2(room(ui.ctx(), text) + 0.01, HEIGHT);
                ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |row| {
                    let label =
                        Label { text, mark: Mark::None, tone: Color32::GRAY, implicit: None };
                    let id = row.scope_id().with(text);
                    label_and_mark(row, NAME, &label, &WAITING, id);
                });
            }
        });
    harness.run();
    for text in &labels {
        let name = format!("{NAME}: {text}");
        let shown = harness.get_by_role_and_label(Role::Status, &name).rect().width();
        let whole = whole(&harness.ctx, text);
        assert!(shown >= whole - 0.01, "{text}: {shown} of {whole}");
    }
}

/// The waiting text the slot must hold whole: its countdown is its live end.
const WAITING: Freshness<'static> = Freshness::Waiting {
    host: "Azure DevOps",
    until: Duration::from_secs(599),
    at: "22:14",
    age: None,
};

/// The width the context keeps and what it was measured for.
fn kept(ctx: &Context) -> Measured {
    ctx.data(|data| data.get_temp::<Measured>(memory_id())).expect("the slot was measured")
}

/// A zoom measures the slot again at the new scale; until the scale or the fonts change, every
/// frame reads the kept width and lays out no text for it.
#[test]
fn a_zoom_measures_the_slot_again_and_frames_between_read_the_kept_width() {
    let mut harness = chip(WAITING);
    let before = kept(&harness.ctx);
    harness.ctx.set_zoom_factor(1.5);
    harness.run();
    let after = kept(&harness.ctx);
    assert_ne!(after.key, before.key, "the zoom changed what the width was measured for");
    assert!(shows_whole(&harness, &WAITING), "the countdown is cut at 150 %");
    let (start, end) = harness.state().slot;
    assert!((end - start - width(&harness.ctx)).abs() < 0.01, "the chip takes the measured slot");

    let marked = Measured { width: after.width + 7.0, ..after };
    harness.ctx.data_mut(|data| data.insert_temp(memory_id(), marked));
    harness.run();
    assert_eq!(width(&harness.ctx), marked.width, "a frame reads the kept width");
    let (start, end) = harness.state().slot;
    assert!((end - start - marked.width).abs() < 0.01, "the chip drew from the kept width");
}

/// Other faces installed under the same names (as the theme names each platform's UI face "ui")
/// measure the slot again: the key holds the faces' data, not only their names.
#[test]
fn other_faces_under_the_same_names_measure_the_slot_again() {
    let mut harness = chip(WAITING);
    let narrow = width(&harness.ctx);
    let mut fonts = harness.ctx.fonts(|fonts| fonts.definitions().clone());
    let monospace = fonts.families[&FontFamily::Monospace][0].clone();
    let ui_face = fonts.families[&FontFamily::Proportional][0].clone();
    let wide = fonts.font_data[&monospace].clone();
    fonts.font_data.insert(ui_face, wide);
    harness.ctx.set_fonts(fonts);
    harness.run();
    let widened = width(&harness.ctx);
    assert!(widened > narrow, "{widened} against the first faces' {narrow}");
    assert!(shows_whole(&harness, &WAITING), "the countdown is cut in a slot of {widened}");
}

/// A wider UI font (here egui's bundled monospace face) widens the slot, so the waiting text
/// keeps its countdown whole, as with Linux's fonts, which run wider than Windows'.
#[test]
fn a_wider_font_widens_the_slot_and_keeps_the_countdown_whole() {
    let waiting = Freshness::Waiting {
        host: "Azure DevOps",
        until: Duration::from_secs(599),
        at: "22:14",
        age: None,
    };
    let system = chip(waiting);
    let wide = chip_in(waiting, wide_fonts);
    status(&wide, "Overview: Waiting for Azure DevOps · 9 min 59 s");
    let (narrow_slot, wide_slot) = (width(&system.ctx), width(&wide.ctx));
    assert!(shows_whole(&wide, &waiting), "the countdown is cut in a slot of {wide_slot}");
    let (start, end) = wide.state().slot;
    assert!((end - start - wide_slot).abs() < 0.01, "the chip takes the measured slot");
    assert!(wide_slot > narrow_slot, "{wide_slot} against the system's {narrow_slot}");
}

#[test]
fn a_slowed_list_says_so() {
    let mut harness =
        chip(Freshness::Slowed { age: Duration::from_mins(14), host: "GitHub", until: "22:30" });
    status(&harness, "Overview: Checked 14 min ago · slowed");
    let tooltip = "Paused to stay inside GitHub's limit until 22:30. Click to check now.";
    assert!(tooltip_of(&mut harness, "Refresh Overview", tooltip));
    assert_eq!(press(&mut harness, "Refresh Overview"), [ChipAction::Refresh]);
}

#[test]
fn loading_counts_its_sources() {
    let mut harness =
        chip(Freshness::Loading { done: 2, of: 5, pending: &["contoso", "fabrikam", "octo"] });
    assert!(tooltip_of(&mut harness, "Overview: Loading 2 of 5", "contoso, fabrikam, octo"));
    let mut checking = chip(Freshness::Checking { host: "GitLab" });
    assert!(tooltip_of(&mut checking, "Overview: Checking…", "Asking GitLab for this list"));
    let mut checked = chip(Freshness::Checked { age: Duration::from_secs(20), exact: EXACT });
    let tooltip = format!("Every source of this list answered. Oldest answer: {EXACT}.");
    assert!(tooltip_of(&mut checked, "Refresh Overview", &tooltip));
    let mut empty = chip(Freshness::Failed {
        has_rows: false,
        message: "The server did not answer.",
        age: None,
        next_try: None,
    });
    assert!(tooltip_of(&mut empty, "Overview: Not loaded", "The server did not answer."));
}

/// A card header's own name ends with its state; a collapsed header shows the same words.
#[test]
fn a_card_header_names_its_state() {
    let suffixes = [
        (Freshness::Checked { age: Duration::from_mins(2), exact: EXACT }, ", checked 2 min ago"),
        (
            Freshness::Saved { age: Duration::from_hours(72), exact: EXACT, next: Next::WhenShown },
            ", saved 3 d ago",
        ),
        (
            Freshness::Failed { has_rows: true, message: "timed out", age: None, next_try: None },
            ", not updated",
        ),
        (
            Freshness::Waiting {
                host: "GitHub",
                until: Duration::from_secs(60),
                at: "22:14",
                age: None,
            },
            ", waiting for GitHub",
        ),
        (Freshness::Checking { host: "GitHub" }, ", checking"),
    ];
    for (freshness, suffix) in suffixes {
        assert_eq!(state_suffix(&freshness), suffix);
    }
    let mut harness = Harness::builder()
        .with_size([400.0, 80.0])
        .with_context_setup(theme::fonts::install)
        .build_ui(|ui| {
            let checked = Freshness::Checked { age: Duration::from_mins(14), exact: EXACT };
            show_compact(ui, &checked);
        });
    harness.run();
    let rect = harness.get_by_label("checked 14 min ago").rect();
    harness.hover_at(rect.center());
    harness.run_steps(HOVER_FRAMES);
    let tooltip = format!("Every source of this list answered. Oldest answer: {EXACT}.");
    harness.get_by_label(&tooltip);
}

/// How long egui waits for the next frame after a few frames of `freshness`.
fn repaint_delay(freshness: Freshness<'_>, is_minimized: bool) -> Duration {
    let ctx = Context::default();
    theme::fonts::install(&ctx);
    motion::set_reduced(&ctx, true);
    let mut delay = Duration::MAX;
    for frame in 0..4 {
        let mut input = RawInput { time: Some(f64::from(frame) / 60.0), ..RawInput::default() };
        let viewport = input.viewports.entry(ViewportId::ROOT).or_default();
        viewport.minimized = Some(is_minimized);
        viewport.occluded = Some(false);
        let output = ctx.run_ui(input, |ui| {
            show(ui, NAME, &freshness);
        });
        delay = output.viewport_output[&ViewportId::ROOT].repaint_delay;
        output.drop_without_applying_deltas();
    }
    delay
}

#[test]
fn an_idle_chip_asks_for_the_next_frame_at_its_next_change_only() {
    let checked = Freshness::Checked { age: Duration::from_millis(125_500), exact: EXACT };
    assert_eq!(repaint_delay(checked, false), Duration::from_millis(54_500), "at 3 min ago");
    let saved =
        Freshness::Saved { age: Duration::from_hours(30), exact: EXACT, next: Next::WhenShown };
    assert_eq!(repaint_delay(saved, false), Duration::from_hours(18), "at 2 d ago");
    let waiting = Freshness::Waiting {
        host: "GitHub",
        until: Duration::from_millis(41_200),
        at: "22:14",
        age: None,
    };
    assert_eq!(repaint_delay(waiting, false), Duration::from_millis(200), "the next second");
    let long_wait = Freshness::Waiting {
        host: "GitHub",
        until: Duration::from_millis(2_390_400),
        at: "22:54",
        age: None,
    };
    assert_eq!(repaint_delay(long_wait, false), Duration::from_millis(50_400), "the next minute");
    let failed =
        Freshness::Failed { has_rows: true, message: "timed out", age: None, next_try: None };
    assert_eq!(repaint_delay(failed, false), Duration::MAX, "no text of its own changes");
    assert_eq!(repaint_delay(checked, true), Duration::MAX, "a minimized window draws nothing");
}

/// While the pointer rests on a failed chip, its tooltip's countdown ("Next try in 16 s") ticks.
#[test]
fn a_hovered_failure_ticks_its_tooltip_countdown() {
    let mut harness = chip(Freshness::Failed {
        has_rows: true,
        message: "timed out",
        age: Some(Duration::from_mins(14)),
        next_try: Some(Duration::from_millis(15_600)),
    });
    let tooltip = "The last refresh failed: timed out. Rows were checked 14 min ago. Next try in \
                   16 s.";
    assert!(tooltip_of(&mut harness, "Overview: Not updated", tooltip));
    let delay = harness.output().viewport_output[&ViewportId::ROOT].repaint_delay;
    assert_eq!(delay, Duration::from_millis(600), "the countdown's next second");
}

/// The page slot shows the state of highest precedence; a running refresh never hides a failure.
#[test]
fn a_failure_outranks_a_running_refresh() {
    let checked = Freshness::Checked { age: Duration::from_mins(2), exact: EXACT };
    let checking = Freshness::Checking { host: "GitHub" };
    let failed =
        Freshness::Failed { has_rows: true, message: "timed out", age: None, next_try: None };
    let saved =
        Freshness::Saved { age: Duration::from_hours(3), exact: EXACT, next: Next::CheckingNow };
    assert_eq!(roll_up(&[checked, checking, failed, saved]), Some(2));
    assert_eq!(roll_up(&[checked, checking, saved]), Some(1));
    assert_eq!(roll_up(&[checked, checked]), Some(0), "the first of equals");
    assert_eq!(roll_up(&[]), None);
    let order: Vec<u8> = every_state().iter().map(|(state, ..)| precedence(state)).collect();
    assert!(
        order.is_sorted_by(|above, below| above >= below),
        "plan order, action first: {order:?}"
    );
}
