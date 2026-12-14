//! A searchable select: closed, a field-sized button with a leading icon, the chosen item and a
//! caret; open, one list under it with a search field that has the keyboard and the items the
//! search keeps. ↑/↓ move the highlight, Enter picks, Esc closes; a click picks too. The opening
//! keyboard sits on the current item, so Enter right away keeps it.
//!
//! The widget filters by the search itself (case-insensitive, on the label) and hands the search
//! back while the list is open, so a caller whose items are only the first page of a long list
//! (branches) can ask its platform for the rest and pass the answers in on a later frame.
//!
//! Search and highlight live in egui's temp memory only while the list is open; every opening
//! starts fresh. The rows are [`style::ROW_COMPACT`] tall: the label gets the room first, a dim
//! detail (a time, a platform) follows right-aligned only when it fits whole, a badge ("default")
//! sits after the label. The current item carries a check mark in a slot that is always kept, so
//! no text runs under it.

use cv_base::theme::{self, Palette, icons, style};
use egui::{
    Align2, Color32, FontId, Frame, Key, Margin, Modifiers, Popup, PopupCloseBehavior, Rect,
    RectAlign, Response, RichText, Sense, Stroke, StrokeKind, TextEdit, Ui, WidgetInfo, pos2, vec2,
};

use crate::{elide, focus, row};

/// The open list scrolls past this height.
const LIST_HEIGHT: f32 = 320.0;
/// The open list is at least this wide, so a long branch name keeps room beside its time.
const MIN_POPUP_WIDTH: f32 = 320.0;
/// From a block's edge to its leading or trailing slot.
const INSET: f32 = style::SPACE_M;
/// The leading icon and the trailing check mark: the slots' width.
const SLOT: f32 = 16.0;
/// Between a slot and the text, and between the text's parts.
const GAP: f32 = style::SPACE_S;

/// One choice of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// What picking it shows on the button, and what the search matches.
    pub label: String,
    /// Dim text at the row's right end ("2 days ago"); left out when it does not fit whole.
    pub detail: String,
    /// A small outlined tag after the label ("default").
    pub badge: Option<&'static str>,
}

impl Item {
    pub fn new(label: impl Into<String>) -> Self {
        Self { label: label.into(), detail: String::new(), badge: None }
    }
}

/// How the picker shows and what it is called.
#[derive(Debug, Clone, Copy)]
pub struct Picker<'a> {
    /// Unique within the parent `Ui`.
    pub id_salt: &'a str,
    /// The control's name for screen readers and its hover, e.g. "Target branch".
    pub name: &'a str,
    /// The leading icon of the button and of every row.
    pub icon: &'static str,
    /// The chosen item's label; `None` shows `placeholder` dimmed.
    pub current: Option<&'a str>,
    pub placeholder: &'a str,
    /// The search field's hint, e.g. "Search branches".
    pub search_hint: &'a str,
    pub width: f32,
    /// Items are still on their way: the list says so instead of "nothing matches".
    pub is_loading: bool,
    /// Why the items could not be listed; the list says so, with Retry, instead of "nothing to
    /// choose from".
    pub problem: Option<&'a str>,
    pub is_enabled: bool,
}

/// What the picker did this frame.
#[derive(Debug)]
pub struct Shown {
    /// The closed button, for focus and layout.
    pub response: Response,
    /// The index into the items of the one picked this frame.
    pub picked: Option<usize>,
    /// The search, trimmed, while the list is open; `None` while closed.
    pub search: Option<String>,
    /// Retry under [`Picker::problem`] was clicked: the caller asks for the items again.
    pub retry: bool,
}

/// The open list's search and the label the keyboard is on.
#[derive(Clone, Default)]
struct OpenList {
    search: String,
    highlighted: Option<String>,
}

