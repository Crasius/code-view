//! Settings → Assistant, the rows on what the agent may do and what it is told: "Access" picks
//! Read only or Auto and says what each lets the agent do; "Instructions for the agent" edits the
//! text a conversation starts with, in use at once and saved when the field is left, after a
//! second without typing or as the window closes, never per key, with the way back to the
//! default. Both read as inactive while the assistant is off, and the search finds them by the
//! words people use for them.
//! `cargo test -p review-app --bin CodeView app::settings_walkthrough::assistant`

use cv_base::theme::{self, style};
use egui::accesskit::Toggled;
use egui::{Key, Modifiers, Rect, Role, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use review_core::AccessMode;
use review_store::DEFAULT_INSTRUCTIONS;

use super::super::ReviewApp;
use super::super::walkthrough::{has, press, press_role, pump, saved_settings, shows, wait_until};
use super::{harness, search, wait_for_no_results};
use cv_runtime::route::Route;
use cv_testkit::ScratchDir;

const MINI_CHAT: &str = "Keep the answer beside the code";
const ACCESS: &str = "Access";
const INSTRUCTIONS: &str = "Instructions for the agent";
const RESET: &str = "Reset to default";
/// The start of each mode's text and of the line under both.
const READ_ONLY_TEXT: &str = "The agent reads the pull request's checkout";
const AUTO_TEXT: &str = "The agent runs in its CLI's own auto mode";
const ALWAYS_TEXT: &str = "Applies from the next question.";

/// The app on Settings → Assistant, the assistant on.
fn assistant_settings(scratch: &ScratchDir) -> Harness<'static, ReviewApp> {
    let mut harness = harness(scratch, 1280.0);
    harness.state_mut().navigator.go(Route::Settings);
    wait_until(&mut harness, "Settings", |harness| harness.state().route == Route::Settings);
    press_role(&mut harness, Role::Tab, "Assistant");
    wait_until(&mut harness, "the Assistant section", |harness| has(harness, ALWAYS_TEXT));
    harness
}

/// The top of the label `label`.
fn top_of(harness: &Harness<'_, ReviewApp>, label: &str) -> f32 {
    harness.get_by_role_and_label(Role::Label, label).rect().top()
}

/// Whether the widget of `role` labelled `label` is disabled.
fn is_disabled(harness: &Harness<'_, ReviewApp>, role: Role, label: &str) -> bool {
    harness.get_by_role_and_label(role, label).accesskit_node().is_disabled()
}

/// The text in the instructions field.
fn field_text(harness: &Harness<'_, ReviewApp>) -> String {
    let field = harness.get_by_role_and_label(Role::MultilineTextInput, INSTRUCTIONS);
    field.value().unwrap_or_default()
}

/// Gives the instructions field the focus.
fn focus_field(harness: &mut Harness<'_, ReviewApp>) {
    harness.get_by_role_and_label(Role::MultilineTextInput, INSTRUCTIONS).focus();
    harness.step();
    wait_until(harness, "the field to take the keys", |harness| harness.ctx.text_edit_focused());
}

/// The instructions the settings file holds.
fn stored(harness: &Harness<'_, ReviewApp>) -> Option<String> {
    saved_settings(harness).assistant.instructions
}

/// The instructions the settings in memory hold, the ones a new conversation takes.
fn in_use(harness: &Harness<'_, ReviewApp>) -> Option<String> {
    harness.state().services.settings.assistant.instructions.clone()
}

/// Replaces the whole text of the focused field with `text`.
fn replace_text(harness: &mut Harness<'_, ReviewApp>, text: &str) {
    harness.key_press_modifiers(Modifiers::COMMAND, Key::A);
    harness.event(egui::Event::Text(text.to_owned()));
    harness.run_steps(2);
}

