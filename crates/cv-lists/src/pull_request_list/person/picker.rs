//! The person filter's one control. Closed, a header button: "Person" beside the people icon while
//! it filters nothing; once a person is chosen, their avatar and "Created by Ada Lovelace" in the
//! selection tint, cut with an ellipsis (whole on hover), and an X that lifts the filter in one
//! click. Open, one list below it: the role ("Created by | Reviewed by"), a search field that has
//! the keyboard, then "Anyone", "Me" and the people the rows name, each with their avatar. ↑/↓
//! move the highlight, Enter picks, Esc closes. Picking a person closes the list; switching the
//! role keeps it open, so role and person are set in one visit.
//!
//! The search and the highlight live in egui's memory only while the list is open; it opens
//! fresh, on the current choice, every time.
//!
//! Layout: the button's avatar (or icon), text and X (or caret) take mirrored slots
//! (`column::Slots`), all on the button's centre line, so the X sits as far in from the right as
//! the avatar from the left. The list opens under the button with its left edge on the button's,
//! [`POPUP_WIDTH`] wide or as wide as the button, and never wider than the window allows; its
//! blocks share one column (`column`).

use cv_base::theme::{self, icons, motion, style};
use cv_widgets::{avatar, elide, focus, row};
use egui::{
    Align, Align2, Frame, Id, Key, Layout, Margin, Modifiers, Popup, PopupCloseBehavior, Rect,
    RectAlign, Response, Sense, Stroke, StrokeKind, Ui, WidgetInfo, pos2, vec2,
};
use review_core::{ProviderKind, UserIdentity};
use review_store::{ListFilters, ListPerson};

use super::super::toolbar::HEADER_ROW;
use super::choices::{self, Entry, Move};
use super::column::{self, BLOCK_GAP, Slots};
use super::line::{self, Line};
use super::{ANYONE, summary};

/// The closed button: room for "Created by" and a full name; a longer one is cut.
pub(super) const BUTTON_WIDTH: f32 = 228.0;
/// The open list at its comfortable width: room for a long name beside its login.
const POPUP_WIDTH: f32 = 300.0;
/// The people scroll past this height.
const LIST_HEIGHT: f32 = 320.0;
/// The chosen person's avatar on the button: the button's leading and trailing slots' width.
const BUTTON_AVATAR: f32 = 20.0;
/// From the button's edge to its leading or trailing slot.
const BUTTON_INSET: f32 = style::SPACE_S;
/// The X at the button's right end: its trailing slot with the inset on both sides.
const CLEAR_WIDTH: f32 = 2.0 * BUTTON_INSET + BUTTON_AVATAR;
/// The X's name and tooltip; the emptied list's own button is "Clear person filter".
const CLEAR: &str = "Remove person filter";

/// The button and, while open, its list; true when the user changed the role or the person.
pub(super) fn show(
    ui: &mut Ui,
    filters: &mut ListFilters,
    me: Option<&UserIdentity>,
    known: impl FnOnce() -> Vec<UserIdentity>,
    kind: ProviderKind,
) -> bool {
    let size = vec2(BUTTON_WIDTH, HEADER_ROW);
    ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| {
        control(ui, filters, me, known, kind)
    })
    .inner
}