/// The button and, while open, its list.
pub fn show(ui: &mut Ui, picker: &Picker<'_>, items: &[Item]) -> Shown {
    let palette = theme::palette(ui.ctx());
    let size = vec2(picker.width, style::CONTROL_HEIGHT);
    let sense = if picker.is_enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let name = picker.name;
    let shown_value = picker.current.unwrap_or(picker.placeholder);
    response.widget_info(|| {
        WidgetInfo::labeled(
            egui::Role::ComboBox,
            picker.is_enabled,
            format!("{name}: {shown_value}"),
        )
    });
    let popup_id = Popup::default_response_id(&response);
    let is_open = Popup::is_id_open(ui.ctx(), popup_id);
    let is_cut = paint_button(ui, &palette, &response, rect, picker, is_open);
    let response = if is_cut && !is_open {
        response.on_hover_text(format!("{name}: {shown_value}"))
    } else {
        response
    };

    attached(ui, response, rect, picker, items)
}

/// The list alone, opened and closed by `toggle` and placed under `anchor`: an element that is
/// already on screen (a branch chip) becomes the picker without a button of its own. `toggle` is
/// handed back as [`Shown::response`] and gets the keyboard back when the list closes.
pub fn attached(
    ui: &mut Ui,
    toggle: Response,
    anchor: Rect,
    picker: &Picker<'_>,
    items: &[Item],
) -> Shown {
    let palette = theme::palette(ui.ctx());
    let response = toggle;
    let popup_id = Popup::default_response_id(&response);
    let state_id = response.id.with("open_list");
    let room = ui.ctx().content_rect().width() - 2.0 * style::SPACE_S;
    let width = anchor.width().max(MIN_POPUP_WIDTH).min(room);
    let listed = Popup::from_toggle_button_response(&response)
        .anchor(anchor)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .align(RectAlign::BOTTOM_START)
        .width(width)
        .frame(Frame::popup(ui.style()).inner_margin(Margin::same(style::SPACE_S as i8)))
        .gap(style::SPACE_XS)
        .accessible_name(picker.name)
        .show(|ui| {
            let kept = ui.data(|data| data.get_temp::<OpenList>(state_id));
            let just_opened = kept.is_none();
            let mut state = kept.unwrap_or_else(|| OpenList {
                search: String::new(),
                highlighted: picker.current.map(str::to_owned),
            });
            let asks = list(ui, &palette, picker, items, &mut state, just_opened);
            let search = state.search.trim().to_owned();
            if !asks.closes {
                ui.data_mut(|data| data.insert_temp(state_id, state));
            }
            (asks, search)
        });
    let Some(listed) = listed else {
        ui.data_mut(|data| data.remove::<OpenList>(state_id));
        return Shown { response, picked: None, search: None, retry: false };
    };
    let (asks, search) = listed.inner;
    if asks.closes {
        Popup::close_id(ui.ctx(), popup_id);
        ui.data_mut(|data| data.remove::<OpenList>(state_id));
        // Back on the button, so Tab goes on to the next field.
        response.request_focus();
    }
    let search = (!asks.closes).then_some(search);
    Shown { response, picked: asks.picked, search, retry: asks.retry }
}