/// The two rows follow the mini chat's; Read only is chosen and says what it lets the agent do;
/// Auto is stored and says what it lets the agent do; the line under both shows in each.
#[test]
fn access_starts_in_read_only_and_stores_auto() {
    let scratch = ScratchDir::new("settings-access");
    let mut harness = assistant_settings(&scratch);
    let (mini, access, instructions) =
        (top_of(&harness, MINI_CHAT), top_of(&harness, ACCESS), top_of(&harness, INSTRUCTIONS));
    assert!(mini < access && access < instructions, "{mini} < {access} < {instructions}");

    let read_only = harness.get_by_role_and_label(Role::RadioButton, "Read only");
    assert_eq!(
        read_only.accesskit_node().toggled(),
        Some(Toggled::True),
        "Read only is the default"
    );
    assert!(has(&harness, READ_ONLY_TEXT) && !has(&harness, AUTO_TEXT));
    assert!(has(&harness, ALWAYS_TEXT));

    press_role(&mut harness, Role::RadioButton, "Auto");
    wait_until(&mut harness, "Auto to be saved", |harness| {
        saved_settings(harness).assistant.access == AccessMode::Auto
    });
    assert!(has(&harness, AUTO_TEXT) && !has(&harness, READ_ONLY_TEXT));
    assert!(has(&harness, ALWAYS_TEXT));
}

/// The field holds the default; leaving it after typing stores the text, leaving it empty stores
/// the choice of none, and "Reset to default" brings the default back. Nothing is stored per key.
#[test]
fn instructions_are_stored_when_the_field_is_left_and_reset_to_the_default() {
    let scratch = ScratchDir::new("settings-instructions");
    let mut harness = assistant_settings(&scratch);
    assert_eq!(field_text(&harness), DEFAULT_INSTRUCTIONS);
    assert!(shows(&harness, "Default text"));
    assert!(is_disabled(&harness, Role::Link, RESET), "nothing to reset");

    let sentence = " Name the riskiest change first.";
    focus_field(&mut harness);
    harness.event(egui::Event::Text(sentence.to_owned()));
    harness.run_steps(2);
    assert!(field_text(&harness).contains(sentence), "{}", field_text(&harness));
    assert_eq!(stored(&harness), None, "nothing is saved per key");
    assert!(in_use(&harness).is_some_and(|text| text.contains(sentence)), "in use at once");
    harness.key_press(Key::Tab);
    harness.run_steps(2);
    let text = stored(&harness).expect("stored when the field was left");
    assert!(text.contains(sentence), "{text}");
    assert!(shows(&harness, "Edited"));
    assert!(!is_disabled(&harness, Role::Link, RESET));

    focus_field(&mut harness);
    harness.key_press_modifiers(Modifiers::COMMAND, Key::A);
    harness.key_press(Key::Backspace);
    harness.run_steps(2);
    harness.key_press(Key::Tab);
    harness.run_steps(2);
    assert_eq!(stored(&harness), Some(String::new()), "an empty field stores no instructions");
    assert!(shows(&harness, "Empty: the agent gets only what Code View adds"));

    press(&mut harness, RESET);
    wait_until(&mut harness, "the default to be stored", |harness| stored(harness).is_none());
    assert_eq!(field_text(&harness), DEFAULT_INSTRUCTIONS, "the field shows the default again");
    assert!(shows(&harness, "Default text"));
}

/// Typing the default back, with whitespace after it, stores nothing, and the field left alone
/// shows the stored default without the whitespace.
#[test]
fn a_text_equal_to_the_default_stores_nothing_and_shows_the_default() {
    let scratch = ScratchDir::new("settings-instructions-default");
    let mut harness = assistant_settings(&scratch);
    focus_field(&mut harness);
    replace_text(&mut harness, "Be brief.");
    harness.key_press(Key::Tab);
    harness.run_steps(2);
    assert_eq!(stored(&harness).as_deref(), Some("Be brief."));

    focus_field(&mut harness);
    replace_text(&mut harness, &format!("{DEFAULT_INSTRUCTIONS}\n  "));
    harness.key_press(Key::Tab);
    wait_until(&mut harness, "the default to be stored", |harness| stored(harness).is_none());
    harness.run_steps(2);
    assert_eq!(field_text(&harness), DEFAULT_INSTRUCTIONS, "the whitespace is gone");
    assert!(shows(&harness, "Default text"));
    assert!(is_disabled(&harness, Role::Link, RESET));
}

