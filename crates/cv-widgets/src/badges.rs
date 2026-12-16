use std::sync::Arc;

use egui::ecolor::HexColor;
use egui::{Color32, FontId, Galley, Response, RichText, Ui, Vec2};

use cv_base::theme::{self, Palette, icons, style};
use review_core::{Label, PullRequestState, ReviewVote, RunStatus};

use super::elide;

/// Between a chip's edge and its text.
const PILL_PADDING: Vec2 = Vec2::new(8.0, 2.0);

/// A rounded chip with text, used for states, labels and counts.
pub fn pill(ui: &mut Ui, text: &str, fill: Color32, text_color: Color32) -> Response {
    let galley = ui.painter().layout_no_wrap(text.to_owned(), pill_font(), text_color);
    paint_pill(ui, text, galley, fill, text_color)
}

fn pill_font() -> FontId {
    FontId::proportional(style::SMALL_SIZE)
}

/// A chip like [`pill`] painted with its left edge's middle at `left_center`, for rows that
/// lay out by hand. Returns its rect; the row names it for screen readers.
pub fn paint_pill_at(
    painter: &egui::Painter,
    left_center: egui::Pos2,
    text: &str,
    fill: Color32,
    text_color: Color32,
) -> egui::Rect {
    let galley = painter.layout_no_wrap(text.to_owned(), pill_font(), text_color);
    let size = galley.size() + PILL_PADDING * 2.0;
    let rect = egui::Rect::from_min_size(left_center - egui::vec2(0.0, size.y / 2.0), size);
    painter.rect_filled(rect, style::RADIUS_CHIP, fill);
    let top = theme::fonts::optical_top(painter, &galley, rect.center().y);
    painter.galley(egui::pos2(rect.min.x + PILL_PADDING.x, top), galley, text_color);
    rect
}

/// The chip around `galley`, named `text` for screen readers.
fn paint_pill(
    ui: &mut Ui,
    text: &str,
    galley: Arc<Galley>,
    fill: Color32,
    text_color: Color32,
) -> Response {
    // Measured before allocating, so wrapping layouts move the whole chip to the next row.
    let (rect, response) =
        ui.allocate_exact_size(galley.size() + PILL_PADDING * 2.0, egui::Sense::hover());
    ui.painter().rect_filled(rect, style::RADIUS_CHIP, fill);
    // The words' optical centre on the chip's middle: the line box's room under the baseline
    // would set them low in it.
    let top = theme::fonts::optical_top(ui.painter(), &galley, rect.center().y);
    ui.painter().galley(egui::pos2(rect.min.x + PILL_PADDING.x, top), galley, text_color);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));
    response
}

pub fn state_pill(ui: &mut Ui, state: PullRequestState, is_draft: bool) -> Response {
    let palette = theme::palette(ui.ctx());
    let (text, fill) = match (state, is_draft) {
        (PullRequestState::Open, true) => ("Draft", palette.text_secondary),
        (PullRequestState::Open, false) => ("Active", palette.accent),
        (PullRequestState::Merged, _) => ("Merged", palette.success),
        (PullRequestState::Closed, _) => ("Abandoned", palette.error),
    };
    pill(ui, text, fill, palette.on_accent)
}

/// A label's chip in a row `room` wide. A name too long for the row is cut with "…" and the chip
/// ends at the row's edge: at its full width the chip widened its card, and the card the whole
/// column around it. The whole name stays the chip's name for screen readers and joins its
/// tooltip while cut. A chip that fits is drawn as before.
pub fn label_chip(ui: &mut Ui, label: &Label, room: f32) -> Response {
    let palette = theme::palette(ui.ctx());
    let whole = ui.painter().layout_no_wrap(label.name.clone(), pill_font(), palette.text);
    let text_room = room - 2.0 * PILL_PADDING.x;
    let is_cut = whole.size().x > text_room;
    let galley = if is_cut {
        elide::line(ui.painter(), &label.name, pill_font(), palette.text, text_room)
    } else {
        whole
    };
    let response = paint_pill(ui, &label.name, galley, label_fill(label, &palette), palette.text);
    let response = if is_cut { response.on_hover_text(&label.name) } else { response };
    match label.description.as_deref() {
        Some(description) if !description.is_empty() => response.on_hover_text(description),
        _ => response,
    }
}

/// The label's own color, tinted so `palette.text` stays readable on it.
pub fn label_fill(label: &Label, palette: &Palette) -> Color32 {
    let base = label
        .color
        .as_deref()
        .map(|hex| hex.trim_start_matches('#'))
        // ecolor's integer parse also takes a leading `+`, which is no colour.
        .filter(|digits| digits.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .and_then(|digits| HexColor::from_str_without_hash(digits).ok())
        .map_or(palette.text_secondary, |hex| hex.color());
    if palette.is_dark { base.gamma_multiply(0.45) } else { base.gamma_multiply(0.22) }
}

pub fn vote_icon(vote: ReviewVote, palette: &Palette) -> (&'static str, Color32) {
    match vote {
        ReviewVote::Approved | ReviewVote::ApprovedWithSuggestions => {
            (icons::CHECK_CIRCLE, palette.success)
        }
        ReviewVote::WaitingForAuthor => (icons::CLOCK, palette.warning),
        ReviewVote::ChangesRequested => (icons::X_CIRCLE, palette.error),
        ReviewVote::None => (icons::CIRCLE_DASHED, palette.text_disabled),
    }
}

pub fn vote_label(vote: ReviewVote) -> &'static str {
    match vote {
        ReviewVote::None => "No vote",
        ReviewVote::Approved => "Approved",
        ReviewVote::ApprovedWithSuggestions => "Approved with suggestions",
        ReviewVote::WaitingForAuthor => "Waiting for author",
        ReviewVote::ChangesRequested => "Changes requested",
    }
}