/// Outlined like a text field; the accent outline while open. True when the label was cut.
fn paint_button(
    ui: &Ui,
    palette: &Palette,
    response: &Response,
    rect: Rect,
    picker: &Picker<'_>,
    is_open: bool,
) -> bool {
    let painter = ui.painter();
    let hover = row::hover_amount(ui, response);
    let fill = if !picker.is_enabled {
        palette.surface_subtle
    } else if response.is_pointer_button_down_on() {
        palette.pressed
    } else {
        theme::motion::mix(palette.surface, palette.hover, hover * 0.6)
    };
    let outline = if is_open { palette.accent } else { palette.border_strong };
    painter.rect(rect, style::RADIUS_CONTROL, fill, Stroke::new(1.0, outline), StrokeKind::Inside);
    let middle = rect.center().y;
    let lead = rect.left() + INSET + SLOT / 2.0;
    let trail = rect.right() - INSET - SLOT / 2.0;
    let text_color = if picker.is_enabled { palette.text } else { palette.text_disabled };
    painter.text(
        pos2(lead, middle),
        Align2::CENTER_CENTER,
        picker.icon,
        icons::rest_font(palette, icons::SIZE),
        palette.text_secondary,
    );
    let (label, color) = match picker.current {
        Some(current) => (current, text_color),
        None => (picker.placeholder, palette.text_secondary),
    };
    let room = (trail - SLOT / 2.0 - GAP) - (lead + SLOT / 2.0 + GAP);
    let font = FontId::proportional(style::BODY_SIZE);
    let galley = elide::line(painter, label, font, color, room.max(0.0));
    let is_cut = galley.elided;
    painter.galley(pos2(lead + SLOT / 2.0 + GAP, middle - galley.size().y / 2.0), galley, color);
    let caret = if is_open { icons::CARET_UP } else { icons::CARET_DOWN };
    painter.text(
        pos2(trail, middle),
        Align2::CENTER_CENTER,
        caret,
        icons::rest_font(palette, icons::SIZE_SMALL),
        palette.text_secondary,
    );
    focus::ring(ui, response, rect);
    is_cut
}

/// What the open list did this frame.
struct ListAsks {
    picked: Option<usize>,
    /// An item was picked or Esc pressed.
    closes: bool,
    /// Retry under the problem was clicked.
    retry: bool,
}

/// The search field, then the items it keeps; the keys move the highlight before the field reads
/// them.
fn list(
    ui: &mut Ui,
    palette: &Palette,
    picker: &Picker<'_>,
    items: &[Item],
    state: &mut OpenList,
    just_opened: bool,
) -> ListAsks {
    ui.spacing_mut().item_spacing.y = style::SPACE_S;
    let (up, down, enter, escape) = ui.input_mut(|input| {
        (
            input.consume_key(Modifiers::NONE, Key::ArrowUp),
            input.consume_key(Modifiers::NONE, Key::ArrowDown),
            input.consume_key(Modifiers::NONE, Key::Enter),
            input.consume_key(Modifiers::NONE, Key::Escape),
        )
    });
    let field = search_field(ui, palette, picker.search_hint, &mut state.search);
    if just_opened {
        field.request_focus();
    }
    if field.changed() {
        state.highlighted = None;
    }

    let kept = matches(&state.search, items);
    let mut at = highlight(items, &kept, state.highlighted.as_deref());
    let moved = up || down;
    if let Some(index) = at.and_then(|at| kept.iter().position(|&item| item == at)) {
        let step = if up {
            index.saturating_sub(1)
        } else {
            (index + usize::from(down)).min(kept.len() - 1)
        };
        at = Some(kept[step]);
    }
    if moved {
        focus::use_keyboard(ui.ctx());
    }
    state.highlighted = at.map(|index| items[index].label.clone());
    let mut picked = at.filter(|_| enter);
    let mut retry = false;

    // The popup's area keeps the height of the frame it opened on ("Loading…"); without the
    // minimum the list would stay that short once the items arrive and scroll inside it.
    egui::ScrollArea::vertical()
        .id_salt("picker_items")
        .max_height(LIST_HEIGHT)
        .min_scrolled_height(LIST_HEIGHT)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if kept.is_empty() {
                retry = empty_note(ui, palette, picker, &state.search);
            }
            for &index in &kept {
                let item = &items[index];
                let is_current = picker.current == Some(item.label.as_str());
                let response =
                    item_row(ui, palette, picker.icon, item, at == Some(index), is_current);
                if at == Some(index) && moved {
                    response.scroll_to_me(None);
                }
                if response.clicked() {
                    picked = Some(index);
                }
            }
        });
    ListAsks { picked, closes: picked.is_some() || escape, retry }
}

