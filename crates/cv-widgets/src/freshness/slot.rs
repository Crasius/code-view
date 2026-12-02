//! The width of the chip's slot, measured from the chip's longest fixed texts in the fonts in use.
//!
//! The UI font is the system's (`cv_base::theme::fonts`): Segoe UI Variable on Windows, San
//! Francisco on macOS, Cantarell, Ubuntu or Noto Sans on Linux, and they differ in width. A fixed
//! number chosen with one of them elided the waiting text's live end, the countdown, with another.
//! So the slot takes the width of the widest text of [`fixed_texts`] with its mark and action words
//! as the chip draws them, in the fonts and at the scale in use, rounded up to a whole point.
//!
//! The measurement is kept in the context's temporary memory with the key it was taken for: the
//! scale (pixels per point) and the names in the proportional family's font chain. It is taken
//! again when either changes (a zoom, fonts installed anew); every other frame reads the kept value,
//! so no text is laid out for it per frame.
//!
//! Free-form texts are not part of the set: an organisation's name ("Needs SSO for {org}") and
//! counts beyond two digits. Such a label is cut at its end, after the action words took their
//! room, so the way out stays whole; the full label is the chip's accessible name and its tooltip
//! names the organisation.

use std::time::Duration;

use cv_base::theme::style;
use egui::{Color32, Context, FontFamily, FontId, Id};

use super::words::parts;
use super::{Freshness, Next, SEPARATOR, mark_width};

/// The longest host name the app connects to.
const LONGEST_HOST: &str = "Azure DevOps";
/// Counts of sources and pull requests: two digits each.
const COUNT: usize = 99;

/// The measured width and what it was measured for.
#[derive(Clone, Copy)]
struct Measured {
    key: u64,
    width: f32,
}

/// The slot's width in points for the fonts and scale of `ctx`: the chip, the page header's budget
/// and a card header all read this one value. Measured once per font chain and scale (see the
/// module documentation).
pub fn width(ctx: &Context) -> f32 {
    let pixels_per_point = ctx.pixels_per_point();
    let chain = ctx.fonts(|fonts| {
        egui::util::hash(fonts.definitions().families.get(&FontFamily::Proportional))
    });
    let key = egui::util::hash((pixels_per_point.to_bits(), chain));
    let id = Id::unique("freshness_slot_width");
    if let Some(measured) = ctx.data(|data| data.get_temp::<Measured>(id))
        && measured.key == key
    {
        return measured.width;
    }
    let width = measure(ctx);
    ctx.data_mut(|data| data.insert_temp(id, Measured { key, width }));
    width
}

/// Every fixed text the slot holds whole, as states: each state's label with its action words,
/// with the longest host name, the longest age and countdown of each form, and two-digit counts.
pub(super) fn fixed_texts() -> Vec<Freshness<'static>> {
    let host = LONGEST_HOST;
    let ages = [Duration::from_mins(59), Duration::from_hours(23), Duration::from_hours(999 * 24)];
    // The countdown's forms: seconds alone, minutes with seconds, whole minutes.
    let countdowns = [Duration::from_secs(89), Duration::from_secs(599), Duration::from_mins(999)];
    let mut states = vec![
        Freshness::SignInNeeded { host, message: "", age: None },
        Freshness::NotFound { repository: "", host, on_repository_page: false },
        Freshness::NotFound { repository: "", host, on_repository_page: true },
        Freshness::Failed { has_rows: true, message: "", age: None, next_try: None },
        Freshness::Failed { has_rows: false, message: "", age: None, next_try: None },
        Freshness::PartlyFailed { failed: COUNT, of: COUNT, sources: &[], can_retry: true },
        Freshness::Loading { done: COUNT, of: COUNT, pending: &[] },
        Freshness::Loading { done: 0, of: 1, pending: &[] },
        Freshness::Checking { host },
    ];
    states.extend(countdowns.map(|until| Freshness::Waiting { host, until, at: "", age: None }));
    for age in ages {
        states.extend([
            Freshness::Saved { age, exact: "", next: Next::WhenShown },
            Freshness::Slowed { age, host, until: "" },
            Freshness::Checked { age, exact: "" },
        ]);
    }
    states
}

/// The width the chip takes for `freshness` unelided: its mark, its label, and a separator and
/// the word for each action word. Digits count as the font's widest digit, so a font without
/// tabular figures fits every number of the same length.
pub(super) fn text_width(ctx: &Context, freshness: &Freshness<'_>) -> f32 {
    let parts = parts(freshness);
    let font = FontId::proportional(style::SMALL_SIZE);
    let mark = mark_width(parts.mark);
    ctx.fonts_mut(|fonts| {
        let widest_digit = ('0'..='9')
            .max_by(|a, b| fonts.glyph_width(&font, *a).total_cmp(&fonts.glyph_width(&font, *b)))
            .unwrap_or('0');
        let label: String = parts
            .label
            .chars()
            .map(|glyph| if glyph.is_ascii_digit() { widest_digit } else { glyph })
            .collect();
        let mut measure = |text: &str| {
            fonts.layout_no_wrap(text.to_owned(), font.clone(), Color32::PLACEHOLDER).size().x
        };
        let words: f32 =
            parts.words.iter().map(|word| measure(SEPARATOR) + measure(word.text)).sum();
        mark + measure(&label) + words
    })
}

fn measure(ctx: &Context) -> f32 {
    let widest = fixed_texts().iter().map(|state| text_width(ctx, state)).fold(0.0, f32::max);
    widest.ceil()
}