fn control(
    ui: &mut Ui,
    filters: &mut ListFilters,
    me: Option<&UserIdentity>,
    known: impl FnOnce() -> Vec<UserIdentity>,
    kind: ProviderKind,
) -> bool {
    let (rect, _) =
        ui.allocate_exact_size(vec2(BUTTON_WIDTH, style::CONTROL_HEIGHT), Sense::hover());
    let id = ui.make_persistent_id("repository_person");
    let summary = summary(filters, kind);
    // The X takes the right end while a person is chosen; the button keeps the rest.
    // Its centre is the trailing slot's.
    let clear_rect = summary
        .as_ref()
        .map(|_| Rect::from_min_max(pos2(rect.right() - CLEAR_WIDTH, rect.top()), rect.max));
    let face = clear_rect
        .map_or(rect, |clear| Rect::from_min_max(rect.min, pos2(clear.left(), rect.bottom())));
    let button = ui.interact(face, id, Sense::click());
    let popup_id = Popup::default_response_id(&button);
    let is_open = Popup::is_id_open(ui.ctx(), popup_id);
    // Named only when egui asks (accessibility on), not every frame.
    button.widget_info(|| {
        let name = format!("Person: {}", summary.as_deref().unwrap_or(ANYONE));
        WidgetInfo::labeled(egui::Role::ComboBox, true, name)
    });
    let face_shown =
        Face { summary: summary.as_deref(), person: filters.repository_person.as_ref(), me };
    let is_cut = face_shown.paint(ui, &button, rect, is_open);
    let button = if is_open {
        button
    } else if is_cut {
        button.on_hover_text(summary.as_deref().unwrap_or_default())
    } else {
        let reviews = if kind.reviewers_are_assignees() { "is assigned" } else { "reviews" };
        button.on_hover_text(format!("Show the pull requests one person created or {reviews}"))
    };

    let mut changed = false;
    if let Some(clear_rect) = clear_rect
        && clear(ui, id.with("clear"), clear_rect).clicked()
    {
        filters.repository_person = None;
        Popup::close_id(ui.ctx(), popup_id);
        changed = true;
    }

    let state_id = id.with("open_list");
    let room = ui.ctx().content_rect().width() - 2.0 * BLOCK_GAP;
    let width = rect.width().max(POPUP_WIDTH).min(room);
    let shown = Popup::from_toggle_button_response(&button)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .align(RectAlign::BOTTOM_START)
        .width(width)
        .frame(Frame::popup(ui.style()).inner_margin(Margin::same(BLOCK_GAP as i8)))
        .gap(style::SPACE_XS)
        .accessible_name("Choose a person")
        .show(|ui| {
            let kept = ui.data(|data| data.get_temp::<OpenList>(state_id));
            let just_opened = kept.is_none();
            let mut state = kept.unwrap_or_else(|| OpenList::on(filters.repository_person.clone()));
            let asks = list(ui, &mut state, just_opened, (filters, kind), me, known);
            if !asks.closes {
                ui.data_mut(|data| data.insert_temp(state_id, state));
            }
            asks
        });
    match shown {
        Some(shown) if !shown.inner.closes => changed |= shown.inner.changed,
        Some(shown) => {
            changed |= shown.inner.changed;
            Popup::close_id(ui.ctx(), popup_id);
            ui.data_mut(|data| data.remove::<OpenList>(state_id));
        }
        // Closed: the next opening starts fresh.
        None => ui.data_mut(|data| data.remove::<OpenList>(state_id)),
    }
    changed
}

/// What the closed button shows.
struct Face<'a> {
    /// "Created by Ada Lovelace" while a person is chosen.
    summary: Option<&'a str>,
    person: Option<&'a ListPerson>,
    me: Option<&'a UserIdentity>,
}

impl Face<'_> {
    /// Paints the button into `rect`: outlined at rest, in the selection tint with an accent
    /// outline while it filters, the outline accented while its list is open. True when the
    /// text had to be cut.
    fn paint(&self, ui: &Ui, button: &Response, rect: Rect, is_open: bool) -> bool {
        let palette = theme::palette(ui.ctx());
        let is_active = self.summary.is_some();
        let hover = row::hover_amount(ui, button);
        let active = motion::toggle(ui.ctx(), button.id.with("active"), is_active, motion::FAST);
        let rest = motion::mix(palette.surface, palette.selection, active);
        let fill = if button.is_pointer_button_down_on() {
            palette.pressed
        } else {
            motion::mix(rest, palette.hover, hover * 0.6)
        };
        let outline = if is_open {
            palette.accent
        } else {
            motion::mix(palette.border_strong, palette.accent, active)
        };
        let painter = ui.painter();
        painter.rect(
            rect,
            style::RADIUS_CONTROL,
            fill,
            Stroke::new(1.0, outline),
            StrokeKind::Inside,
        );

        let slots = Slots::new(rect.x_range(), BUTTON_INSET, BUTTON_AVATAR);
        let middle = rect.center().y;
        let lead = pos2(slots.lead, middle);
        if let Some(person) = self.person {
            avatar::paint(painter, lead, BUTTON_AVATAR, &line::face_of(person, self.me));
        } else {
            let font = icons::rest_font(&palette, icons::SIZE);
            painter.text(lead, Align2::CENTER_CENTER, icons::USERS, font, palette.text_secondary);
        }
        let (text, color) = match self.summary {
            Some(summary) => (summary, palette.accent_text),
            None => ("Person", palette.text),
        };
        let font = egui::FontId::proportional(style::BODY_SIZE);
        let galley = elide::line(painter, text, font, color, slots.text.span());
        let is_cut = galley.elided;
        painter.galley(pos2(slots.text.min, middle - galley.size().y / 2.0), galley, color);
        // The X (`clear`) takes the trailing slot while a person is chosen, the caret otherwise.
        if !is_active {
            let caret = if is_open { icons::CARET_UP } else { icons::CARET_DOWN };
            painter.text(
                pos2(slots.trail, middle),
                Align2::CENTER_CENTER,
                caret,
                icons::rest_font(&palette, icons::SIZE_SMALL),
                palette.text_secondary,
            );
        }
        focus::ring(ui, button, rect);
        is_cut
    }
}

