//! A card's header: chevron (overview only), the card's mark and name, the row count and, at the
//! right end, how current the card is: the freshness chip ([`cv_widgets::freshness`]) with its
//! action (Retry, Retry now, Refresh, or a failure's way out: Fix, Authorize, Remove star, Open
//! repositories, a source's own), or its words alone on a collapsed card. The Favorites card's
//! context menu hides its lane. While a refresh the user asked for runs, a bar on the header's
//! bottom line says so ([`super::refresh_bar`]); the header's accessible name ends with the chip's
//! state.

use cv_base::theme::{self, Palette, icons, style};
use cv_runtime::route::Navigator;
use cv_widgets::freshness::{self, ChipAction};
use cv_widgets::numbers::counted;
use cv_widgets::{buttons, elide, provider_icon, row, star};
use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Layout, Painter, Rect, Sense, Ui, UiBuilder,
    pos2, vec2,
};

use super::super::actions::way_out;
use super::{CHIP_HEIGHT, Group, Header, ListAction, ROW_PADDING, chip_width, paint_chip};

/// The Favorites card's menu entry; the overview's star tool and Settings bring the lane back.
const HIDE_LANE: &str = "Hide the Favorites lane";
/// The size of a header's caret glyph.
const CARET_SIZE: f32 = 14.0;
/// From the caret's left edge to the mark after it.
const CARET_TO_MARK: f32 = 24.0;
/// From a header's mark to its title.
pub(super) const MARK_TO_TITLE: f32 = 26.0;
/// The room of a collapsed card's freshness words.
const COMPACT_WIDTH: f32 = 160.0;

/// In the overview the whole header toggles the card (click, Enter, Space). A connection's card
/// names the connection and its platform; the Favorites card leads with a filled star and counts
/// its repositories.
pub(crate) fn paint(
    ui: &mut Ui,
    rect: Rect,
    group: &Group<'_>,
    (is_collapsible, navigator): (bool, &mut Navigator),
) -> Option<ListAction> {
    let palette = theme::palette(ui.ctx());
    let key = group.key();
    let (name, detail) = text(group);
    let toggle = is_collapsible.then(|| toggle(ui, rect, group, &name, &detail));
    let painter = ui.painter_at(rect);
    let mut left = rect.left() + ROW_PADDING;
    if is_collapsible {
        left = paint_caret(&painter, &palette, left, rect.center().y, group.opening > 0.5);
    }
    let mark = Rect::from_center_size(
        pos2(left + icons::SIZE / 2.0, rect.center().y),
        vec2(icons::SIZE, icons::SIZE),
    );
    match group.header {
        Header::Connection(result) => {
            provider_icon::paint(&painter, &palette, mark.center(), icons::SIZE, result.kind);
            provider_icon::interact(
                ui,
                mark,
                ui.scope_id().with(("group_platform", key)),
                result.kind,
                &result.base_url,
            );
        }
        Header::Favorites { .. } => {
            star::paint(&painter, &palette, mark.center(), icons::SIZE, true, 0.0);
        }
    }
    let right = paint_count(&painter, &palette, rect, group.count);
    let (right, picked) = freshness_chip(ui, (rect, right), group, &name, navigator);
    let title_left = left + MARK_TO_TITLE;
    // Over the header's toggle a title of its own would not get the pointer: the toggle names it.
    let hover_key = toggle.is_none().then_some(key);
    let room = title_left..=right;
    let is_cut = paint_title(ui, &painter, room, rect.center().y, (&name, &detail), hover_key);
    let action =
        toggle.and_then(|response| toggle_action(response, group, is_cut.then_some(name.as_str())));
    picked.or(action)
}

/// The card's freshness, ending at `right`: the chip on an open card, its words on a collapsed
/// one. Returns where the title's room ends and the chip's action; a way out that needs only the
/// window or the `navigator` is taken here.
fn freshness_chip(
    ui: &mut Ui,
    (rect, right): (Rect, f32),
    group: &Group<'_>,
    name: &str,
    navigator: &mut Navigator,
) -> (f32, Option<ListAction>) {
    let Some(state) = &group.freshness else {
        return (right, None);
    };
    let is_open = group.opening > 0.5;
    let width = if is_open { freshness::width(ui.ctx()) } else { COMPACT_WIDTH };
    let slot = Rect::from_x_y_ranges(right - width..=right, rect.y_range());
    let mut child =
        ui.new_child(UiBuilder::new().max_rect(slot).layout(Layout::right_to_left(Align::Center)));
    let picked = state.with_chip(|chip| {
        if is_open {
            freshness::show(&mut child, name, chip)
        } else {
            freshness::show_compact(&mut child, chip);
            None
        }
    });
    let action = match picked {
        Some(ChipAction::Refresh | ChipAction::Retry) => {
            Some(ListAction::RefreshCard(group.key().to_owned()))
        }
        Some(ChipAction::RetryNow) => {
            state.origin().map(|origin| ListAction::RetryNow(origin.into()))
        }
        Some(action) => state.way_out(action).and_then(|way| way_out(way, ui.ctx(), navigator)),
        None => None,
    };
    // The chip draws from the slot's right end; the title may use what its text leaves.
    let used = child.min_rect().left().max(slot.left()).min(right);
    (used - style::SPACE_S, action)
}

