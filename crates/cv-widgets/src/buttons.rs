//! Azure DevOps button styles: primary (filled), secondary (outlined), danger (filled, for
//! confirming a destructive step) and subtle (command bar), plus icon-only buttons and toggles.
//! Hover eases in, press darkens immediately, disabled buttons are muted.
//!
//! Icons are painted as their own glyph at [`icons::SIZE`] in the theme's weight (see
//! [`cv_base::theme::icons`]), centred on the button, never as part of the label string. A button
//! that can be busy keeps its icon slot and swaps the icon for a spinner, so its width never
//! changes while the work runs. An icon slot also takes a platform mark
//! ([`super::provider_icon::glyph`]), in its brand color on outlined and borderless buttons, in
//! the label color on filled ones.
//!
//! The sizing and the drawing live in the crate's private module `button_paint`; this module says
//! what each button shows.

use cv_base::theme::{self, icons, motion, style};
use egui::{Color32, Response, Sense, Stroke, TextStyle, TextWrapMode, Ui, WidgetText, pos2, vec2};

pub use super::button_paint::SUBTLE_HEIGHT;
use super::button_paint::{
    Content, ICON_GAP, Kind, label_color, label_font, label_galley, paint, width,
};
use super::{elide, row};

/// The one filled accent button per screen.
pub fn primary(ui: &mut Ui, text: &str) -> Response {
    let label = label_galley(ui, text, Kind::Primary);
    let content = Content { label: Some(label), ..Content::default() };
    paint(ui, Kind::Primary, content, style::CONTROL_HEIGHT)
}

/// Primary button with a leading icon.
pub fn primary_icon(ui: &mut Ui, icon: &str, text: &str) -> Response {
    primary_busy(ui, icon, text, false)
}

/// Primary button whose icon turns into a spinner while `is_busy`; it is disabled meanwhile and
/// keeps its width and label, so starting the work never resizes or relabels it.
pub fn primary_busy(ui: &mut Ui, icon: &str, text: &str, is_busy: bool) -> Response {
    let label = label_galley(ui, text, Kind::Primary);
    let content = Content { icon: Some(icon), is_busy, label: Some(label), ..Content::default() };
    paint(ui, Kind::Primary, content, style::CONTROL_HEIGHT)
}

/// Filled error-coloured button that confirms a destructive step (e.g. discarding a draft).
pub fn danger(ui: &mut Ui, icon: &str, text: &str) -> Response {
    let label = label_galley(ui, text, Kind::Danger);
    let content = Content { icon: Some(icon), label: Some(label), ..Content::default() };
    paint(ui, Kind::Danger, content, style::CONTROL_HEIGHT)
}

/// Bordered neutral button.
pub fn secondary(ui: &mut Ui, text: impl Into<WidgetText>) -> Response {
    let label =
        text.into().into_galley(ui, Some(TextWrapMode::Extend), f32::INFINITY, TextStyle::Button);
    let content = Content { label: Some(label), ..Content::default() };
    paint(ui, Kind::Secondary, content, style::CONTROL_HEIGHT)
}

/// Bordered neutral button with a leading icon.
pub fn secondary_icon(ui: &mut Ui, icon: &str, text: &str) -> Response {
    secondary_busy(ui, icon, text, false)
}

/// Bordered button whose icon turns into a spinner while `is_busy` (disabled meanwhile).
pub fn secondary_busy(ui: &mut Ui, icon: &str, text: &str, is_busy: bool) -> Response {
    let label = label_galley(ui, text, Kind::Secondary);
    let content = Content { icon: Some(icon), is_busy, label: Some(label), ..Content::default() };
    paint(ui, Kind::Secondary, content, style::CONTROL_HEIGHT)
}

/// [`primary_icon`] in a column `room` wide. A label too long for the column is cut with "…" and
/// the button takes the column's width, its content centred: at its full width it widened the
/// column, and with it everything below. The whole label stays the button's name for screen
/// readers and shows on hover while cut. A button that fits is [`primary_icon`], unchanged.
pub fn primary_icon_within(ui: &mut Ui, icon: &str, text: &str, room: f32) -> Response {
    icon_within(ui, Kind::Primary, icon, text, room)
}

/// [`secondary_icon`] in a column `room` wide, cut as [`primary_icon_within`] cuts.
pub fn secondary_icon_within(ui: &mut Ui, icon: &str, text: &str, room: f32) -> Response {
    icon_within(ui, Kind::Secondary, icon, text, room)
}

