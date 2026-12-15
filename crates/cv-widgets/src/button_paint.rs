//! How the buttons of [`super::buttons`] are sized and drawn: one width rule that painting and
//! the planning helpers share, the fill and border of each kind in its state, and the icon slot
//! and label centred on the button. The builders there say what a button shows; this module
//! draws it.

use std::sync::Arc;

use cv_base::theme::{self, icons, motion, style};
use egui::{Color32, FontId, Galley, Rect, Response, Sense, Stroke, StrokeKind, Ui, pos2, vec2};

use super::row;

/// Height of subtle and icon-only buttons.
pub const SUBTLE_HEIGHT: f32 = 28.0;
/// The gap between a button's icon and its label.
pub(crate) const ICON_GAP: f32 = 6.0;
/// Horizontal padding of icon-only buttons; with a 16 px glyph this makes them square.
const ICON_ONLY_PADDING: f32 = (SUBTLE_HEIGHT - icons::SIZE) / 2.0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Primary,
    Secondary,
    Danger,
    Subtle,
}

/// What a button shows: an optional icon slot and an optional label.
#[derive(Default)]
pub(crate) struct Content<'a> {
    pub(crate) icon: Option<&'a str>,
    pub(crate) is_busy: bool,
    pub(crate) is_active: bool,
    pub(crate) label: Option<Arc<Galley>>,
    /// Name for screen readers when the visible content is only an icon or a cut label.
    pub(crate) accessible: Option<&'a str>,
    /// The button's width where it is not its content's: a button whose label was cut to fit its
    /// room takes the whole room, so it lines up with the room's edges and centres in it like a
    /// button that fits (a cut label comes out up to a glyph narrower than the room left for it).
    pub(crate) width: Option<f32>,
}

/// Button width from its content: the single rule [`paint`] and the planning helpers share.
pub(crate) fn width(has_icon: bool, label_width: Option<f32>, height: f32) -> f32 {
    let icon_width = if has_icon { icons::SIZE } else { 0.0 };
    let gap = if has_icon && label_width.is_some() { ICON_GAP } else { 0.0 };
    let padding = if label_width.is_none() { ICON_ONLY_PADDING } else { style::SPACE_M };
    (icon_width + gap + label_width.unwrap_or(0.0) + padding * 2.0).max(height)
}

pub(crate) fn label_galley(ui: &Ui, text: &str, kind: Kind) -> Arc<Galley> {
    ui.painter().layout_no_wrap(text.to_owned(), label_font(), label_color(ui, kind))
}

pub(crate) fn label_font() -> FontId {
    FontId::proportional(style::BODY_SIZE)
}

pub(crate) fn label_color(ui: &Ui, kind: Kind) -> Color32 {
    let palette = theme::palette(ui.ctx());
    match kind {
        Kind::Primary if ui.is_enabled() => palette.on_brand,
        Kind::Primary => palette.text_secondary,
        Kind::Danger => palette.on_accent,
        Kind::Secondary | Kind::Subtle if ui.is_enabled() => palette.text,
        Kind::Secondary | Kind::Subtle => palette.text_disabled,
    }
}

/// How a button stands this frame, for its fill and its icon.
#[derive(Clone, Copy)]
struct Look {
    is_enabled: bool,
    is_pressed: bool,
    hover: f32,
    active: f32,
}

pub(crate) fn paint(ui: &mut Ui, kind: Kind, content: Content<'_>, height: f32) -> Response {
    let label_width = content.label.as_ref().map(|galley| galley.size().x);
    let width = content.width.unwrap_or_else(|| width(content.icon.is_some(), label_width, height));
    // A busy button keeps its enabled look (the spinner says what is going on) but takes no clicks.
    let sense = if content.is_busy { Sense::hover() } else { Sense::click() };
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), sense);
    let is_actionable = response.enabled() && !content.is_busy;
    describe(ui, &response, rect, &content, is_actionable);
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let palette = theme::palette(ui.ctx());
    let look = Look {
        is_enabled: response.enabled(),
        is_pressed: is_actionable && response.is_pointer_button_down_on(),
        hover: if is_actionable { row::hover_amount(ui, &response) } else { 0.0 },
        active: motion::toggle(
            ui.ctx(),
            response.id.with("button_active"),
            content.is_active,
            motion::FAST,
        ),
    };
    let (fill, stroke) = surface(kind, look, &palette);
    ui.painter().rect(rect, style::RADIUS_CONTROL, fill, stroke, StrokeKind::Inside);
    paint_content(ui, kind, content, rect, look, &palette);
    response
}

