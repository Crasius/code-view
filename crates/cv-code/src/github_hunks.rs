//! Which lines of our diff GitHub takes a comment on. GitHub anchors comments only on the lines
//! of its own diff of the pull request, three unchanged lines around each change, whatever context
//! the user picked for ours; a comment elsewhere fails with 422 "Validation Failed". So the view
//! measures a line or a range against those hunks, worked out from our diff's lines.

use review_git::{DiffLine, FileDiff, LineKind};

use crate::diff_rows::{Row, RowKind};

/// The unchanged lines GitHub keeps around each change in a pull request's diff. It takes
/// comments only on lines of that diff, whatever context the user picked for ours, and runs of
/// more than twice as many unchanged lines split it into separate hunks, as `git diff -U3` does.
pub const CONTEXT: usize = 3;

/// `row` is a line of GitHub's diff of the file: a change, or an unchanged line at most
/// [`CONTEXT`] lines from one within the same hunk of `diff`.
pub fn contains(diff: &FileDiff, row: &Row) -> bool {
    if row.kind != RowKind::Line {
        return false;
    }
    let lines = diff.lines();
    [row.left, row.right].into_iter().flatten().any(|index| {
        let index = index as usize;
        lines.get(index).is_some_and(is_changed_line)
            || has_near_change(lines.get(..index).unwrap_or_default().iter().rev())
            || has_near_change(lines.get(index + 1..).unwrap_or_default().iter())
    })
}

fn is_changed_line(line: &DiffLine) -> bool {
    matches!(line.kind, LineKind::Added | LineKind::Deleted)
}

/// A change among the first [`CONTEXT`] of `lines`, before a hunk header ends them.
fn has_near_change<'a>(lines: impl Iterator<Item = &'a DiffLine>) -> bool {
    lines.take(CONTEXT).take_while(|line| line.kind != LineKind::Hunk).any(is_changed_line)
}

/// Rows `start..=end` run across more than one of GitHub's hunks: a collapsed or revealed gap
/// lies between them, their diff lines include a hunk header, or a run of unchanged lines among
/// them is longer than GitHub's hunks bridge (twice [`CONTEXT`]). GitHub takes a
/// multi-line comment only within one hunk.
pub fn spans_several(diff: &FileDiff, rows: &[Row], start: usize, end: usize) -> bool {
    let mut indices = None::<(u32, u32)>;
    for row in rows.get(start..=end).unwrap_or_default() {
        match row.kind {
            RowKind::Gap(_) | RowKind::Expanded => return true,
            RowKind::Line | RowKind::Removal => {
                for index in [row.left, row.right].into_iter().flatten() {
                    indices =
                        Some(indices.map_or((index, index), |(low, high)| {
                            (low.min(index), high.max(index))
                        }));
                }
            }
            // Left-out lines of a compact diff: a hunk header among them shows in the indices.
            RowKind::Separator | RowKind::Thread(_) | RowKind::Composer => {}
        }
    }
    let Some((low, high)) = indices else {
        return false;
    };
    let mut unchanged_run = 0;
    for line in &diff.lines()[low as usize..=high as usize] {
        match line.kind {
            LineKind::Hunk => return true,
            LineKind::Context => unchanged_run += 1,
            LineKind::Added | LineKind::Deleted => unchanged_run = 0,
        }
        if unchanged_run > 2 * CONTEXT {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff_rows::{Layout, rows_of};

    /// A diff made with more context than GitHub's: ten unchanged lines, a change, eight
    /// unchanged lines, a change, one more. GitHub's own diff has two hunks here, three lines
    /// around each change (the 422 "Validation Failed" of a range from line 1 to the change).
    fn wide_context() -> FileDiff {
        let unchanged = |numbers: std::ops::RangeInclusive<u32>| {
            numbers.map(|n| format!(" c{n}\n")).collect::<Vec<_>>().concat()
        };
        let text = format!(
            "@@ -1,21 +1,21 @@\n{}-x\n+X\n{}-y\n+Y\n{}",
            unchanged(1..=10),
            unchanged(11..=18),
            unchanged(19..=19)
        );
        FileDiff::parse_unified(text.as_bytes())
    }

    /// The row showing line `index` of the diff.
    fn row_of(rows: &[Row], index: u32) -> usize {
        rows.iter()
            .position(|row| {
                row.kind == RowKind::Line && (row.left == Some(index) || row.right == Some(index))
            })
            .expect("the line has a row")
    }

    #[test]
    fn github_takes_only_the_lines_of_its_own_three_line_hunks() {
        let diff = wide_context();
        let rows = rows_of(&diff, Layout::Inline, &[], &[], &[]).rows;
        let in_hunk = |index| contains(&diff, &rows[row_of(&rows, index)]);
        // Diff lines: 0 header, 1..=10 unchanged, 11 -x, 12 +X, 13..=20 unchanged, 21 -y, 22 +Y, 23.
        assert!(!in_hunk(7), "four lines above the change: outside GitHub's diff");
        assert!(in_hunk(8), "three lines above the change");
        assert!(in_hunk(11) && in_hunk(12), "the change itself");
        assert!(
            in_hunk(15) && in_hunk(18),
            "three lines after the first, before the second change"
        );
        assert!(!in_hunk(16) && !in_hunk(17), "the middle of eight unchanged lines");
        assert!(in_hunk(23), "the line after the last change");

        assert!(!spans_several(&diff, &rows, row_of(&rows, 8), row_of(&rows, 12)));
        assert!(
            spans_several(&diff, &rows, row_of(&rows, 8), row_of(&rows, 22)),
            "eight unchanged lines split GitHub's diff into two hunks"
        );
    }
}