fn icon_within(ui: &mut Ui, kind: Kind, icon: &str, text: &str, room: f32) -> Response {
    let whole = label_galley(ui, text, kind);
    let natural = width(true, Some(whole.size().x), style::CONTROL_HEIGHT);
    if natural <= room {
        let content = Content { icon: Some(icon), label: Some(whole), ..Content::default() };
        return paint(ui, kind, content, style::CONTROL_HEIGHT);
    }
    // The icon, its gap and the padding keep their widths; the label takes what is left, and the
    // button the whole room, its content centred in it.
    let label_room = room - (natural - whole.size().x);
    let cut = elide::line(ui.painter(), text, label_font(), label_color(ui, kind), label_room);
    let content = Content {
        icon: Some(icon),
        label: Some(cut),
        accessible: Some(text),
        width: Some(room),
        ..Content::default()
    };
    paint(ui, kind, content, style::CONTROL_HEIGHT).on_hover_text(text)
}

/// Bordered square icon button, e.g. the caret half of a split button.
pub fn secondary_square(ui: &mut Ui, icon: &str, tooltip: &str) -> Response {
    let content = Content { icon: Some(icon), accessible: Some(tooltip), ..Content::default() };
    paint(ui, Kind::Secondary, content, style::CONTROL_HEIGHT).on_hover_text(tooltip)
}

/// Borderless command-bar button: icon plus optional text.
pub fn subtle(ui: &mut Ui, icon: &str, text: &str) -> Response {
    let content = Content {
        icon: Some(icon),
        label: (!text.is_empty()).then(|| label_galley(ui, text, Kind::Subtle)),
        ..Content::default()
    };
    paint(ui, Kind::Subtle, content, SUBTLE_HEIGHT)
}

/// Icon-only button with a tooltip naming the action (and its shortcut, if any).
pub fn icon(ui: &mut Ui, icon: &str, tooltip: &str) -> Response {
    let content = Content { icon: Some(icon), accessible: Some(tooltip), ..Content::default() };
    paint(ui, Kind::Subtle, content, SUBTLE_HEIGHT).on_hover_text(tooltip)
}

/// Icon-only on/off button. On, it takes the selection tint and the Fill weight of `on_icon`;
/// off, the resting weight of `off_icon`. Same size in both states. Reported as a toggle button.
pub fn icon_toggle(
    ui: &mut Ui,
    off_icon: &str,
    on_icon: &str,
    is_on: bool,
    tooltip: &str,
) -> Response {
    let glyph = if is_on { on_icon } else { off_icon };
    let content = Content {
        icon: Some(glyph),
        is_active: is_on,
        accessible: Some(tooltip),
        ..Content::default()
    };
    let response = paint(ui, Kind::Subtle, content, SUBTLE_HEIGHT);
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, response.enabled(), is_on, tooltip)
    });
    response.on_hover_text(tooltip)
}

/// A full-width entry of a popup menu: icon slot, label and an optional shortcut on the right.
/// `icon_color` tints the icon (vote colours); `None` uses the text colour.
pub fn menu_item(
    ui: &mut Ui,
    icon: &str,
    label: &str,
    shortcut: Option<&str>,
    icon_color: Option<Color32>,
) -> Response {
    let palette = theme::palette(ui.ctx());
    let label_galley = label_galley(ui, label, Kind::Subtle);
    let shortcut_galley = shortcut.map(|text| {
        ui.painter().layout_no_wrap(
            text.to_owned(),
            egui::FontId::proportional(style::SMALL_SIZE),
            palette.text_secondary,
        )
    });
    let shortcut_width =
        shortcut_galley.as_ref().map_or(0.0, |galley| style::SPACE_L + galley.size().x);
    let min_width =
        style::SPACE_S * 2.0 + icons::SIZE + ICON_GAP + label_galley.size().x + shortcut_width;
    // A popup's first frame is a sizing pass with egui's default area width (600) as the room;
    // filling it there would make every menu that wide. Only the content counts then, and the
    // entries fill the measured width from the next frame on.
    let width = if ui.is_sizing_pass() { min_width } else { ui.available_width().max(min_width) };
    let (rect, response) = ui.allocate_exact_size(vec2(width, SUBTLE_HEIGHT), Sense::click());
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::MenuItem, response.enabled(), label));
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let is_enabled = response.enabled();
    let fill = if is_enabled {
        row::state_fill(ui, &response, Color32::TRANSPARENT)
    } else {
        Color32::TRANSPARENT
    };
    if fill != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, style::RADIUS_CONTROL, fill);
    }
    let icon_center = pos2(rect.left() + style::SPACE_S + icons::SIZE / 2.0, rect.center().y);
    let color = if is_enabled { icon_color.unwrap_or(palette.text) } else { palette.text_disabled };
    let font = icons::rest_font(&palette, icons::SIZE);
    super::provider_icon::paint_glyph(
        ui.painter(),
        &palette,
        icon_center,
        icon,
        font,
        color,
        is_enabled && icon_color.is_none(),
    );
    let text_left = icon_center.x + icons::SIZE / 2.0 + ICON_GAP;
    ui.painter().galley(
        pos2(text_left, rect.center().y - label_galley.size().y / 2.0),
        label_galley,
        palette.text,
    );
    if let Some(galley) = shortcut_galley {
        let pos = pos2(
            rect.right() - style::SPACE_S - galley.size().x,
            rect.center().y - galley.size().y / 2.0,
        );
        ui.painter().galley(pos, galley, palette.text_secondary);
    }
    super::focus::ring(ui, &response, rect);
    response
}

