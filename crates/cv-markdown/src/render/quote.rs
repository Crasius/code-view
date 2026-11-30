//! Block quotes: a bar at the left and the quoted blocks indented beside it; an alert
//! (`> [!NOTE]` and its siblings) colours the bar and starts with its icon and name.

use cv_base::theme::{self, Palette, icons, style as tokens};
use cv_widgets::glyph;
use egui::{Color32, CornerRadius, Margin, Ui, vec2};
use pulldown_cmark::BlockQuoteKind;

use super::Renderer;
use super::typeset::Look;
use crate::parse::Block;

pub const QUOTE_BAR_WIDTH: f32 = 3.0;

/// A quote of `blocks`, an alert of its kind when `alert` is set, inside text that looks `look`.
pub(super) struct Quote<'a> {
    pub alert: Option<BlockQuoteKind>,
    pub blocks: &'a [Block],
    pub look: Look,
}

impl Quote<'_> {
    pub(super) fn show(&self, renderer: &mut Renderer, ui: &mut Ui) {
        let Self { alert, blocks, look } = *self;
        let palette = renderer.palette;
        let title = alert.map(|kind| alert_title(kind, &palette));
        let bar_color = title.map_or(palette.border_strong, |(color, ..)| color);
        let quoted = Look {
            color: if alert.is_some() { look.color } else { palette.text_secondary },
            ..look
        };
        let response = egui::Frame::new()
            .inner_margin(Margin {
                left: renderer.margin(QUOTE_BAR_WIDTH + tokens::SPACE_M),
                ..Margin::ZERO
            })
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                if let Some((color, icon, label)) = title {
                    let title = egui::RichText::new(format!("{icon}  {label}"))
                        .font(theme::fonts::semibold_font(look.size))
                        .color(color);
                    glyph::speak_as(&ui.label(title), label);
                    ui.add_space(renderer.px(tokens::SPACE_XS));
                }
                renderer.blocks(ui, blocks, quoted);
            })
            .response;
        let bar = egui::Rect::from_min_size(
            response.rect.min,
            vec2(renderer.px(QUOTE_BAR_WIDTH), response.rect.height()),
        );
        ui.painter().rect_filled(bar, CornerRadius::same(1), bar_color);
    }
}

/// An alert's colour, icon and name.
fn alert_title(kind: BlockQuoteKind, palette: &Palette) -> (Color32, &'static str, &'static str) {
    match kind {
        BlockQuoteKind::Note => (palette.accent, icons::INFO, "Note"),
        BlockQuoteKind::Tip => (palette.success, icons::INFO, "Tip"),
        BlockQuoteKind::Important => (palette.accent, icons::INFO, "Important"),
        BlockQuoteKind::Warning => (palette.warning, icons::WARNING, "Warning"),
        BlockQuoteKind::Caution => (palette.error, icons::WARNING, "Caution"),
    }
}
