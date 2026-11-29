//! The bounded texts, the stored form of each input and the hunks of edits and unified diffs.

use serde_json::json;

use super::{Bounded, Hunk, HunkLine, ToolInput};

fn added(text: &str) -> HunkLine {
    HunkLine::Added(text.to_owned())
}

fn removed(text: &str) -> HunkLine {
    HunkLine::Removed(text.to_owned())
}

fn context(text: &str) -> HunkLine {
    HunkLine::Context(text.to_owned())
}

#[test]
fn a_short_text_is_kept_whole() {
    let kept = Bounded::of("cargo test", 4, 6);
    assert_eq!(kept, Bounded { head: "cargo test".into(), tail: String::new(), dropped: 0 });
    assert!(!kept.is_cut());
    assert_eq!(kept.bytes(), 10);
}

#[test]
fn a_long_text_keeps_its_head_and_its_tail() {
    let kept = Bounded::of("0123456789abcdef", 4, 3);
    assert_eq!(kept, Bounded { head: "0123".into(), tail: "def".into(), dropped: 9 });
    assert!(kept.is_cut());
    assert_eq!(kept.bytes(), 7);
}

/// "é" and "ß" take two bytes each: a cut inside one moves to the boundary before it at the head
/// and after it at the tail, so no character is split.
#[test]
fn a_cut_never_splits_a_character() {
    let kept = Bounded::of("aébcdßz", 2, 2);
    assert_eq!(kept.head, "a");
    assert_eq!(kept.tail, "z");
    assert_eq!(kept.dropped, "ébcdß".len());
    let head_only = Bounded::of("ééé", 3, 0);
    assert_eq!((head_only.head.as_str(), head_only.tail.as_str()), ("é", ""));
    assert_eq!(head_only.dropped, 4);
}

#[test]
fn each_input_stores_as_one_text() {
    let cases = [
        (ToolInput::None, ""),
        (ToolInput::command("git log --oneline", "History"), "git log --oneline"),
        (ToolInput::Read { path: "src/a.rs".into(), start: None, count: None }, "src/a.rs"),
        (
            ToolInput::Read { path: "src/a.rs".into(), start: Some(10), count: Some(20) },
            "src/a.rs:10-29",
        ),
        (ToolInput::Read { path: "src/a.rs".into(), start: Some(7), count: None }, "src/a.rs:7"),
        (ToolInput::Search { pattern: "fn main".into(), scope: String::new() }, "fn main"),
        (ToolInput::Search { pattern: "fn main".into(), scope: "src".into() }, "fn main in src"),
        (
            ToolInput::Edit { path: "src/a.rs".into(), hunks: vec![Hunk::from_edit("a", "b")] },
            "src/a.rs\n-a\n+b",
        ),
        (
            ToolInput::Write { path: "new.txt".into(), content: Bounded::of("hi", 10, 0) },
            "new.txt\nhi",
        ),
        (
            ToolInput::Agent {
                agent: "Explore".into(),
                description: "Find the parser".into(),
                prompt: Bounded::of("Look in src.", 100, 0),
            },
            "Find the parser (Explore)\nLook in src.",
        ),
    ];
    for (input, stored) in cases {
        assert_eq!(input.stored_text(), stored, "{input:?}");
    }
    let other = ToolInput::other(&json!({"url": "https://example.com"}));
    assert_eq!(other.stored_text(), "{\n  \"url\": \"https://example.com\"\n}");
    let long = ToolInput::command(&"x".repeat(super::INPUT_MAX + 5), "");
    assert!(long.stored_text().ends_with('…'), "a cut command line says so");
}

#[test]
fn an_edit_removes_the_old_lines_and_adds_the_new_ones() {
    let hunk = Hunk::from_edit("let a = 1;\nlet b = 2;", "let a = 3;");
    assert_eq!(
        hunk,
        Hunk {
            old_start: 0,
            new_start: 0,
            lines: vec![removed("let a = 1;"), removed("let b = 2;"), added("let a = 3;")],
        }
    );
    let file = Hunk::from_new_file("one\ntwo\n");
    assert_eq!(file, Hunk { old_start: 0, new_start: 1, lines: vec![added("one"), added("two")] });
}

#[test]
fn a_unified_diff_gives_its_hunks_without_the_file_header() {
    let diff = "diff --git a/src/a.rs b/src/a.rs\nindex 1..2 100644\n--- a/src/a.rs\n+++ \
                b/src/a.rs\n@@ -1,3 +1,3 @@ fn main\n keep\n-old\n+new\n keep too\n@@ -10 +10,2 @@\n \
                ten\n+eleven\n\\ No newline at end of file\n";
    let hunks = Hunk::parse_unified(diff);
    assert_eq!(
        hunks,
        [
            Hunk {
                old_start: 1,
                new_start: 1,
                lines: vec![context("keep"), removed("old"), added("new"), context("keep too")],
            },
            Hunk { old_start: 10, new_start: 10, lines: vec![context("ten"), added("eleven")] },
        ]
    );
    assert_eq!(Hunk::parse_unified("not a diff\n+++ b\n-- nothing"), []);
    assert_eq!(Hunk::parse_unified("@@ -x,1 +1 @@\n+a"), [], "a header that does not parse");
}

/// A removed line that itself starts with "--" inside a hunk stays a line of the hunk.
#[test]
fn a_hunk_takes_the_lines_its_header_counts() {
    let hunks = Hunk::parse_unified("@@ -1,2 +1 @@\n--- a comment\n-x\n+y\n");
    assert_eq!(hunks.len(), 1);
    assert_eq!(hunks[0].lines, [removed("-- a comment"), removed("x"), added("y")]);
}

#[test]
fn hunks_are_cut_at_the_byte_bound_in_order() {
    let first = Hunk { old_start: 1, new_start: 1, lines: vec![added("aaaa"), added("bbbb")] };
    let second = Hunk { old_start: 9, new_start: 9, lines: vec![added("cccc")] };
    let both = vec![first.clone(), second];
    assert_eq!(Hunk::within(both.clone(), 12), both, "everything fits");
    let cut = Hunk::within(both.clone(), 6);
    let start = Hunk { lines: vec![added("aaaa")], old_start: 1, new_start: 1 };
    assert_eq!(cut, [start]);
    assert_eq!(Hunk::within(both.clone(), 9), [first], "the second hunk goes whole");
    assert_eq!(Hunk::within(both, 2), [], "not even one line fits");
}

#[test]
fn counts_sum_the_added_and_removed_lines() {
    let hunks = [
        Hunk::from_edit("a\nb", "c"),
        Hunk { old_start: 1, new_start: 1, lines: vec![context("k"), added("d")] },
    ];
    assert_eq!(Hunk::counts(&hunks), (2, 2));
    assert_eq!(Hunk::counts(&[]), (0, 0));
}