/// Text link in the accent color with an underline on hover.
pub fn text_link(ui: &mut Ui, text: &str, tooltip: &str) -> Response {
    let look = LinkLook { size: style::BODY_SIZE, height: None, role: egui::Role::Link, id: None };
    link(ui, text, text, &look).on_hover_text(tooltip)
}

/// How a [`link`] is drawn and named, beyond its text.
#[derive(Clone, Copy)]
pub struct LinkLook {
    /// The text's font size.
    pub size: f32,
    /// The row the link stands in, its text centered; `None`: as tall as the text.
    pub height: Option<f32>,
    /// What a screen reader calls it: a link, or a button that acts in place.
    pub role: egui::Role,
    /// A fixed id, for a link whose place may move while its focus must stay; `None`: by place.
    pub id: Option<egui::Id>,
}

/// The drawing of [`text_link`]: accent text with an eased hover, an underline and the pointing
/// hand while hovered, and a focus ring; `name` is its accessible name.
pub fn link(ui: &mut Ui, text: &str, name: &str, look: &LinkLook) -> Response {
    let palette = theme::palette(ui.ctx());
    let font = egui::FontId::proportional(look.size);
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, palette.accent_text);
    let size = vec2(galley.size().x, look.height.unwrap_or(galley.size().y));
    let response = match look.id {
        Some(id) => {
            let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
            ui.interact(rect, id, Sense::click())
        }
        None => ui.allocate_exact_size(size, Sense::click()).1,
    };
    response.widget_info(|| egui::WidgetInfo::labeled(look.role, true, name));
    let hover = row::hover_amount(ui, &response);
    let color = motion::mix(palette.accent_text, palette.accent_hover, hover);
    let text_rect = egui::Rect::from_center_size(response.rect.center(), galley.size());
    ui.painter().galley_with_override_text_color(text_rect.min, galley, color);
    if response.hovered() {
        ui.painter().hline(text_rect.x_range(), text_rect.bottom(), Stroke::new(1.0, color));
    }
    super::focus::ring(ui, &response, text_rect.expand(2.0));
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Width of a primary or secondary button with an icon and `text`, for centring a row of them.
pub fn icon_button_width(ui: &Ui, text: &str) -> f32 {
    let label = label_galley(ui, text, Kind::Secondary);
    width(true, Some(label.size().x), style::CONTROL_HEIGHT)
}

/// Width of a [`subtle`] button with an icon and `text`, for layouts that plan their room before
/// drawing.
pub fn subtle_width(ui: &Ui, text: &str) -> f32 {
    let label = label_galley(ui, text, Kind::Subtle);
    width(true, Some(label.size().x), SUBTLE_HEIGHT)
}

/// The width an [`icon`] or [`icon_toggle`] button takes, for layouts that plan their room before
/// drawing. Every glyph sits in the same fixed slot, so this does not depend on the icon.
pub fn icon_width() -> f32 {
    width(true, None, SUBTLE_HEIGHT)
}

#[cfg(test)]
mod tests {
    use cv_base::theme::{self, icons};
    use egui::{Context, RawInput};

    #[test]
    fn a_planned_subtle_width_is_the_painted_one() {
        let ctx = Context::default();
        theme::fonts::install(&ctx);
        let mut widths = Vec::new();
        let output = ctx.run_ui(RawInput::default(), |ui| {
            for text in ["Copy log", "First error"] {
                let painted = super::subtle(ui, icons::COPY, text).rect.width();
                widths.push((painted, super::subtle_width(ui, text)));
            }
        });
        output.drop_without_applying_deltas();
        for (painted, planned) in widths {
            assert!((painted - planned).abs() < 0.01, "painted {painted}, planned {planned}");
        }
    }

    /// The chip's action words draw through `link` at their own size; a text link keeps the
    /// size of its body text.
    #[test]
    fn a_text_link_keeps_the_size_of_its_text() {
        use egui::accesskit::Role;
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable;
        let mut harness =
            Harness::builder().with_context_setup(theme::fonts::install).build_ui(|ui| {
                super::text_link(ui, "Open settings", "Opens the settings");
            });
        harness.run();
        let rect = harness.get_by_role_and_label(Role::Link, "Open settings").rect();
        let ctx = Context::default();
        theme::fonts::install(&ctx);
        let mut text = egui::Vec2::ZERO;
        let output = ctx.run_ui(RawInput::default(), |ui| {
            let font = egui::FontId::proportional(cv_base::theme::style::BODY_SIZE);
            text = ui
                .painter()
                .layout_no_wrap("Open settings".into(), font, egui::Color32::WHITE)
                .size();
        });
        output.drop_without_applying_deltas();
        assert_eq!(rect.size(), text, "as large as its text, no taller");
    }
}