/// Text typed just before leaving Settings is in use at once and saved when the row is next
/// drawn, though the field never lost the focus while it was shown.
#[test]
fn instructions_typed_before_leaving_settings_are_kept() {
    let scratch = ScratchDir::new("settings-instructions-leave");
    let mut harness = assistant_settings(&scratch);
    focus_field(&mut harness);
    harness.event(egui::Event::Text(" Left.".to_owned()));
    harness.run_steps(2);
    harness.state_mut().navigator.go(Route::MyPullRequests);
    wait_until(&mut harness, "the pull requests", |harness| {
        harness.state().route == Route::MyPullRequests
    });
    assert!(in_use(&harness).is_some_and(|text| text.contains(" Left.")), "in use elsewhere");

    harness.state_mut().navigator.go(Route::Settings);
    wait_until(&mut harness, "Settings", |harness| harness.state().route == Route::Settings);
    press_role(&mut harness, Role::Tab, "Assistant");
    wait_until(&mut harness, "the text to be saved", |harness| {
        stored(harness).is_some_and(|text| text.contains(" Left."))
    });
    assert!(field_text(&harness).contains(" Left."), "{}", field_text(&harness));
}

/// Regression: text typed into the focused field was lost when the window closed before the
/// field was left or a second passed. The close writes it to the settings file.
#[test]
fn instructions_typed_before_the_window_closes_are_saved() {
    let scratch = ScratchDir::new("settings-instructions-close");
    let mut harness = assistant_settings(&scratch);
    focus_field(&mut harness);
    harness.event(egui::Event::Text(" Closing.".to_owned()));
    harness.step();
    assert_eq!(stored(&harness), None, "not saved before the close");
    let root = harness.input_mut().viewports.get_mut(&egui::ViewportId::ROOT);
    root.expect("the root viewport").events.push(egui::ViewportEvent::Close);
    harness.step();
    let text = stored(&harness).expect("stored as the window closed");
    assert!(text.contains(" Closing."), "{text}");
    assert!(harness.ctx.text_edit_focused(), "the field was never left");
}

/// A second without typing stores the text while the field keeps the focus.
#[test]
fn instructions_are_stored_after_a_second_without_typing() {
    let scratch = ScratchDir::new("settings-instructions-quiet");
    let mut harness = assistant_settings(&scratch);
    focus_field(&mut harness);
    harness.event(egui::Event::Text(" Quiet.".to_owned()));
    harness.run_steps(2);
    assert_eq!(stored(&harness), None);
    pump(&mut harness, 1.5);
    let text = stored(&harness).expect("stored after a quiet second");
    assert!(text.contains(" Quiet."), "{text}");
    assert!(harness.ctx.text_edit_focused(), "the field kept the focus");
}

/// The app's default window (`main.rs`, `with_inner_size`) and the smallest window the layout
/// audit inspects, in points.
const WINDOWS: [(f32, f32); 2] = [(1440.0, 900.0), (960.0, 540.0)];

/// The view of the smallest window at 175 % zoom, in points (960 × 540 pixels): its page shows
/// less than the field's cap, so the field can cover the whole view.
const ZOOMED_SMALL_WINDOW: (f32, f32) = (548.0, 308.0);

/// The instructions field's node, which spans its whole text, and the scroll bar of its own
/// scroll area while one shows: its height is the part of the text the field shows.
fn field_and_bar(harness: &Harness<'_, ReviewApp>) -> (Rect, Option<Rect>) {
    let field = harness.get_by_role_and_label(Role::MultilineTextInput, INSTRUCTIONS).rect();
    let bar = harness.query_all_by_role(Role::ScrollBar).map(|bar| bar.rect()).find(|bar| {
        field.x_range().contains(bar.center().x) && bar.y_range().intersects(field.y_range())
    });
    (field, bar)
}