/// The caret of a header that opens and closes, at `left`; returns the left of the mark after
/// it. The card headers and the section headers share it, so their marks and titles line up.
pub(super) fn paint_caret(
    painter: &Painter,
    palette: &Palette,
    left: f32,
    center_y: f32,
    is_open: bool,
) -> f32 {
    let caret = if is_open { icons::CARET_DOWN } else { icons::CARET_RIGHT };
    painter.text(
        pos2(left + CARET_SIZE / 2.0, center_y),
        Align2::CENTER_CENTER,
        caret,
        FontId::proportional(CARET_SIZE),
        palette.text_secondary,
    );
    left + CARET_TO_MARK
}

/// The card's name and the detail after it, between `room`'s ends: a wide font or a narrow
/// window drops the detail first, then cuts the name, which reads in full on hover of the title
/// (under `hover_key`) or of the header's toggle. Returns whether the name was cut.
fn paint_title(
    ui: &Ui,
    painter: &Painter,
    room: std::ops::RangeInclusive<f32>,
    center_y: f32,
    (name, detail): (&str, &str),
    hover_key: Option<&str>,
) -> bool {
    let palette = theme::palette(ui.ctx());
    let (left, right) = (*room.start(), *room.end());
    let font = theme::fonts::semibold_font(style::BODY_SIZE);
    let title = elide::line(painter, name, font, palette.text, right - left);
    let title_rect = Rect::from_min_size(pos2(left, center_y - title.size().y / 2.0), title.size());
    let is_cut = title.elided;
    painter.galley(title_rect.min, title, palette.text);
    if is_cut {
        if let Some(key) = hover_key {
            let id = ui.scope_id().with(("group_title", key));
            ui.interact(title_rect, id, Sense::hover()).on_hover_text(name);
        }
        return true;
    }
    let detail = painter.layout_no_wrap(
        detail.to_owned(),
        FontId::proportional(style::SMALL_SIZE),
        palette.text_secondary,
    );
    let detail_left = title_rect.right() + style::SPACE_S;
    if detail_left + detail.size().x <= right {
        let top = center_y - detail.size().y / 2.0;
        painter.galley(pos2(detail_left, top), detail, palette.text_secondary);
    }
    false
}

/// The card's name: its connection's, or "Favorites".
pub(super) fn name(group: &Group<'_>) -> String {
    match group.header {
        Header::Connection(result) => result.connection_name.clone(),
        Header::Favorites { .. } => "Favorites".to_owned(),
    }
}

/// The card's name and the detail after it.
fn text(group: &Group<'_>) -> (String, String) {
    match &group.header {
        Header::Connection(result) => (name(group), result.kind.label().to_owned()),
        Header::Favorites { repositories, hidden } => {
            let detail = match (repositories, hidden) {
                (0, 0) => "Starred repositories from every connection".to_owned(),
                (listed, 0) => counted(*listed, "repository", "repositories"),
                (listed, hidden) => {
                    format!("{}, {hidden} hidden", counted(*listed, "repository", "repositories"))
                }
            };
            (name(group), detail)
        }
    }
}

/// The whole header as the button that collapses or expands the card.
fn toggle(ui: &Ui, rect: Rect, group: &Group<'_>, name: &str, detail: &str) -> egui::Response {
    let is_open = group.opening > 0.5;
    let response =
        ui.interact(rect, ui.scope_id().with(("group_header", group.key())), Sense::click());
    let count = group.count.map_or_else(String::new, |count| {
        format!(", {}", counted(count, "pull request", "pull requests"))
    });
    let state = if is_open { "expanded" } else { "collapsed" };
    // The Favorites card's detail (how many repositories) is part of what it is; a connection's
    // platform is in its mark.
    let detail = if matches!(group.header, Header::Favorites { .. }) {
        format!(" ({detail})")
    } else {
        String::new()
    };
    let freshness = group.freshness.as_ref();
    let suffix =
        freshness.map_or_else(String::new, |state| state.with_chip(freshness::state_suffix));
    let accessible = format!("{name}{detail}{count}, {state}{suffix}");
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &accessible));
    let fill = row::state_fill(ui, &response, Color32::TRANSPARENT);
    if fill != Color32::TRANSPARENT {
        let bottom = if group.opening > 0.0 { 0 } else { style::RADIUS_CARD };
        let corner =
            CornerRadius { nw: style::RADIUS_CARD, ne: style::RADIUS_CARD, sw: bottom, se: bottom };
        ui.painter().rect_filled(rect.shrink(1.0), corner, fill);
    }
    cv_widgets::focus::ring(ui, &response, rect);
    response
}

