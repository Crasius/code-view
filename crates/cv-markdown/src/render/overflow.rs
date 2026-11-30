//! The sideways scroll box of a block wider than its column.

use cv_base::theme;
use cv_widgets::surfaces;
use egui::{Id, Rect, Ui, vec2};

/// A block wider than its column (a table whose columns cannot shrink further, code lines that do
/// not wrap) scrolls sideways inside its own box. The bar sits below the content and shows at
/// rest, so a cut edge always reads as one that scrolls.
pub(super) fn overflowing<R>(ui: &mut Ui, id: Id, add_contents: impl FnOnce(&mut Ui) -> R) -> R {
    let palette = theme::palette(ui.ctx());
    ui.scope(|ui| {
        let scroll = &mut ui.spacing_mut().scroll;
        scroll.floating = false;
        scroll.foreground_color = false;
        // A solid bar takes the widgets' fills: a quiet handle that darkens under the pointer.
        let widgets = &mut ui.visuals_mut().widgets;
        widgets.inactive.bg_fill = palette.border_strong;
        widgets.hovered.bg_fill = palette.text_secondary;
        widgets.active.bg_fill = palette.text_secondary;
        let output = egui::ScrollArea::horizontal()
            .id_salt(id)
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
            .show(ui, add_contents);
        // The output's inner rect does not follow the content's height on a sideways-only area.
        let shown = Rect::from_min_size(
            output.inner_rect.min,
            vec2(output.inner_rect.width(), output.content_size.y),
        );
        surfaces::mark_horizontal_scroll(ui, shown);
        output.inner
    })
    .inner
}