/// The height of the part of the text the field shows: its scroll bar's while one shows, the
/// whole text's otherwise.
fn shown_height(field: Rect, bar: Option<Rect>) -> f32 {
    bar.map_or(field.height(), |bar| bar.height())
}

/// The height of a line of the field's font.
fn line_height(harness: &Harness<'_, ReviewApp>) -> f32 {
    let font = theme::fonts::code_font(style::BODY_SIZE);
    harness.ctx.fonts_mut(|fonts| fonts.row_height(&font))
}

/// Scrolls the page to the row's label, as a user reaches the field.
fn reach_the_field(harness: &mut Harness<'_, ReviewApp>) {
    harness.get_by_role_and_label(Role::Label, INSTRUCTIONS).scroll_to_me();
    pump(harness, 1.0);
}

/// Regression: the field sat in the scrolling Settings page, and egui sized its own scroll area
/// by the height left below the field's place in the page's view; below the view's first screen
/// that fell to egui's least, 64 points, three and a half lines. At the default window and at the
/// smallest one, the field shows its whole text, at least twelve lines of the code font, and the
/// line under it follows the whole field.
#[test]
fn the_instructions_field_shows_twelve_lines_wherever_it_sits_in_the_page() {
    let scratch = ScratchDir::new("settings-instructions-height");
    let mut harness = assistant_settings(&scratch);
    let line = line_height(&harness);
    for (width, height) in WINDOWS {
        harness.set_size(vec2(width, height));
        pump(&mut harness, 0.5);
        reach_the_field(&mut harness);
        let (field, bar) = field_and_bar(&harness);
        let reset = harness.get_by_role_and_label(Role::Link, RESET).rect();
        let shown = shown_height(field, bar);
        println!("window {width}x{height}: the field shows {shown:.1} points, a line {line:.1}");
        assert!(shown >= 12.0 * line, "{shown} of {field:?} at {width}x{height}, a line {line}");
        assert_eq!(bar, None, "nothing of the text is hidden at {width}x{height}: {field:?}");
        assert!(reset.top() >= field.bottom(), "{reset:?} under {field:?} at {width}x{height}");
    }
}

/// What float error adds to the comparison of [`is_at_the_end`] (our own number): the two ends
/// are sums of a few f32 values near 1,000 points, each off by about 0.0001 at most, and the
/// difference can be exactly half a pixel, which an error on the wrong side pushes past the bound.
/// Far below the 2.4 points of the defect the bound guards.
const FLOAT_SLACK: f32 = 0.01;

/// Whether the field's text is scrolled to its very end: `field`, the whole text's node, ends
/// where the shown part (`bar`) does. egui rounds the scrolled content to whole pixels while the
/// shown part's bottom stays fractional (lines of the code font and a margin), so the two ends
/// meet within half a pixel at the harness's pixels per point, plus [`FLOAT_SLACK`]. Where
/// egui's own scroll to the caret ends, the field stood 2.4 points short of its end with DejaVu
/// Sans Mono: the padding below the text, less the caret's overhang.
fn is_at_the_end(harness: &Harness<'_, ReviewApp>, field: Rect, bar: Rect) -> bool {
    let half_pixel = 0.5 / harness.ctx.pixels_per_point();
    (field.bottom() - bar.bottom()).abs() <= half_pixel + FLOAT_SLACK
}

