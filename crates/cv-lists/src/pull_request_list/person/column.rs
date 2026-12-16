//! The open list's one content column. Every block in it (the role segment, the search field and
//! the rows) spans the column from edge to edge, so all of them share one left and one right edge.
//! Inside a block the parts sit in the same three slots ([`Slots`]): a leading slot for the
//! search's magnifier or a row's avatar, the text, and a trailing slot for a row's check mark, the
//! trailing slot mirroring the leading one. So the magnifier and every avatar share one centre
//! line, the search text starts where the names start, and a check mark sits as far from the right
//! edge as an avatar from the left. One gap ([`BLOCK_GAP`]) separates the blocks and pads the
//! popup's frame, so the rhythm from the frame to the segment, the search and the first row is even.
//!
//! The closed button lays out with the same [`Slots`], on its own inset and avatar size.

use cv_base::theme::{self, icons, style};
use cv_widgets::tabs;
use egui::{Align2, Margin, Rangef, Response, TextEdit, Ui, WidgetInfo, pos2, vec2};
use review_core::ProviderKind;
use review_store::PersonRole;

use super::roles;

/// The frame's padding around the column and the gap between its blocks.
pub(super) const BLOCK_GAP: f32 = style::SPACE_S;
/// An avatar in the list: the leading and trailing slots' width.
pub(super) const ROW_AVATAR: f32 = 24.0;
/// From a block's edge to its leading or trailing slot.
const INSET: f32 = style::SPACE_M;
/// Between a slot and the text.
const TEXT_GAP: f32 = style::SPACE_S;
/// The search field's text starts where the rows' names start.
const TEXT_START: f32 = INSET + ROW_AVATAR + TEXT_GAP;
/// The search field's name and hint.
pub(super) const SEARCH: &str = "Search people";

/// Where a block's parts sit across `span`: the leading slot's centre, the text's room and the
/// trailing slot's centre, mirrored around the block's middle.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Slots {
    pub(super) lead: f32,
    pub(super) text: Rangef,
    pub(super) trail: f32,
}

impl Slots {
    /// Slots of `slot` width, `inset` in from both ends of `span`.
    pub(super) fn new(span: Rangef, inset: f32, slot: f32) -> Self {
        let lead = span.min + inset + slot / 2.0;
        let trail = span.max - inset - slot / 2.0;
        let text = Rangef::new(lead + slot / 2.0 + TEXT_GAP, trail - slot / 2.0 - TEXT_GAP);
        Self { lead, text, trail }
    }

    /// The slots of a block of the open list.
    pub(super) fn list(span: Rangef) -> Self {
        Self::new(span, INSET, ROW_AVATAR)
    }
}

/// "Created by | Reviewed by" across the column, the two halves equally wide; true when the role
/// changed.
pub(super) fn role_segment(ui: &mut Ui, role: &mut PersonRole, kind: ProviderKind) -> bool {
    let width = ui.available_width();
    tabs::segments_filled(ui, role, &roles(kind), width)
}

/// The search field across the column: the magnifier in the leading slot, the text from where the
/// rows' names start.
pub(super) fn search_field(ui: &mut Ui, search: &mut String) -> Response {
    let palette = theme::palette(ui.ctx());
    let width = ui.available_width();
    let margin = Margin { left: TEXT_START as i8, right: INSET as i8, top: 0, bottom: 0 };
    let field = ui.add(
        TextEdit::singleline(search)
            .hint_text(format!("{SEARCH}\u{2026}"))
            .margin(margin)
            .min_size(vec2(width, style::CONTROL_HEIGHT))
            .align(Align2::LEFT_CENTER)
            .desired_width(f32::INFINITY),
    );
    field.widget_info(|| WidgetInfo::labeled(egui::Role::SearchInput, true, SEARCH));
    let lead = Slots::list(field.rect.x_range()).lead;
    ui.painter().text(
        pos2(lead, field.rect.center().y),
        Align2::CENTER_CENTER,
        icons::MAGNIFYING_GLASS,
        icons::rest_font(&palette, icons::SIZE),
        palette.text_secondary,
    );
    field
}

#[cfg(test)]
mod tests {
    use egui::Rangef;

    use super::{INSET, ROW_AVATAR, Slots, TEXT_START};

    #[test]
    fn slots_mirror_each_other_and_the_text_starts_where_the_search_text_starts() {
        let slots = Slots::list(Rangef::new(100.0, 400.0));
        assert_eq!(slots.lead - 100.0, 400.0 - slots.trail, "{slots:?}");
        assert_eq!(slots.lead - 100.0, INSET + ROW_AVATAR / 2.0);
        assert_eq!(slots.text.min - 100.0, TEXT_START, "names start where the search text starts");
        assert_eq!(slots.text.min - slots.lead, slots.trail - slots.text.max);
    }
}
