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

use cv_base::theme::{self, Palette, icons, motion, style};
use cv_widgets::{avatar, buttons, elide, focus, glyph, row, tabs};
use egui::{
    Align, Align2, Id, Key, Layout, Modifiers, Popup, PopupCloseBehavior, Rect, Response, Sense,
    Stroke, StrokeKind, TextEdit, Ui, WidgetInfo, pos2, vec2,
};
use review_core::UserIdentity;
use review_store::{ListFilters, ListPerson};

use super::super::toolbar::HEADER_ROW;
use super::choices::{self, Entry, Move};
use super::{ANYONE, ME, ROLES, person_label, summary};

/// The closed button: room for "Created by" and a full name; a longer one is cut.
pub(super) const BUTTON_WIDTH: f32 = 228.0;
/// The open list: room for a long name beside its login.
const POPUP_WIDTH: f32 = 300.0;
/// The people scroll past this height.
const LIST_HEIGHT: f32 = 320.0;
/// The chosen person's avatar on the button.
const BUTTON_AVATAR: f32 = 20.0;
/// An avatar in the list.
const ROW_AVATAR: f32 = 24.0;
/// The X at the button's right end: a square of the button's height less its border.
const CLEAR_WIDTH: f32 = style::CONTROL_HEIGHT - 2.0;
/// The search field's name and hint.
const SEARCH: &str = "Search people";
/// The X's name and tooltip; the emptied list's own button is "Clear person filter".
const CLEAR: &str = "Remove person filter";

/// The button and, while open, its list; true when the user changed the role or the person.
pub(super) fn show(
    ui: &mut Ui,
    filters: &mut ListFilters,
    me: Option<&UserIdentity>,
    known: impl FnOnce() -> Vec<UserIdentity>,
) -> bool {
    let size = vec2(BUTTON_WIDTH, HEADER_ROW);
    ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| {
        control(ui, filters, me, known)
    })
    .inner
}

