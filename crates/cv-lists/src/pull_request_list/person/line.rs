//! One entry of the open list, and the note a search without a hit shows. A row is
//! [`style::ROW_COMPACT`] tall and spans the column; its avatar, text and check mark take the
//! column's slots (`column::Slots`), all on the row's centre line. The name gets the room first;
//! the dimmed login follows only when the whole login fits after it, so it is never cut to a stub.
//! A cut name or a dropped login shows whole on hover. The check mark keeps its slot whether it
//! shows or not, so no text runs under it.

use cv_base::theme::{self, Palette, icons, style};
use cv_widgets::{avatar, buttons, elide, focus, row};
use egui::{Align2, Pos2, Response, Sense, Ui, WidgetInfo, pos2, vec2};
use review_core::UserIdentity;
use review_store::ListPerson;

use super::column::{ROW_AVATAR, Slots};
use super::{ME, person_label};

/// One entry of the list.
pub(super) struct Line<'a> {
    pub(super) entry: &'a Option<ListPerson>,
    pub(super) me: Option<&'a UserIdentity>,
    /// The entry the filter is on: a check mark in the trailing slot.
    pub(super) is_current: bool,
}

impl Line<'_> {
    /// Avatar, name and (where it says more and fits whole) the login; the keyboard's entry in the
    /// selection tint. Named for screen readers by the name alone.
    pub(super) fn show(&self, ui: &mut Ui, is_highlighted: bool) -> Response {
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
        let slots = Slots::list(rect.x_range());
        let middle = rect.center().y;
        self.paint_lead(ui, &palette, pos2(slots.lead, middle));
        let shown = self.paint_text(ui, &palette, slots, middle);
        if self.is_current {
            ui.painter().text(
                pos2(slots.trail, middle),
                Align2::CENTER_CENTER,
                icons::CHECK,
                icons::rest_font(&palette, icons::SIZE),
                palette.accent_text,
            );
        }
        focus::ring(ui, &response, rect);
        match shown {
            Shown::Whole => response,
            Shown::Cut => response.on_hover_text(self.whole()),
        }
    }

    fn paint_lead(&self, ui: &Ui, palette: &Palette, center: Pos2) {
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

    /// The login where it says more than the name.
    fn login(&self) -> Option<&str> {
        match self.entry {
            Some(ListPerson::Someone { login: Some(login), display_name, .. })
                if !login.eq_ignore_ascii_case(display_name) =>
            {
                Some(login)
            }
            _ => None,
        }
    }

    /// Name and login in full, for the hover.
    fn whole(&self) -> String {
        let name = person_label(self.entry.as_ref());
        self.login().map_or_else(|| name.to_owned(), |login| format!("{name}\n{login}"))
    }

    /// The name in the text slot on the row's `middle`, then the login dimmed when it fits whole.
    fn paint_text(&self, ui: &Ui, palette: &Palette, slots: Slots, middle: f32) -> Shown {
        let painter = ui.painter();
        let room = slots.text.span();
        let body = egui::FontId::proportional(style::BODY_SIZE);
        let name =
            elide::line(painter, person_label(self.entry.as_ref()), body, palette.text, room);
        let is_name_cut = name.elided;
        let name_width = name.size().x;
        painter.galley(pos2(slots.text.min, middle - name.size().y / 2.0), name, palette.text);
        let Some(login) = self.login() else {
            return if is_name_cut { Shown::Cut } else { Shown::Whole };
        };
        let small = egui::FontId::proportional(style::SMALL_SIZE);
        let galley = painter.layout_no_wrap(login.to_owned(), small, palette.text_secondary);
        let left = slots.text.min + name_width + style::SPACE_S;
        let fits = !is_name_cut && left + galley.size().x <= slots.text.max;
        if !fits {
            return Shown::Cut;
        }
        let top = middle - galley.size().y / 2.0;
        painter.galley(pos2(left, top), galley, palette.text_secondary);
        Shown::Whole
    }
}

/// Whether a row shows its name and login whole.
enum Shown {
    Whole,
    /// The name was cut or the login left out: both show on hover.
    Cut,
}

/// A search with no entries says so and offers to clear it.
pub(super) fn no_match(ui: &mut Ui, search: &mut String) {
    let palette = theme::palette(ui.ctx());
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(style::SPACE_M as i8, style::SPACE_S as i8))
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

/// Whom an avatar shows for `person`: "Me" is the connection's user while known.
pub(super) fn face_of(person: &ListPerson, me: Option<&UserIdentity>) -> UserIdentity {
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