/// Text longer than the field's cap scrolls inside the field; typing at its end keeps the caret's
/// line, the field's last, in the window and the field scrolled to its end, padding included;
/// and the page still reaches the lines under the field.
#[test]
fn a_long_text_scrolls_inside_the_field_with_the_caret_in_view() {
    let scratch = ScratchDir::new("settings-instructions-long");
    let mut harness = assistant_settings(&scratch);
    let line = line_height(&harness);
    let (width, height) = WINDOWS[0];
    harness.set_size(vec2(width, height));
    pump(&mut harness, 0.5);
    reach_the_field(&mut harness);
    focus_field(&mut harness);
    replace_text(&mut harness, &"Name the riskiest change first.\n".repeat(40));
    harness.event(egui::Event::Text("The last line.".to_owned()));
    pump(&mut harness, 1.0);
    let (field, bar) = field_and_bar(&harness);
    let bar = bar.expect("the field scrolls its long text");
    assert!(bar.height() >= 12.0 * line && bar.height() < field.height(), "{bar:?} {field:?}");
    assert!(is_at_the_end(&harness, field, bar), "at the end: {field:?} {bar:?}");
    let window = harness.ctx.content_rect();
    assert!(window.contains_rect(bar), "the caret's end of the field {bar:?} in {window:?}");

    harness.key_press(Key::Tab);
    harness.get_by_label_contains("Applies to new conversations").scroll_to_me();
    pump(&mut harness, 1.0);
    let applies = harness.get_by_label_contains("Applies to new conversations").rect();
    assert!(window.contains_rect(applies), "the page reaches {applies:?} in {window:?}");
}

/// Regression: the page brought the field's whole shown part into its view as the text changed,
/// and egui leaves a page alone when that part is taller than the view, so with a zoomed small
/// window the caret's line stayed below the view while typing at the end of a long text. The page
/// now follows the caret itself.
#[test]
fn typing_at_the_end_keeps_the_caret_in_a_view_shorter_than_the_field() {
    let scratch = ScratchDir::new("settings-instructions-zoomed");
    let mut harness = assistant_settings(&scratch);
    let line = line_height(&harness);
    let (width, height) = ZOOMED_SMALL_WINDOW;
    harness.set_size(vec2(width, height));
    pump(&mut harness, 0.5);
    reach_the_field(&mut harness);
    focus_field(&mut harness);
    replace_text(&mut harness, &"Name the riskiest change first.\n".repeat(40));
    harness.event(egui::Event::Text("The last line.".to_owned()));
    pump(&mut harness, 1.0);
    let (field, bar) = field_and_bar(&harness);
    let bar = bar.expect("the field scrolls its long text");
    let window = harness.ctx.content_rect();
    assert!(bar.height() > window.height() * 0.8, "the field nearly fills the view: {bar:?}");
    assert!(is_at_the_end(&harness, field, bar), "at the end: {field:?} {bar:?}");
    let caret_line = Rect::from_min_max(bar.left_bottom() - vec2(0.0, line), bar.right_bottom());
    assert!(window.contains_rect(caret_line), "the caret's line {caret_line:?} in {window:?}");
}

/// While the assistant is off both rows stay, read as inactive.
#[test]
fn access_and_instructions_are_inactive_while_the_assistant_is_off() {
    let scratch = ScratchDir::new("settings-assistant-off");
    let mut harness = assistant_settings(&scratch);
    harness.state_mut().services.settings.assistant.enabled = false;
    wait_until(&mut harness, "the rows to read as inactive", |harness| {
        is_disabled(harness, Role::RadioButton, "Auto")
    });
    assert!(is_disabled(&harness, Role::RadioButton, "Read only"));
    assert!(is_disabled(&harness, Role::MultilineTextInput, INSTRUCTIONS));
    assert!(is_disabled(&harness, Role::Link, RESET));
}

/// The search finds the rows by the words people use for them.
#[test]
fn the_search_finds_access_and_instructions() {
    let scratch = ScratchDir::new("settings-assistant-search");
    let mut harness = assistant_settings(&scratch);
    let words = [
        ("access", ACCESS),
        ("auto", ACCESS),
        ("read only", ACCESS),
        ("permissions", ACCESS),
        ("system prompt", INSTRUCTIONS),
        ("instructions", INSTRUCTIONS),
    ];
    for (word, label) in words {
        search(&mut harness, word);
        let found = harness.query_by_role_and_label(Role::Label, label).is_some();
        assert!(found, "{word:?} finds {label:?}");
        harness.key_press(Key::Escape);
        wait_for_no_results(&mut harness, word);
    }
}