/// The X inside the button's right end: lifts the filter.
fn clear(ui: &Ui, id: Id, rect: Rect) -> Response {
    let palette = theme::palette(ui.ctx());
    let response = ui.interact(rect, id, Sense::click());
    response.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, CLEAR));
    let fill = row::state_fill(ui, &response, egui::Color32::TRANSPARENT);
    if fill != egui::Color32::TRANSPARENT {
        ui.painter().rect_filled(rect.shrink(style::SPACE_XS), style::RADIUS_CONTROL, fill);
    }
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        icons::X,
        icons::rest_font(&palette, icons::SIZE_SMALL),
        palette.accent_text,
    );
    focus::ring(ui, &response, rect);
    response.on_hover_text(CLEAR)
}

/// The open list's search and the entry the keyboard is on.
#[derive(Clone, Default)]
struct OpenList {
    search: String,
    /// The entry the keyboard is on while the list still holds it.
    highlighted: Option<Entry>,
}

impl OpenList {
    /// A list just opened: no search, the keyboard on the `current` choice.
    fn on(current: Entry) -> Self {
        Self { search: String::new(), highlighted: Some(current) }
    }
}

/// What the open list did this frame.
struct ListAsks {
    /// The role or the person changed.
    changed: bool,
    /// A person was picked or Esc pressed: the list closes.
    closes: bool,
}

/// The role, the search and the entries; the keys move the highlight before anything reads them.
fn list(
    ui: &mut Ui,
    state: &mut OpenList,
    just_opened: bool,
    (filters, kind): (&mut ListFilters, ProviderKind),
    me: Option<&UserIdentity>,
    known: impl FnOnce() -> Vec<UserIdentity>,
) -> ListAsks {
    ui.spacing_mut().item_spacing.y = BLOCK_GAP;
    let mut changed = column::role_segment(ui, &mut filters.repository_role, kind);
    // Before the search field, which would take Enter and the arrows for itself.
    let (up, down, enter, escape) = ui.input_mut(|input| {
        (
            input.consume_key(Modifiers::NONE, Key::ArrowUp),
            input.consume_key(Modifiers::NONE, Key::ArrowDown),
            input.consume_key(Modifiers::NONE, Key::Enter),
            input.consume_key(Modifiers::NONE, Key::Escape),
        )
    });
    let field = column::search_field(ui, &mut state.search);
    if just_opened {
        field.request_focus();
    }
    if field.changed() {
        // A new search starts the keyboard on its first match.
        state.highlighted = None;
    }

    let entries = choices::entries(&state.search, me, known());
    let mut at = choices::highlight(&entries, state.highlighted.as_ref());
    let moved = match (up, down) {
        (true, _) => Some(Move::Up),
        (_, true) => Some(Move::Down),
        _ => None,
    };
    if let Some(step) = moved {
        at = choices::step(at, entries.len(), step);
        focus::use_keyboard(ui.ctx());
    }
    state.highlighted = at.map(|index| entries[index].clone());
    let mut picked = at.filter(|_| enter).map(|index| entries[index].clone());

    egui::ScrollArea::vertical().id_salt("repository_person_list").max_height(LIST_HEIGHT).show(
        ui,
        |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if entries.is_empty() {
                line::no_match(ui, &mut state.search);
            }
            for (index, entry) in entries.iter().enumerate() {
                let is_highlighted = at == Some(index);
                let line = Line { entry, me, is_current: *entry == filters.repository_person };
                let response = line.show(ui, is_highlighted);
                if is_highlighted && moved.is_some() {
                    response.scroll_to_me(None);
                }
                if response.clicked() {
                    picked = Some(entry.clone());
                }
            }
        },
    );
    let closes = picked.is_some() || escape;
    if let Some(entry) = picked {
        changed |= filters.repository_person != entry;
        filters.repository_person = entry;
    }
    ListAsks { changed, closes }
}
