//! The person picker's geometry, read from the accessibility tree and the painted shapes: the open
//! list's blocks share one column, its avatars and the magnifier one centre line, its gaps one
//! size; the closed button's parts sit on one centre line with mirrored insets.

use cv_base::theme::{self, icons, style};
use cv_testkit::Clicks;
use egui::epaint::{CircleShape, TextShape};
use egui::{Pos2, Rect, Shape};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use review_core::{ProviderKind, UserIdentity};
use review_store::{ListFilters, ListPerson, PersonRole, ThemePreference};

use super::column::{BLOCK_GAP, ROW_AVATAR, SEARCH};

/// A long name whose login cannot follow it whole.
const LONG_NAME: &str = "Info Creative Allocation";
const LONG_LOGIN: &str = "info@creative-allocation.example";

fn person(id: &str, name: &str, login: &str) -> UserIdentity {
    UserIdentity {
        id: id.to_owned(),
        display_name: name.to_owned(),
        login: Some(login.to_owned()),
        avatar_url: None,
    }
}

/// The picker filtering by the long-named person, in a window of `width`.
fn picker(width: f32) -> Harness<'static, ListFilters> {
    let me = person("1", "Ada Lovelace", "ada");
    // By name, as `known` lists them.
    let known = vec![person("2", "Grace Hopper", "grace"), person("7", LONG_NAME, LONG_LOGIN)];
    let filters = ListFilters {
        repository_role: PersonRole::CreatedBy,
        repository_person: Some(ListPerson::Someone {
            id: "7".to_owned(),
            login: Some(LONG_LOGIN.to_owned()),
            display_name: LONG_NAME.to_owned(),
        }),
        ..ListFilters::default()
    };
    let mut harness = Harness::builder()
        .with_size([width, 600.0])
        .with_context_setup(|ctx| {
            theme::fonts::install(ctx);
            theme::activate(ctx, ThemePreference::Dark);
        })
        .build_ui_state(
            move |ui, filters: &mut ListFilters| {
                super::picker::show(ui, filters, Some(&me), || known.clone(), ProviderKind::GitHub);
            },
            filters,
        );
    harness.run();
    harness
}

fn flatten(shape: &Shape, into: &mut Vec<Shape>) {
    match shape {
        Shape::Vec(shapes) => shapes.iter().for_each(|shape| flatten(shape, into)),
        shape => into.push(shape.clone()),
    }
}

fn shapes(harness: &Harness<'_, ListFilters>) -> Vec<Shape> {
    let mut all = Vec::new();
    for clipped in &harness.output().shapes {
        flatten(&clipped.shape, &mut all);
    }
    all
}

fn text_rect(text: &TextShape) -> Rect {
    text.galley.rect.translate(text.pos.to_vec2())
}

/// The rects of the painted texts `wanted` accepts.
fn painted(shapes: &[Shape], wanted: impl Fn(&str) -> bool) -> Vec<Rect> {
    shapes
        .iter()
        .filter_map(|shape| match shape {
            Shape::Text(text) if wanted(text.galley.text()) => Some(text_rect(text)),
            _ => None,
        })
        .collect()
}

fn one(shapes: &[Shape], wanted: &str) -> Pos2 {
    let found = painted(shapes, |text| text == wanted);
    assert_eq!(found.len(), 1, "one {wanted:?} painted");
    found[0].center()
}

/// Centres of the filled circles of `radius`: the avatars.
fn circles(shapes: &[Shape], radius: f32) -> Vec<Pos2> {
    shapes
        .iter()
        .filter_map(|shape| match shape {
            Shape::Circle(CircleShape { center, radius: found, .. })
                if (found - radius).abs() < 0.01 =>
            {
                Some(*center)
            }
            _ => None,
        })
        .collect()
}

fn same(a: f32, b: f32, what: &str) {
    assert!((a - b).abs() <= 0.5, "{what}: {a} vs {b}");
}

#[test]
fn the_closed_button_centres_avatar_text_and_x_on_one_line_with_mirrored_insets() {
    let harness = picker(800.0);
    let button = harness.get_by_role(egui::Role::ComboBox).rect();
    let clear = harness.get_by_label("Remove person filter").rect();
    same(button.right(), clear.left(), "the X ends the button");
    let shapes = shapes(&harness);
    let avatar = circles(&shapes, 10.0);
    assert_eq!(avatar.len(), 1, "the chosen person's avatar");
    let avatar = avatar[0];
    let label = painted(&shapes, |text| text.starts_with("Created by"));
    assert_eq!(label.len(), 1, "the button's text");
    let x = one(&shapes, icons::X);
    let middle = button.center().y;
    same(label[0].center().y, middle, "the text on the button's centre line");
    same(avatar.y, middle, "the avatar on the button's centre line");
    same(x.y, middle, "the X on the button's centre line");
    same(avatar.x - button.left(), clear.right() - x.x, "the X as far in as the avatar");
}

