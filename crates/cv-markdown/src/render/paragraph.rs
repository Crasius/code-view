//! Paragraphs, headings and table cells: one galley of text per stretch between images, with its
//! links hit-tested on the glyphs, their context menu, the chips behind code and keys and the
//! fills behind marked words; a
//! paragraph with images flows its text and images in rows.

use egui::text_selection::LabelSelectionState;
use egui::{Align, CursorIcon, Layout, Sense, Stroke, Ui, WidgetInfo, vec2};

use super::links::{byte_at, link_menu};
use super::typeset::{Laid, Look, spoken_text};
use super::{Renderer, chips, rows};
use crate::images;
use crate::parse::{Inline, Run};
use crate::{InApp, ResolvedLink, link_hint, request_in_app};

/// How one block's text is set: its look and what it is to a screen reader. It wraps to the
/// room there is.
#[derive(Clone, Copy)]
pub(super) struct Paragraph {
    pub look: Look,
    pub role: egui::Role,
}

impl Paragraph {
    /// One galley per block, or text and images flowing in rows when it has images.
    pub(super) fn show(&self, renderer: &mut Renderer, ui: &mut Ui, inline: &Inline) {
        if inline.has_images() {
            self.flow(renderer, ui, inline);
        } else {
            self.text(renderer, ui, &inline.runs);
        }
    }

    /// Text and images in reading order: each stretch of text between images is a galley that
    /// continues the row the image before it is on, and an image too wide for the rest of a row
    /// starts the next one.
    fn flow(&self, renderer: &mut Renderer, ui: &mut Ui, inline: &Inline) {
        let width = ui.available_width();
        let max_width = width.max(1.0);
        let layout = Layout::left_to_right(Align::Min).with_main_wrap(true);
        ui.allocate_ui_with_layout(vec2(width, 0.0), layout, |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, renderer.px(cv_base::theme::style::SPACE_XS));
            let runs = &inline.runs;
            let mut start = 0;
            for (index, run) in runs.iter().enumerate() {
                let Some(spec) = &run.style.image else {
                    continue;
                };
                if start < index {
                    self.text(renderer, ui, &runs[start..index]);
                }
                start = index + 1;
                // The alt text stands for the image in the block's plain text.
                renderer.take_marks(run.text.len());
                let id = renderer.next_id();
                let link =
                    renderer.typesetter().resolve_links(std::slice::from_ref(run)).pop().flatten();
                let shown = images::Shown {
                    id,
                    spec,
                    link: run.style.link.as_deref().zip(link.as_ref()),
                    base: renderer.images,
                    border: renderer.image_border,
                    anchor: renderer.anchor,
                    max_width,
                    scale: renderer.scale,
                    palette: &renderer.palette,
                };
                images::show(ui, &shown);
            }
            if start < runs.len() {
                self.text(renderer, ui, &runs[start..]);
            }
        });
    }

    /// One galley of `runs`; links are hit-tested on its glyphs.
    fn text(&self, renderer: &mut Renderer, ui: &mut Ui, runs: &[Run]) {
        let Self { look, role } = *self;
        let hover_id = renderer.next_id();
        let hovered: Option<usize> = ui.ctx().data(|data| data.get_temp(hover_id));
        let marks = renderer.take_marks(runs.iter().map(|run| run.text.len()).sum());
        let typesetter = renderer.typesetter();
        let links = typesetter.resolve_links(runs);
        let Laid { job, run_ends, chips, marks } =
            typesetter.layout_job(ui.ctx(), runs, look, hovered, &links, &marks);
        // Every row as tall as the first, which the job gives the height of a row of prose.
        let min_height = job.first_row_min_height;
        let (pos, galley, response) = rows::place(ui, job, Sense::click(), min_height);
        // Named by the runs' words: the galley also holds the links' icon glyphs.
        response.widget_info(|| WidgetInfo::labeled(role, ui.is_enabled(), spoken_text(runs)));

        let link_under_pointer = response
            .hover_pos()
            .and_then(|pointer| byte_at(&galley, pointer - pos))
            .map(|byte| run_ends.partition_point(|&end| end <= byte))
            .filter(|&run| links.get(run).is_some_and(Option::is_some));
        if link_under_pointer != hovered {
            ui.ctx().data_mut(|data| data.insert_temp(hover_id, link_under_pointer));
            ui.ctx().request_repaint();
        }
        if ui.is_rect_visible(response.rect) {
            chips::paint(ui.painter(), &galley, pos, &chips, renderer.scale);
            chips::paint_marks(ui.painter(), &galley, pos, &marks, renderer.scale);
            LabelSelectionState::label_text_selection(
                ui,
                &response,
                pos,
                galley,
                look.color,
                Stroke::NONE,
            );
        }
        let pointed = link_under_pointer
            .and_then(|run| Some((runs[run].style.link.clone()?, links[run].clone()?)));
        let menu_id = hover_id.with("menu");
        if response.secondary_clicked() {
            ui.ctx().data_mut(|data| match pointed.clone() {
                Some(menu) => {
                    data.insert_temp(menu_id, menu);
                }
                None => {
                    data.remove::<(String, ResolvedLink)>(menu_id);
                }
            });
        }
        if let Some((target, link)) =
            ui.ctx().data(|data| data.get_temp::<(String, ResolvedLink)>(menu_id))
        {
            response.context_menu(|ui| link_menu(ui, &target, &link));
            if !response.context_menu_opened() {
                ui.ctx().data_mut(|data| data.remove::<(String, ResolvedLink)>(menu_id));
            }
        }
        if let Some((target, link)) = pointed {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            if response.clicked() {
                let wants_browser = ui.input(|input| input.modifiers.command);
                if link.in_app != InApp::No && !wants_browser {
                    request_in_app(ui.ctx(), &target);
                } else {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(&link.web_url));
                }
            }
            response.on_hover_text_at_pointer(link_hint(&link));
        }
    }
}
