//! The ready menu's "Update checkout" entry with git's long refusal: its second line is cut to
//! the menu, the whole reason stays in its hover text and its accessible value.

use cv_base::theme::{self, icons};
use egui::{Rect, Shape};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use review_store::ThemePreference;

use super::{MENU_WIDTH, entry};

/// git's message for a held ref lock, with a clone path in it: far wider than the menu.
const REASON: &str = "1 behind · git refused: error: cannot lock ref 'refs/codeview/pull/7/head': \
                      Unable to create 'C:/Users/someone/source/repos/widgets/.git/refs/codeview/\
                      pull/7/head.lock': File exists.";

fn painted_text(shape: &Shape, wanted: &str, into: &mut Vec<Rect>) {
    match shape {
        Shape::Vec(shapes) => shapes.iter().for_each(|shape| painted_text(shape, wanted, into)),
        Shape::Text(text) if text.galley.text().starts_with(wanted) => {
            into.push(text.galley.rect.translate(text.pos.to_vec2()));
        }
        _ => {}
    }
}

/// Regression: the entry painted its second line unwrapped, so git's refusal ran out of the
/// 320 px menu over the page and was cut off at the window's edge, unreadable.
#[test]
fn a_long_reason_is_cut_to_the_menu_and_kept_whole() {
    let mut harness = Harness::builder()
        .with_size([2.0 * MENU_WIDTH, 200.0])
        .with_context_setup(|ctx| {
            theme::fonts::install(ctx);
            theme::activate(ctx, ThemePreference::Dark);
            ctx.all_styles_mut(|style| style.interaction.tooltip_delay = 0.0);
        })
        .build_ui(|ui| {
            ui.set_width(MENU_WIDTH);
            entry(ui, icons::ARROWS_CLOCKWISE, "Update checkout", Some(REASON), None, true);
        });
    harness.run();
    let node = harness.get_by_label("Update checkout");
    let row = node.rect();
    assert_eq!(node.value().as_deref(), Some(REASON), "the whole reason is the entry's value");
    let mut lines = Vec::new();
    for clipped in &harness.output().shapes {
        painted_text(&clipped.shape, "1 behind · git refused", &mut lines);
    }
    let [line] = lines.as_slice() else {
        panic!("one second line painted: {lines:?}");
    };
    assert!(
        line.right() <= row.right(),
        "the second line ends inside the menu's row: {line:?} in {row:?}"
    );

    harness.hover_at(row.center());
    harness.run();
    assert!(harness.query_by_label(REASON).is_some(), "the hover text holds the whole reason");
}
