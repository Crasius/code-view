//! Why a running turn shows no progress, as one quiet line below its answer: the CLI retrying its
//! request ("Retrying, attempt 2 of 5: overloaded"), or the CLI silent for a while ("No output
//! from Claude Code for 45 s. Still waiting.") with the link "Stop the answer". The retry is
//! progress the CLI reports, so it offers nothing to do; a silence offers the way out. The line
//! reads [`ChatTurn::stall`](review_store::ChatTurn::stall), which the transcript sets while the
//! turn runs and clears with the CLI's next event.

use std::fmt::Write as _;

use cv_base::theme::{self, icons, style};
use cv_widgets::{buttons, glyph};
use egui::{RichText, Ui};
use review_store::Stall;

use crate::brief::one_line;

/// The link that ends a silent answer; its own words, so it is not a second "Stop" beside the
/// composer's button.
pub(super) const STOP_LINK: &str = "Stop the answer";
/// Characters of the CLI's reason for a retry, at most (our own budget: one line in the card).
const MAX_REASON_CHARS: usize = 120;

/// The line's text for `stall` of the CLI called `cli`.
pub(super) fn text(stall: &Stall, cli: &str) -> String {
    match stall {
        Stall::Retrying { attempt, of, reason, .. } => {
            let mut text = match (attempt, of) {
                (Some(attempt), Some(of)) => format!("Retrying, attempt {attempt} of {of}"),
                (Some(attempt), None) => format!("Retrying, attempt {attempt}"),
                (None, _) => "Retrying".to_owned(),
            };
            let reason = one_line(reason, MAX_REASON_CHARS);
            if !reason.is_empty() {
                // Writing to a String cannot fail.
                let _infallible = write!(text, ": {reason}");
            }
            text
        }
        Stall::Silent { seconds } => {
            format!("No output from {cli} for {seconds} s. Still waiting.")
        }
    }
}

/// Draws the line for `stall` with the activity line's inset; true when "Stop the answer" was
/// clicked.
pub(super) fn show(ui: &mut Ui, stall: &Stall, cli: &str) -> bool {
    let palette = theme::palette(ui.ctx());
    let look =
        |text: &str| RichText::new(text).size(style::SMALL_SIZE).color(palette.text_secondary);
    let icon = match stall {
        Stall::Retrying { .. } => icons::ARROW_CLOCKWISE,
        Stall::Silent { .. } => icons::CLOCK,
    };
    let mut is_clicked = false;
    ui.horizontal_wrapped(|ui| {
        ui.set_min_height(buttons::SUBTLE_HEIGHT);
        ui.spacing_mut().item_spacing.x = style::SPACE_S;
        ui.add_space(style::SPACE_S);
        glyph::decorative(ui, look(icon).size(icons::SIZE_SMALL));
        ui.label(look(&text(stall, cli)));
        if matches!(stall, Stall::Silent { .. }) {
            let tooltip = "End this answer; the conversation stays";
            is_clicked = buttons::text_link(ui, STOP_LINK, tooltip).clicked();
        }
    });
    is_clicked
}

#[cfg(test)]
mod tests {
    use review_store::Stall;

    use super::text;

    fn retrying(attempt: Option<u32>, of: Option<u32>, reason: &str) -> Stall {
        Stall::Retrying { attempt, of, delay_ms: Some(2_000), reason: reason.into() }
    }

    #[test]
    fn a_retry_names_the_parts_the_cli_gave() {
        let line = |stall: Stall| text(&stall, "Claude Code");
        assert_eq!(
            line(retrying(Some(2), Some(5), "overloaded")),
            "Retrying, attempt 2 of 5: overloaded"
        );
        assert_eq!(line(retrying(Some(2), None, "overloaded")), "Retrying, attempt 2: overloaded");
        assert_eq!(line(retrying(None, None, "overloaded")), "Retrying: overloaded");
        assert_eq!(line(retrying(None, Some(5), "overloaded")), "Retrying: overloaded");
        assert_eq!(line(retrying(Some(3), Some(5), "  ")), "Retrying, attempt 3 of 5");
        assert_eq!(line(retrying(None, None, "")), "Retrying");
    }

    #[test]
    fn a_long_reason_stays_on_one_short_line() {
        let reason = format!("rate limited\n{}", "x".repeat(200));
        let shown = text(&retrying(Some(1), Some(3), &reason), "Codex");
        let reason = shown.strip_prefix("Retrying, attempt 1 of 3: ").expect("the prefix");
        assert!(!reason.contains('\n'), "one line: {shown:?}");
        assert!(reason.starts_with("rate limited x"), "{shown:?}");
        assert_eq!(reason.chars().count(), 121, "120 characters and the ellipsis: {shown:?}");
        assert!(reason.ends_with('…'));
    }

    #[test]
    fn a_silence_names_the_cli_and_the_seconds() {
        let stall = Stall::Silent { seconds: 45 };
        assert_eq!(
            text(&stall, "Claude Code"),
            "No output from Claude Code for 45 s. Still waiting."
        );
        let stall = Stall::Silent { seconds: 90 };
        assert_eq!(text(&stall, "Codex"), "No output from Codex for 90 s. Still waiting.");
    }
}