fn control(
    ui: &mut Ui,
    filters: &mut ListFilters,
    me: Option<&UserIdentity>,
    known: impl FnOnce() -> Vec<UserIdentity>,
) -> bool {
    let (rect, _) =
        ui.allocate_exact_size(vec2(BUTTON_WIDTH, style::CONTROL_HEIGHT), Sense::hover());
    let id = ui.make_persistent_id("repository_person");
    let summary = summary(filters);
    // The X takes the right end while a person is chosen; the button keeps the rest.
    let clear_rect = summary.as_ref().map(|_| {
        Rect::from_min_max(pos2(rect.right() - CLEAR_WIDTH, rect.top()), rect.max).shrink(1.0)
    });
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
        button.on_hover_text("Show the pull requests one person created or reviews")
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
    let shown = Popup::from_toggle_button_response(&button)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .width(POPUP_WIDTH)
        .gap(style::SPACE_XS)
        .accessible_name("Choose a person")
        .show(|ui| {
            let kept = ui.data(|data| data.get_temp::<OpenList>(state_id));
            let just_opened = kept.is_none();
            let mut state = kept.unwrap_or_else(|| OpenList::on(filters.repository_person.clone()));
            let asks = list(ui, &mut state, just_opened, filters, me, known);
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

        let lead = pos2(rect.left() + style::SPACE_S + BUTTON_AVATAR / 2.0, rect.center().y);
        if let Some(person) = self.person {
            avatar::paint(painter, lead, BUTTON_AVATAR, &face_of(person, self.me));
        } else {
            let font = icons::rest_font(&palette, icons::SIZE);
            painter.text(lead, Align2::CENTER_CENTER, icons::USERS, font, palette.text_secondary);
        }
        let text_left = lead.x + BUTTON_AVATAR / 2.0 + style::SPACE_S;
        // The X's square, or the caret's slot, ends the row.
        let trailing = if is_active { CLEAR_WIDTH } else { style::SPACE_S + icons::SIZE_SMALL };
        let room = rect.right() - trailing - style::SPACE_XS - text_left;
        let (text, color) = match self.summary {
            Some(summary) => (summary, palette.accent_text),
            None => ("Person", palette.text),
        };
        let font = egui::FontId::proportional(style::BODY_SIZE);
        let galley = elide::line(painter, text, font, color, room);
        let is_cut = galley.elided;
        painter.galley(pos2(text_left, rect.center().y - galley.size().y / 2.0), galley, color);
        if !is_active {
            let caret = if is_open { icons::CARET_UP } else { icons::CARET_DOWN };
            painter.text(
                pos2(rect.right() - style::SPACE_S, rect.center().y),
                Align2::RIGHT_CENTER,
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
        ui.painter().rect_filled(rect.shrink(2.0), style::RADIUS_CONTROL, fill);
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
    filters: &mut ListFilters,
    me: Option<&UserIdentity>,
    known: impl FnOnce() -> Vec<UserIdentity>,
) -> ListAsks {
    ui.add_space(style::SPACE_XS);
    let mut changed = tabs::segments(ui, &mut filters.repository_role, &ROLES);
    ui.add_space(style::SPACE_S);
    // Before the search field, which would take Enter and the arrows for itself.
    let (up, down, enter, escape) = ui.input_mut(|input| {
        (
            input.consume_key(Modifiers::NONE, Key::ArrowUp),
            input.consume_key(Modifiers::NONE, Key::ArrowDown),
            input.consume_key(Modifiers::NONE, Key::Enter),
            input.consume_key(Modifiers::NONE, Key::Escape),
        )
    });
    let field = ui.add(
        TextEdit::singleline(&mut state.search)
            .hint_text(format!("{}  {SEARCH}\u{2026}", icons::MAGNIFYING_GLASS))
            .desired_width(f32::INFINITY),
    );
    field.widget_info(|| WidgetInfo::labeled(egui::Role::SearchInput, true, SEARCH));
    glyph::hint_as(&field, &format!("{SEARCH}\u{2026}"));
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

    ui.add_space(style::SPACE_S);
    egui::ScrollArea::vertical().id_salt("repository_person_list").max_height(LIST_HEIGHT).show(
        ui,
        |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if entries.is_empty() {
                no_match(ui, &mut state.search);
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
    ui.add_space(style::SPACE_XS);
    let closes = picked.is_some() || escape;
    if let Some(entry) = picked {
        changed |= filters.repository_person != entry;
        filters.repository_person = entry;
    }
    ListAsks { changed, closes }
}

/// A search with no entries says so and offers to clear it.
fn no_match(ui: &mut Ui, search: &mut String) {
    let palette = theme::palette(ui.ctx());
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(style::SPACE_S as i8, style::SPACE_S as i8))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = style::SPACE_XS;
            let note = format!("No one matches \u{201C}{}\u{201D}.", search.trim());
            ui.add(
                egui::Label::new(egui::RichText::new(note).color(palette.text_secondary)).wrap(),
            );
            if buttons::text_link(ui, "Clear search", "Show everyone again").clicked() {
                search.clear();
            }
        });
}

/// One entry of the list.
struct Line<'a> {
    entry: &'a Entry,
    me: Option<&'a UserIdentity>,
    /// The entry the filter is on: a check mark at the right end.
    is_current: bool,
}

impl Line<'_> {
    /// Avatar, name and (where it says more) the login; the keyboard's entry in the selection
    /// tint. Named for screen readers by the name alone.
    fn show(&self, ui: &mut Ui, is_highlighted: bool) -> Response {
        let palette = theme::palette(ui.ctx());
        let size = vec2(ui.available_width(), style::ROW_COMPACT);
        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
        let name = person_label(self.entry.as_ref());
        response.widget_info(|| {
            WidgetInfo::selected(egui::Role::ListBoxOption, true, self.is_current, name)
        });
        if !ui.is_rect_visible(rect) {
            return response;
        }
        let rest = if is_highlighted { palette.selection } else { egui::Color32::TRANSPARENT };
        let fill = row::state_fill(ui, &response, rest);
        if fill != egui::Color32::TRANSPARENT {
            ui.painter().rect_filled(rect, style::RADIUS_CONTROL, fill);
        }
        let lead = pos2(rect.left() + style::SPACE_S + ROW_AVATAR / 2.0, rect.center().y);
        self.paint_lead(ui, &palette, lead);
        let text_left = lead.x + ROW_AVATAR / 2.0 + style::SPACE_S;
        let check_left = rect.right() - style::SPACE_S - icons::SIZE;
        let room = check_left - style::SPACE_S - text_left;
        let is_cut = self.paint_text(ui, &palette, pos2(text_left, rect.center().y), room);
        if self.is_current {
            ui.painter().text(
                pos2(check_left + icons::SIZE / 2.0, rect.center().y),
                Align2::CENTER_CENTER,
                icons::CHECK,
                icons::rest_font(&palette, icons::SIZE),
                palette.accent_text,
            );
        }
        focus::ring(ui, &response, rect);
        if is_cut { response.on_hover_text(name) } else { response }
    }

    fn paint_lead(&self, ui: &Ui, palette: &Palette, center: egui::Pos2) {
        if let Some(person) = self.entry {
            avatar::paint(ui.painter(), center, ROW_AVATAR, &face_of(person, self.me));
        } else {
            ui.painter().circle_filled(center, ROW_AVATAR / 2.0, palette.surface_subtle);
            ui.painter().text(
                center,
                Align2::CENTER_CENTER,
                icons::USERS,
                icons::rest_font(palette, icons::SIZE_SMALL),
                palette.text_secondary,
            );
        }
    }

    /// The name from `start` (its vertical centre), then the login dimmed where it differs from
    /// the name; both within `room`. True when the name had to be cut.
    fn paint_text(&self, ui: &Ui, palette: &Palette, start: egui::Pos2, room: f32) -> bool {
        let painter = ui.painter();
        let body = egui::FontId::proportional(style::BODY_SIZE);
        let name =
            elide::line(painter, person_label(self.entry.as_ref()), body, palette.text, room);
        let is_cut = name.elided;
        let name_width = name.size().x;
        painter.galley(pos2(start.x, start.y - name.size().y / 2.0), name, palette.text);
        let login = match self.entry {
            Some(ListPerson::Someone { login: Some(login), display_name, .. })
                if !login.eq_ignore_ascii_case(display_name) =>
            {
                login.as_str()
            }
            _ => return is_cut,
        };
        let login_room = room - name_width - style::SPACE_S;
        if login_room > style::SPACE_L {
            let small = egui::FontId::proportional(style::SMALL_SIZE);
            let galley = elide::line(painter, login, small, palette.text_secondary, login_room);
            let left = start.x + name_width + style::SPACE_S;
            painter.galley(
                pos2(left, start.y - galley.size().y / 2.0),
                galley,
                palette.text_secondary,
            );
        }
        is_cut
    }
}

/// Whom an avatar shows for `person`: "Me" is the connection's user while known.
fn face_of(person: &ListPerson, me: Option<&UserIdentity>) -> UserIdentity {
    match person {
        ListPerson::Me => me.cloned().unwrap_or_else(|| UserIdentity {
            id: String::new(),
            display_name: ME.to_owned(),
            login: None,
            avatar_url: None,
        }),
        ListPerson::Someone { id, login, display_name } => UserIdentity {
            id: id.clone(),
            display_name: display_name.clone(),
            login: login.clone(),
            avatar_url: None,
        },
    }
}