/// What a click on the header's toggle asks; its tooltip names the card when the title is cut.
fn toggle_action(
    response: egui::Response,
    group: &Group<'_>,
    cut_name: Option<&str>,
) -> Option<ListAction> {
    let tooltip = if group.opening > 0.5 { "Collapse" } else { "Expand" };
    let response = match cut_name {
        Some(name) => response.on_hover_text(format!(
            "{name}
{tooltip}"
        )),
        None => response.on_hover_text(tooltip),
    };
    if matches!(group.header, Header::Favorites { .. }) && hides_lane(&response) {
        return Some(ListAction::HideFavoritesLane);
    }
    if !response.clicked() {
        return None;
    }
    Some(match group.header {
        Header::Connection(result) => {
            ListAction::ToggleConnectionCard(result.connection_id.clone())
        }
        Header::Favorites { .. } => ListAction::ToggleFavoritesCard,
    })
}

/// The Favorites header's context menu; true when "Hide the Favorites lane" was picked.
fn hides_lane(response: &egui::Response) -> bool {
    let mut hides = false;
    response.context_menu(|ui| {
        if buttons::menu_item(ui, icons::EYE_SLASH, HIDE_LANE, None, None).clicked() {
            hides = true;
            ui.close();
        }
    });
    hides
}

/// The row count in a chip at the header's right end; returns where the room before it ends.
fn paint_count(painter: &Painter, palette: &Palette, rect: Rect, count: Option<usize>) -> f32 {
    let right = rect.right() - ROW_PADDING;
    let Some(count) = count else {
        return right;
    };
    let galley = painter.layout_no_wrap(
        count.to_string(),
        FontId::proportional(style::SMALL_SIZE),
        palette.text_secondary,
    );
    let width = chip_width(&galley);
    let chip = Rect::from_min_size(
        pos2(right - width, rect.center().y - CHIP_HEIGHT / 2.0),
        vec2(width, CHIP_HEIGHT),
    );
    paint_chip(painter, chip, galley, (palette.surface_subtle, palette.text_secondary), None);
    chip.left() - style::SPACE_S
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use egui::accesskit::Role;
    use egui::{Rect, pos2, vec2};
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use review_core::{ProviderKind, WallTime};

    use super::super::{Group, Header};
    use crate::pull_request_list::list_rows::tests::row;
    use crate::pull_request_list::queries::{ConnectionResult, Moment, card_freshness};

    const ANSWERED: WallTime = WallTime::from_unix_millis(1_700_000_000_000);

    /// Whether `gl`'s header with one pull request, answered two minutes before and drawn
    /// `opening` that far, is the button named `name`.
    fn is_named(opening: f32, name: &str) -> bool {
        let result = ConnectionResult::loaded_for_test("gl", ProviderKind::GitLab, vec![row(1)])
            .answered_at_for_test(ANSWERED, false);
        let moment = Moment::at(ANSWERED.plus(Duration::from_secs(120)));
        let mut harness = Harness::builder()
            .with_size([900.0, 120.0])
            .with_context_setup(cv_base::theme::fonts::install)
            .build_ui(|ui| {
                let group = Group {
                    header: Header::Connection(&result),
                    count: Some(1),
                    body: Vec::new(),
                    opening,
                    opacity: 1.0,
                    refresh: None,
                    freshness: card_freshness::of(&result, &moment),
                };
                let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 56.0));
                super::paint(
                    ui,
                    rect,
                    &group,
                    (true, &mut cv_runtime::route::Navigator::default()),
                );
            });
        harness.run();
        harness.query_by_role_and_label(Role::Button, name).is_some()
    }

    /// The header's name ends with how current the card is, for a screen reader; an open card
    /// shows the chip, whose label refreshes the card, a collapsed one its words.
    #[test]
    fn a_card_names_its_pull_requests_and_its_check_time() {
        assert!(is_named(1.0, "gl, 1 pull request, expanded, checked 2 min ago"));
        assert!(is_named(1.0, "Refresh gl"), "the open card's chip refreshes it");
        assert!(is_named(0.0, "gl, 1 pull request, collapsed, checked 2 min ago"));
        assert!(!is_named(0.0, "Refresh gl"), "a collapsed card shows the words alone");
    }
}