/// Why the list holds no item: loading, nothing listed, nothing matching `search`, or the
/// problem in the error colour with its icon and Retry. True when Retry was clicked.
fn empty_note(ui: &mut Ui, palette: &Palette, picker: &Picker<'_>, search: &str) -> bool {
    let margin = Margin::symmetric(INSET as i8, style::SPACE_S as i8);
    Frame::new()
        .inner_margin(margin)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = style::SPACE_S;
            if let Some(problem) = picker.problem.filter(|_| !picker.is_loading) {
                let text = format!("{} {problem}", icons::WARNING_CIRCLE);
                let note =
                    ui.add(egui::Label::new(RichText::new(text).color(palette.error)).wrap());
                crate::glyph::speak_as(&note, problem);
                return crate::buttons::secondary_icon(ui, icons::ARROW_CLOCKWISE, "Retry")
                    .clicked();
            }
            let note = if picker.is_loading {
                "Loading\u{2026}".to_owned()
            } else if search.trim().is_empty() {
                "Nothing to choose from.".to_owned()
            } else {
                format!("Nothing matches \u{201C}{}\u{201D}.", search.trim())
            };
            ui.label(RichText::new(note).color(palette.text_secondary));
            false
        })
        .inner
}

/// The search field across the list, the magnifier in the leading slot.
fn search_field(ui: &mut Ui, palette: &Palette, hint: &str, search: &mut String) -> Response {
    let width = ui.available_width();
    let text_start = INSET + SLOT + GAP;
    let margin = Margin { left: text_start as i8, right: INSET as i8, top: 0, bottom: 0 };
    let field = ui.add(
        TextEdit::singleline(search)
            .hint_text(format!("{hint}\u{2026}"))
            .margin(margin)
            .min_size(vec2(width, style::CONTROL_HEIGHT))
            .align(Align2::LEFT_CENTER)
            .desired_width(f32::INFINITY),
    );
    let name = hint.to_owned();
    field.widget_info(|| WidgetInfo::labeled(egui::Role::SearchInput, true, &name));
    ui.painter().text(
        pos2(field.rect.left() + INSET + SLOT / 2.0, field.rect.center().y),
        Align2::CENTER_CENTER,
        icons::MAGNIFYING_GLASS,
        icons::rest_font(palette, icons::SIZE),
        palette.text_secondary,
    );
    field
}

/// One row: icon, label, badge, the detail right-aligned when it fits whole, the check mark.
fn item_row(
    ui: &mut Ui,
    palette: &Palette,
    icon: &'static str,
    item: &Item,
    is_highlighted: bool,
    is_current: bool,
) -> Response {
    let size = vec2(ui.available_width(), style::ROW_COMPACT);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| {
        WidgetInfo::selected(egui::Role::ListBoxOption, true, is_current, &item.label)
    });
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let rest = if is_highlighted { palette.selection } else { Color32::TRANSPARENT };
    let fill = row::state_fill(ui, &response, rest);
    if fill != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, style::RADIUS_CONTROL, fill);
    }
    let painter = ui.painter();
    let middle = rect.center().y;
    let lead = rect.left() + INSET + SLOT / 2.0;
    let trail = rect.right() - INSET - SLOT / 2.0;
    painter.text(
        pos2(lead, middle),
        Align2::CENTER_CENTER,
        icon,
        icons::rest_font(palette, icons::SIZE_SMALL),
        palette.text_secondary,
    );
    let text_min = lead + SLOT / 2.0 + GAP;
    let text_max = trail - SLOT / 2.0 - GAP;
    // The detail first, from the right, so the label elides into what is left.
    let small = FontId::proportional(style::SMALL_SIZE);
    let detail = (!item.detail.is_empty()).then(|| {
        painter.layout_no_wrap(item.detail.clone(), small.clone(), palette.text_secondary)
    });
    let badge = item
        .badge
        .map(|badge| painter.layout_no_wrap(badge.to_owned(), small, palette.text_secondary));
    let badge_width =
        badge.as_ref().map_or(0.0, |galley| galley.size().x + 2.0 * style::SPACE_XS + GAP);
    let body = FontId::proportional(style::BODY_SIZE);
    let label_width =
        painter.layout_no_wrap(item.label.clone(), body.clone(), palette.text).size().x;
    let detail_fits = detail.as_ref().is_some_and(|galley| {
        text_min + label_width + badge_width + GAP + galley.size().x <= text_max
    });
    let label_room = text_max - text_min - badge_width;
    let label = elide::line(painter, &item.label, body, palette.text, label_room.max(0.0));
    let is_cut = label.elided || (detail.is_some() && !detail_fits);
    let label_end = text_min + label.size().x;
    painter.galley(pos2(text_min, middle - label.size().y / 2.0), label, palette.text);
    if let Some(badge) = badge {
        paint_badge(painter, palette, badge, pos2(label_end + GAP, middle));
    }
    if let Some(detail) = detail.filter(|_| detail_fits) {
        let left = text_max - detail.size().x;
        painter.galley(pos2(left, middle - detail.size().y / 2.0), detail, palette.text_secondary);
    }
    if is_current {
        painter.text(
            pos2(trail, middle),
            Align2::CENTER_CENTER,
            icons::CHECK,
            icons::rest_font(palette, icons::SIZE),
            palette.accent_text,
        );
    }
    focus::ring(ui, &response, rect);
    if !is_cut {
        return response;
    }
    let whole = if item.detail.is_empty() {
        item.label.clone()
    } else {
        format!("{}\n{}", item.label, item.detail)
    };
    response.on_hover_text(whole)
}

