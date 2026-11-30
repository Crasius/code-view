//! Lists: the marker column (a bullet by depth, a number as wide as the list's last, a task's
//! checkbox) and each item's blocks beside it, a nested list one level deeper.

use cv_base::theme::style as tokens;
use egui::{Align, CornerRadius, FontId, Layout, Rect, Sense, Stroke, Ui, pos2, vec2};

use super::Renderer;
use super::typeset::Look;
use crate::parse::{Block, Item};

pub const BULLETS: [&str; 3] = ["•", "◦", "▪"];
pub const CHECKBOX_SIZE: f32 = 14.0;

/// Which items of a list a [`List`] shows: from index `first` of `total` items.
#[derive(Clone, Copy)]
pub(super) struct Numbering {
    pub first: usize,
    pub total: usize,
}

impl Numbering {
    pub(super) fn whole(items: &[Item]) -> Self {
        Self { first: 0, total: items.len() }
    }
}

/// `items` are `numbering.first..` of a list of `numbering.total` items, numbered from `start`
/// (bullets without one), nested `depth` lists deep.
pub(super) struct List<'a> {
    pub start: Option<u64>,
    pub items: &'a [Item],
    pub numbering: Numbering,
    pub look: Look,
    pub depth: usize,
}

impl List<'_> {
    /// The items, their markers numbered and sized as in the whole list.
    pub(super) fn show(&self, renderer: &mut Renderer, ui: &mut Ui) {
        let Self { start, items, numbering, look, .. } = *self;
        let marker_font = FontId::proportional(look.size);
        let row_height = ui.fonts_mut(|fonts| fonts.row_height(&marker_font));
        let last_number = start.map(|first| first + numbering.total.saturating_sub(1) as u64);
        let start = start.map(|first| first + numbering.first as u64);
        let number_width = last_number.map_or(0.0, |number| {
            ui.fonts_mut(|fonts| {
                fonts.layout_no_wrap(format!("{number}."), marker_font, look.color).size().x
            })
        });
        let marker_width = (number_width + renderer.px(tokens::SPACE_S))
            .max(renderer.px(tokens::SPACE_L + tokens::SPACE_M));

        for (index, item) in items.iter().enumerate() {
            if index > 0 {
                ui.add_space(renderer.px(tokens::SPACE_XS));
                renderer.separator();
            }
            let width = ui.available_width();
            ui.allocate_ui_with_layout(vec2(width, 0.0), Layout::left_to_right(Align::Min), |ui| {
                let (marker, _) =
                    ui.allocate_exact_size(vec2(marker_width, row_height), Sense::hover());
                let number = start.map(|first| first + index as u64);
                self.marker(renderer, ui, marker, item.task, number);
                ui.vertical(|ui| {
                    ui.set_width(ui.available_width());
                    self.item_blocks(renderer, ui, item);
                });
            });
        }
    }

    /// The marker in `marker`: a task's checkbox, the item's `number`, or the bullet of the depth.
    fn marker(
        &self,
        renderer: &Renderer,
        ui: &Ui,
        marker: Rect,
        task: Option<bool>,
        number: Option<u64>,
    ) {
        if let Some(checked) = task {
            checkbox(renderer, ui, marker, checked);
            return;
        }
        let (text, right_inset) = match number {
            Some(number) => (format!("{number}."), tokens::SPACE_S),
            None => (BULLETS[self.depth.min(BULLETS.len() - 1)].to_owned(), tokens::SPACE_M),
        };
        let painter = ui.painter();
        let look = self.look;
        let galley = painter.layout_no_wrap(text, FontId::proportional(look.size), look.color);
        let x = marker.right() - renderer.px(right_inset) - galley.size().x;
        painter.galley(pos2(x, marker.min.y), galley, look.color);
    }

    /// An item's blocks; a list inside it is nested one level deeper.
    fn item_blocks(&self, renderer: &mut Renderer, ui: &mut Ui, item: &Item) {
        for (index, block) in item.blocks.iter().enumerate() {
            if index > 0 {
                ui.add_space(renderer.px(tokens::SPACE_XS));
                renderer.separator();
            }
            match block {
                Block::List { start, items } => {
                    let nested = List {
                        start: *start,
                        items,
                        numbering: Numbering::whole(items),
                        look: self.look,
                        depth: self.depth + 1,
                    };
                    nested.show(renderer, ui);
                }
                other => renderer.block(ui, other, self.look),
            }
        }
    }
}

/// A task's checkbox at the right of the marker column `marker`, ticked when `checked`.
fn checkbox(renderer: &Renderer, ui: &Ui, marker: Rect, checked: bool) {
    let palette = &renderer.palette;
    let size = renderer.px(CHECKBOX_SIZE);
    let center =
        pos2(marker.right() - renderer.px(tokens::SPACE_S) - size / 2.0, marker.center().y);
    let rect = Rect::from_center_size(center, vec2(size, size));
    let painter = ui.painter();
    let radius = CornerRadius::same(tokens::RADIUS_CHECKBOX);
    if checked {
        painter.rect_filled(rect, radius, palette.brand);
        let stroke = Stroke::new(renderer.px(1.6), palette.on_brand);
        let points = [
            pos2(rect.left() + renderer.px(3.5), rect.center().y),
            pos2(rect.left() + renderer.px(6.0), rect.bottom() - renderer.px(4.0)),
            pos2(rect.right() - renderer.px(3.5), rect.top() + renderer.px(4.0)),
        ];
        painter.line(points.to_vec(), stroke);
    } else {
        painter.rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, palette.border_strong),
            egui::StrokeKind::Inside,
        );
    }
}
