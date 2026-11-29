//! Text cut to fit a width with an ellipsis, and the width a text takes. Plain lines are cut at
//! the end ([`line()`], [`job`]). References (`owner/repo#59`, `group/project!12`)
//! are cut in the middle so the number stays readable: `owner…/repo#59`, then `re…#59`. Paths
//! keep their end ([`path_end`]): `…/bin/claude`.
//!
//! Rows lay out their trailing parts (pills, durations, buttons) first and hand the remaining
//! width to these helpers; the full text belongs in the row's tooltip.

use std::sync::Arc;

use egui::text::{LayoutJob, TextWrapping};
use egui::{Color32, FontId, Galley, Painter, Ui};

const ELLIPSIS: &str = "…";

/// One line of `text`, cut with … at `max_width`. `galley.elided` says whether it was cut.
pub fn line(
    painter: &Painter,
    text: &str,
    font: FontId,
    color: Color32,
    max_width: f32,
) -> Arc<Galley> {
    job(painter, LayoutJob::simple_singleline(text.to_owned(), font, color), max_width)
}

/// The same for a prepared job.
pub fn job(painter: &Painter, mut job: LayoutJob, max_width: f32) -> Arc<Galley> {
    job.wrap = TextWrapping::truncate_at_width(max_width.max(1.0));
    painter.layout_job(job)
}

/// The width of `text` laid out on one unwrapped line in `font`.
pub fn text_width(ui: &Ui, text: &str, font: &FontId) -> f32 {
    ui.fonts_mut(|fonts| {
        fonts.layout_no_wrap(text.to_owned(), font.clone(), Color32::PLACEHOLDER).size().x
    })
}

/// `reference` cut to fit `width` when painted in `font`.
pub fn reference(ui: &Ui, reference: &str, font: &FontId, width: f32) -> String {
    fit_reference(reference, width, |text| text_width(ui, text, font))
}

/// The longest form of `text` that `measure` says fits `width`, in this order of preference:
/// the whole text; the owner cut (`contoso-pl…/data-loader#59`); the name cut (`data…#59`);
/// the number alone. Text without a trailing `#123` or `!123` is cut at the end.
fn fit_reference(text: &str, width: f32, measure: impl Fn(&str) -> f32) -> String {
    if measure(text) <= width {
        return text.to_owned();
    }
    let fits = |candidate: &str| measure(candidate) <= width;
    let Some(number_start) = number_start(text) else {
        return longest(text, |head| format!("{head}{ELLIPSIS}"), &fits)
            .unwrap_or_else(|| ELLIPSIS.to_owned());
    };
    let (path, number) = text.split_at(number_start);
    if let Some((owner, name)) = path.rsplit_once('/')
        && let Some(fitted) =
            longest(owner, |head| format!("{head}{ELLIPSIS}/{name}{number}"), &fits)
    {
        return fitted;
    }
    let name = path.rsplit_once('/').map_or(path, |(_, name)| name);
    longest(name, |head| format!("{head}{ELLIPSIS}{number}"), &fits)
        .unwrap_or_else(|| number.to_owned())
}

/// `text` cut to fit `width` when painted in `font`, keeping its end behind a leading ellipsis:
/// for a path, whose end (the file or program name) says the most.
pub fn path_end(ui: &Ui, text: &str, font: &FontId, width: f32) -> String {
    fit_end(text, width, |text| text_width(ui, text, font))
}

/// `text`, or its longest end after "…" that `measure` says fits `width`; "…" alone when none
/// does.
fn fit_end(text: &str, width: f32, measure: impl Fn(&str) -> f32) -> String {
    if measure(text) <= width {
        return text.to_owned();
    }
    let fits = |candidate: &str| measure(candidate) <= width;
    longest_end(text, |tail| format!("{ELLIPSIS}{tail}"), &fits)
        .unwrap_or_else(|| ELLIPSIS.to_owned())
}

/// Byte index of a trailing `#123` / `!123`.
fn number_start(text: &str) -> Option<usize> {
    let start = text.rfind(['#', '!'])?;
    let digits = &text[start + 1..];
    (!digits.is_empty() && digits.chars().all(|char| char.is_ascii_digit())).then_some(start)
}

/// `shape(prefix)` for the longest prefix of `source` (by characters, empty included) that fits.
fn longest(
    source: &str,
    shape: impl Fn(&str) -> String,
    fits: &dyn Fn(&str) -> bool,
) -> Option<String> {
    let ends: Vec<usize> =
        source.char_indices().map(|(index, _)| index).chain([source.len()]).collect();
    // Binary search over prefix lengths: shorter prefixes never get wider.
    let (mut low, mut high) = (0usize, ends.len() - 1);
    if !fits(&shape(&source[..ends[low]])) {
        return None;
    }
    while low < high {
        let middle = (low + high).div_ceil(2);
        if fits(&shape(&source[..ends[middle]])) {
            low = middle;
        } else {
            high = middle - 1;
        }
    }
    Some(shape(&source[..ends[low]]))
}

/// `shape(suffix)` for the longest suffix of `source` (by characters, empty included) that fits:
/// the suffix form of [`longest`].
fn longest_end(
    source: &str,
    shape: impl Fn(&str) -> String,
    fits: &dyn Fn(&str) -> bool,
) -> Option<String> {
    let starts: Vec<usize> =
        source.char_indices().map(|(index, _)| index).chain([source.len()]).collect();
    // Binary search over suffix starts: later starts give shorter suffixes, which never get wider.
    let (mut low, mut high) = (0usize, starts.len() - 1);
    if !fits(&shape(&source[starts[high]..])) {
        return None;
    }
    while low < high {
        let middle = usize::midpoint(low, high);
        if fits(&shape(&source[starts[middle]..])) {
            high = middle;
        } else {
            low = middle + 1;
        }
    }
    Some(shape(&source[starts[low]..]))
}

#[cfg(test)]
mod tests {
    use super::{fit_end, fit_reference};

    #[test]
    fn a_long_program_path_keeps_its_end() {
        let width = |text: &str| text.chars().count() as f32;
        let path = "/usr/local/bin/claude";
        assert_eq!(fit_end(path, 30.0, width), path, "fits whole");
        assert_eq!(fit_end(path, 10.0, width), "…in/claude");
        assert_eq!(fit_end(path, 0.0, width), "…", "no room");
    }

    /// One unit per character.
    fn fit(text: &str, width: usize) -> String {
        fit_reference(text, width as f32, |text| text.chars().count() as f32)
    }

    #[test]
    fn a_reference_that_fits_stays_whole() {
        assert_eq!(fit("team/app#59", 11), "team/app#59");
    }

    #[test]
    fn the_owner_goes_first_and_the_number_last() {
        let reference = "contoso-platform-tools/data-loader#59";
        assert_eq!(fit(reference, 26), "contoso-pl…/data-loader#59");
        assert_eq!(fit(reference, 16), "…/data-loader#59");
        assert_eq!(fit(reference, 10), "data-l…#59");
        assert_eq!(fit(reference, 4), "…#59");
        assert_eq!(fit(reference, 2), "#59");
    }

    #[test]
    fn gitlab_and_plain_texts() {
        assert_eq!(fit("group/sub/project!1234", 19), "group…/project!1234");
        assert_eq!(fit("group/sub/project!1234", 12), "projec…!1234");
        assert_eq!(fit("PROJ-1234 ticket", 6), "PROJ-…");
        assert_eq!(fit("issue #12 of many", 8), "issue #…");
    }
}