/// Tells screen readers what the button does and, while it is busy, that the action runs. The
/// name is built only when egui asks for it (accessibility on), not every frame.
fn describe(ui: &Ui, response: &Response, rect: Rect, content: &Content<'_>, is_actionable: bool) {
    let name = || {
        content.accessible.map_or_else(
            || content.label.as_ref().map(|galley| galley.text().to_owned()).unwrap_or_default(),
            str::to_owned,
        )
    };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, is_actionable, name()));
    if content.is_busy {
        // Screen readers hear that the action runs, not only that the button is unavailable.
        let busy = ui.interact(rect, response.id.with("busy"), Sense::hover());
        busy.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::ProgressIndicator,
                true,
                format!("{} in progress", name()),
            )
        });
    }
}

/// Fill and border of a `kind` button in its current `look`.
fn surface(kind: Kind, look: Look, palette: &theme::Palette) -> (Color32, Stroke) {
    let Look { is_enabled, is_pressed, hover, active } = look;
    match kind {
        Kind::Primary if !is_enabled => (palette.pressed, Stroke::NONE),
        Kind::Primary if is_pressed => (palette.brand_pressed, Stroke::NONE),
        Kind::Primary => (motion::mix(palette.brand, palette.brand_hover, hover), Stroke::NONE),
        Kind::Danger if is_pressed => {
            (motion::mix(palette.error, palette.text, 0.25), Stroke::NONE)
        }
        Kind::Danger => (motion::mix(palette.error, palette.text, 0.12 * hover), Stroke::NONE),
        Kind::Secondary => {
            let fill = if is_pressed {
                palette.pressed
            } else {
                motion::mix(palette.surface, palette.hover, hover)
            };
            (
                fill,
                Stroke::new(1.0, if is_enabled { palette.border_strong } else { palette.border }),
            )
        }
        Kind::Subtle if is_pressed => (palette.pressed, Stroke::NONE),
        Kind::Subtle => {
            let rest = palette.hover.gamma_multiply(hover);
            (motion::mix(rest, palette.selection, active), Stroke::NONE)
        }
    }
}

/// The icon slot (or its spinner) and the label, centred on `rect`.
fn paint_content(
    ui: &Ui,
    kind: Kind,
    content: Content<'_>,
    rect: Rect,
    look: Look,
    palette: &theme::Palette,
) {
    let icon_width = if content.icon.is_some() { icons::SIZE } else { 0.0 };
    let label_width = content.label.as_ref().map_or(0.0, |galley| galley.size().x);
    let gap = if content.icon.is_some() && content.label.is_some() { ICON_GAP } else { 0.0 };
    let mut x = rect.center().x - (icon_width + gap + label_width) / 2.0;
    if let Some(glyph) = content.icon {
        let slot = Rect::from_center_size(
            pos2(x + icon_width / 2.0, rect.center().y),
            vec2(icon_width, icon_width),
        );
        let color = icon_color(kind, look.is_enabled, look.active, palette);
        if content.is_busy {
            super::states::spinner(ui, slot, color);
        } else {
            let font = icons::state_font(palette, icons::SIZE, content.is_active);
            // Platform marks keep their brand color, except on filled or disabled buttons.
            let is_branded = look.is_enabled && matches!(kind, Kind::Secondary | Kind::Subtle);
            super::provider_icon::paint_glyph(
                ui.painter(),
                palette,
                slot.center(),
                glyph,
                font,
                color,
                is_branded,
            );
        }
        x += icon_width + gap;
    }
    if let Some(galley) = content.label {
        // The words' optical centre on the icon's axis: their box keeps room under the baseline,
        // and centring it set them low beside the icon.
        let top = theme::fonts::optical_top(ui.painter(), &galley, rect.center().y);
        ui.painter().galley(pos2(x, top), galley, palette.text);
    }
}

fn icon_color(kind: Kind, is_enabled: bool, active: f32, palette: &theme::Palette) -> Color32 {
    match kind {
        Kind::Primary if is_enabled => palette.on_brand,
        Kind::Danger => palette.on_accent,
        _ if !is_enabled => palette.text_disabled,
        _ => motion::mix(palette.text, palette.accent_text, active),
    }
}