#[test]
fn the_open_list_shares_one_column_one_lead_line_and_one_gap() {
    let mut harness = picker(800.0);
    let button = harness.get_by_role(egui::Role::ComboBox).rect();
    harness.click_at(button);
    harness.run();
    let created = harness.get_by_label("Created by").rect();
    let reviewed = harness.get_by_label("Reviewed by").rect();
    let search = harness.get_by_label(SEARCH).rect();
    let rows: Vec<Rect> = ["Anyone", "Me", "Grace Hopper", LONG_NAME]
        .iter()
        .map(|name| harness.get_by_label(name).rect())
        .collect();

    // One column: segment, search field and rows share both edges.
    for (block, what) in rows.iter().map(|row| (*row, "a row")).chain([(search, "the search")]) {
        same(block.left(), created.left(), &format!("{what}'s left edge"));
        same(block.right(), reviewed.right(), &format!("{what}'s right edge"));
    }
    same(created.width(), reviewed.width(), "the segment's halves");
    same(created.right(), reviewed.left(), "the halves meet");

    // One gap between the blocks; rows of one height, back to back.
    same(search.top() - created.bottom(), BLOCK_GAP, "segment to search");
    same(rows[0].top() - search.bottom(), BLOCK_GAP, "search to the first row");
    for pair in rows.windows(2) {
        same(pair[1].top(), pair[0].bottom(), "rows back to back");
    }
    for row in &rows {
        same(row.height(), style::ROW_COMPACT, "a row's height");
    }

    // The popup under the button, on its left edge, at least its comfortable width.
    let popup = harness
        .ctx
        .memory(|memory| {
            memory
                .layer_ids()
                .filter(|layer| layer.order == egui::Order::Foreground)
                .find_map(|layer| memory.area_rect(layer.id))
        })
        .expect("the open list");
    same(popup.left(), button.left(), "the list's left edge on the button's");
    assert!(popup.width() >= 300.0, "the list's comfortable width: {popup:?}");
    same(created.left() - popup.left(), popup.right() - reviewed.right(), "the frame's sides");

    let shapes = shapes(&harness);
    // The segment's labels centred in their halves.
    same(one(&shapes, "Created by").x, created.center().x, "\"Created by\" centred");
    same(one(&shapes, "Reviewed by").x, reviewed.center().x, "\"Reviewed by\" centred");

    // One lead line: the magnifier and every row's avatar; the check mark mirrors it.
    let magnifier = one(&shapes, icons::MAGNIFYING_GLASS);
    same(magnifier.y, search.center().y, "the magnifier on the search's centre line");
    let avatars = circles(&shapes, ROW_AVATAR / 2.0);
    assert_eq!(avatars.len(), rows.len(), "one avatar per row: {avatars:?}");
    for (avatar, row) in avatars.iter().zip(&rows) {
        same(avatar.x, magnifier.x, "an avatar under the magnifier");
        same(avatar.y, row.center().y, "an avatar on its row's centre line");
    }
    let check = one(&shapes, icons::CHECK);
    let current = rows[3];
    same(check.y, current.center().y, "the check mark on its row's centre line");
    same(current.right() - check.x, magnifier.x - current.left(), "the check mark mirrors");

    // A login shows whole or not at all.
    assert_eq!(painted(&shapes, |text| text == "grace").len(), 1, "a short login shows");
    assert!(
        painted(&shapes, |text| text.starts_with("info@")).is_empty(),
        "a login that cannot follow the name whole is left out"
    );
}

#[test]
fn the_open_list_stays_inside_a_narrow_window() {
    let mut harness = picker(260.0);
    harness.click_at(harness.get_by_role(egui::Role::ComboBox).rect());
    harness.run();
    let search = harness.get_by_label(SEARCH).rect();
    let screen = harness.ctx.content_rect();
    assert!(
        search.left() >= screen.left() && search.right() <= screen.right(),
        "the list fits the window: {search:?} in {screen:?}"
    );
}