/// A badge's text in a thin outline, from `at`'s x, centred on its y.
fn paint_badge(
    painter: &egui::Painter,
    palette: &Palette,
    badge: std::sync::Arc<egui::Galley>,
    at: egui::Pos2,
) {
    let size = badge.size();
    let tag = Rect::from_min_size(
        pos2(at.x, at.y - size.y / 2.0 - 1.0),
        vec2(size.x + 2.0 * style::SPACE_XS, size.y + 2.0),
    );
    painter.rect_stroke(
        tag,
        style::RADIUS_CONTROL,
        Stroke::new(1.0, palette.border_strong),
        StrokeKind::Inside,
    );
    painter.galley(
        pos2(at.x + style::SPACE_XS, at.y - size.y / 2.0),
        badge,
        palette.text_secondary,
    );
}

/// The indices of the items whose label contains `search`, ignoring case and the spaces around
/// it, in the items' order. An empty search keeps every item.
pub fn matches(search: &str, items: &[Item]) -> Vec<usize> {
    let needle = search.trim().to_lowercase();
    items
        .iter()
        .enumerate()
        .filter(|(_, item)| item.label.to_lowercase().contains(&needle))
        .map(|(index, _)| index)
        .collect()
}

/// Where the keyboard is: on the item labelled `kept` while the search keeps it, else on the first
/// match; nowhere when nothing matches.
fn highlight(items: &[Item], kept_indices: &[usize], kept: Option<&str>) -> Option<usize> {
    kept.and_then(|label| kept_indices.iter().copied().find(|&index| items[index].label == label))
        .or_else(|| kept_indices.first().copied())
}

#[cfg(test)]
mod tests {
    use super::{Item, highlight, matches};

    fn items() -> Vec<Item> {
        ["feature/picker", "main", "fix/Picker-cache"].into_iter().map(Item::new).collect()
    }

    #[test]
    fn a_search_keeps_labels_that_contain_it_ignoring_case_and_spaces() {
        let items = items();
        assert_eq!(matches("", &items), [0, 1, 2]);
        assert_eq!(matches("  PICKER ", &items), [0, 2]);
        assert_eq!(matches("nothing", &items), [] as [usize; 0]);
    }

    #[test]
    fn the_highlight_stays_on_its_item_and_falls_back_to_the_first_match() {
        let items = items();
        assert_eq!(highlight(&items, &[0, 1, 2], Some("main")), Some(1));
        assert_eq!(highlight(&items, &[0, 2], Some("main")), Some(0), "main was filtered out");
        assert_eq!(highlight(&items, &[2], None), Some(2));
        assert_eq!(highlight(&items, &[], Some("main")), None);
    }
}