pub fn run_status_icon(status: RunStatus, palette: &Palette) -> (&'static str, Color32) {
    match status {
        RunStatus::Queued => (icons::CLOCK, palette.text_secondary),
        RunStatus::Running => (icons::CIRCLE_NOTCH, palette.accent),
        RunStatus::Succeeded => (icons::CHECK_CIRCLE, palette.success),
        RunStatus::Failed => (icons::X_CIRCLE, palette.error),
        RunStatus::Canceled => (icons::PROHIBIT, palette.text_secondary),
        RunStatus::Skipped => (icons::SKIP_FORWARD, palette.text_disabled),
        RunStatus::Neutral => (icons::MINUS_CIRCLE, palette.text_secondary),
    }
}

pub fn run_status_label(status: RunStatus) -> &'static str {
    match status {
        RunStatus::Queued => "Queued",
        RunStatus::Running => "Running",
        RunStatus::Succeeded => "Succeeded",
        RunStatus::Failed => "Failed",
        RunStatus::Canceled => "Canceled",
        RunStatus::Skipped => "Skipped",
        RunStatus::Neutral => "Neutral",
    }
}

pub fn icon_text(icon: &str, color: Color32, size: f32) -> RichText {
    RichText::new(icon).color(color).size(size)
}

#[cfg(test)]
mod tests {
    use cv_base::theme::{self, Palette};
    use egui::Color32;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use review_core::Label;

    use super::{label_chip, label_fill, pill};

    /// The width of the row the chips stand in.
    const ROW: f32 = 200.0;
    /// Longer than [`ROW`] in any font.
    const LONG: &str = "needs-a-second-review-from-the-platform-security-and-compliance-team";
    /// Frames the pointer rests before a tooltip is looked for: two simulated seconds at
    /// kittest's quarter second a frame, four times egui's tooltip delay.
    const HOVER_FRAMES: usize = 8;

    /// Regression: a label's chip took its name's whole width, so with a wide font one long name
    /// widened the Labels card and with it the side column, which pushed the cards below past the
    /// window. The chip ends at its row's edge, says its whole name to screen readers and on
    /// hover, and a chip that fits is the pill it was.
    #[test]
    fn a_label_longer_than_its_row_is_cut_to_the_row_and_tells_its_name_on_hover() {
        let mut harness = Harness::builder()
            .with_size([400.0, 300.0])
            .with_context_setup(theme::fonts::install)
            .build_ui(|ui| {
                ui.set_width(ROW);
                let palette = theme::palette(ui.ctx());
                let chip =
                    |name: &str| Label { name: name.to_owned(), color: None, description: None };
                pill(ui, "bug", label_fill(&chip("bug"), &palette), palette.text);
                ui.horizontal_wrapped(|ui| {
                    label_chip(ui, &chip("bug"), ROW);
                    label_chip(ui, &chip(LONG), ROW);
                });
            });
        harness.run();
        let long = harness.get_by_label(LONG).rect();
        assert!(long.width() <= ROW && long.width() > ROW / 2.0, "cut to the row: {long:?}");
        let short: Vec<_> =
            harness.query_all_by_label("bug").map(|chip| chip.rect().size()).collect();
        assert_eq!(short.len(), 2, "the pill and the chip");
        assert_eq!(short.first(), short.last(), "a chip that fits is the pill");

        harness.hover_at(harness.get_by_label(LONG).rect().center());
        harness.run_steps(HOVER_FRAMES);
        assert_eq!(harness.query_all_by_label(LONG).count(), 2, "the chip and its tooltip");
        let fitting = harness.query_all_by_label("bug").last().expect("the chip").rect().center();
        harness.hover_at(fitting);
        harness.run_steps(HOVER_FRAMES);
        assert_eq!(harness.query_all_by_label("bug").count(), 2, "a whole name needs no tooltip");
        assert_eq!(harness.query_all_by_label(LONG).count(), 1, "the tooltip closed");
    }

    fn fill(color: Option<&str>) -> Color32 {
        let label =
            Label { name: "bug".into(), color: color.map(str::to_owned), description: None };
        label_fill(&label, &Palette::LIGHT)
    }

    #[test]
    fn a_label_is_tinted_with_its_hex_color_with_or_without_the_hash() {
        let cases = [
            ("f00", Color32::from_rgb(0xFF, 0, 0)),
            ("f008", Color32::from_rgba_unmultiplied(0xFF, 0, 0, 0x88)),
            ("d73a4a", Color32::from_rgb(0xD7, 0x3A, 0x4A)),
            ("d73a4a80", Color32::from_rgba_unmultiplied(0xD7, 0x3A, 0x4A, 0x80)),
        ];
        for (digits, color) in cases {
            let tinted = color.gamma_multiply(0.22);
            assert_eq!(fill(Some(digits)), tinted, "{digits}");
            assert_eq!(fill(Some(&format!("#{digits}"))), tinted, "#{digits}");
        }
    }

    #[test]
    fn a_label_colour_that_is_not_hex_digits_falls_back_to_the_secondary_text() {
        let fallback = Palette::LIGHT.text_secondary.gamma_multiply(0.22);
        assert_eq!(fill(Some("+abcde")), fallback);
        assert_eq!(fill(Some("#+abcde")), fallback);
        assert_eq!(fill(Some("not a colour")), fallback);
        assert_eq!(fill(Some("abcde")), fallback);
        assert_eq!(fill(None), fallback);
    }
}
