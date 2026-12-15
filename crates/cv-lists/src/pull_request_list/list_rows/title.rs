//! A row's title line: the title, elided to leave room for up to [`MAX_LABELS`] label chips after
//! it. A label chip filters every list by its label, or stops filtering by it when the filter has
//! it (`filter`); the filter's labels lead the chips with an accent ring, so a row shows why it
//! matched even past [`MAX_LABELS`].

use std::sync::Arc;

use cv_base::theme::{self, style};
use cv_widgets::{badges, elide};
use egui::{Color32, FontId, Galley, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use review_core::{Label, PullRequestSummary};

use super::item::RowPaint;
use super::{CHIP_HEIGHT, chip_width, paint_chip};

const MAX_LABELS: usize = 3;
const MIN_TITLE_WIDTH: f32 = 160.0;

/// Where a row's title line goes: its span, its middle and the label filter in force.
pub(super) struct TitleLine<'a> {
    pub span: (f32, f32),
    pub y: f32,
    pub picked: &'a [Label],
}

/// `label` is one of the filter's `picked` labels.
fn is_picked(picked: &[Label], label: &Label) -> bool {
    picked.iter().any(|wanted| wanted.name.eq_ignore_ascii_case(&label.name))
}

/// The labels a row's chips show: those of the filter first, then the rest, up to [`MAX_LABELS`].
fn shown_labels<'a>(labels: &'a [Label], picked: &[Label]) -> Vec<&'a Label> {
    let (mut shown, rest): (Vec<&Label>, Vec<&Label>) =
        labels.iter().partition(|label| is_picked(picked, label));
    shown.extend(rest);
    shown.truncate(MAX_LABELS);
    shown
}

/// Title, elided to leave room for up to [`MAX_LABELS`] label chips after it, the filter's labels
/// ringed in the accent. True when it was cut; the chips painted, each with its rect.
pub(super) fn paint_title<'a>(
    row: &RowPaint<'_>,
    line: &TitleLine<'_>,
    pull_request: &'a PullRequestSummary,
) -> (bool, Vec<(&'a Label, Rect)>) {
    let (painter, palette) = (row.painter, row.palette);
    let (left, right) = line.span;
    let width = right - left;
    let chip_font = FontId::proportional(style::SMALL_SIZE - 1.0);
    let chips: Vec<(&Label, Arc<Galley>, Color32)> =
        shown_labels(&pull_request.labels, line.picked)
            .into_iter()
            .map(|label| {
                (
                    label,
                    painter.layout_no_wrap(label.name.clone(), chip_font.clone(), palette.text),
                    badges::label_fill(label, palette),
                )
            })
            .collect();
    let chips_width: f32 =
        chips.iter().map(|(_, galley, _)| chip_width(galley) + style::SPACE_XS).sum();
    let title_room =
        if width - chips_width >= MIN_TITLE_WIDTH { width - chips_width } else { width };
    let title = elide::line(
        painter,
        &pull_request.title,
        theme::fonts::semibold_font(style::BODY_SIZE),
        palette.text,
        title_room,
    );
    let is_cut = title.elided;
    let mut x = left + title.size().x + style::SPACE_S;
    // The title's words and the chips share one axis: the words' optical centre, not their box's.
    let top = theme::fonts::optical_top(painter, &title, line.y);
    painter.galley(pos2(left, top), title, palette.text);
    let mut painted = Vec::new();
    for (label, galley, fill) in chips {
        let size = vec2(chip_width(&galley), CHIP_HEIGHT);
        let rect = Rect::from_min_size(pos2(x, line.y - CHIP_HEIGHT / 2.0), size);
        if rect.right() > right {
            break;
        }
        let ring = is_picked(line.picked, label).then(|| Stroke::new(1.5, palette.accent));
        paint_chip(painter, rect, galley, (fill, palette.text), ring);
        painted.push((label, rect));
        x = rect.right() + style::SPACE_XS;
    }
    (is_cut, painted)
}

/// The painted label chips as buttons over the row: a hover rings a chip and says what a click
/// does; returns the label clicked.
pub(super) fn label_chips<'a>(
    ui: &Ui,
    row: &RowPaint<'_>,
    chips: &[(&'a Label, Rect)],
    picked: &[Label],
) -> Option<&'a Label> {
    let mut clicked = None;
    for &(label, rect) in chips {
        let response = ui.interact(rect, row.id.with(("label", &label.name)), Sense::click());
        let is_on = is_picked(picked, label);
        let name = label_action(&label.name, is_on);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
        if response.hovered() && !is_on {
            let stroke = Stroke::new(1.0, row.palette.border_strong);
            row.painter.rect_stroke(rect, style::RADIUS_CHIP, stroke, StrokeKind::Inside);
        }
        let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
        if response.on_hover_text(&name).clicked() {
            clicked = Some(label);
        }
    }
    clicked
}

/// What a click on the chip of label `name` does, for its tooltip and screen readers.
fn label_action(name: &str, is_picked: bool) -> String {
    if is_picked {
        format!("Stop filtering by label {name}")
    } else {
        format!("Filter by label {name}")
    }
}
