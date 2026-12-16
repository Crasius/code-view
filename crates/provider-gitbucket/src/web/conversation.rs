//! A pull request's conversation page (`GET /{o}/{r}/pull/{n}`), read for what GitBucket's API
//! lacks: the comments on the pull request's commits, on diff lines or on a whole commit (recorded
//! on 4.48.0, the prefix instance and master; the same markup on all three).
//!
//! - `div#comment-list` holds, after the description and the general comments (which the API
//!   serves), one `div.panel` per group of line comments: GitBucket groups the comments of a file
//!   by their original lines (`getPullRequestComments`), and the web page shows each group as one
//!   conversation. The heading's `span.monospace` names the file; `div.fold-comments-{id}` holds
//!   the comments, each a `div.commit-comment-box#discussion_r{id}` right inside its
//!   `div.panel-body`, with attributes `filename`, `newline` and `oldline`: the comment's current
//!   line (only `oldline`: a deleted line; both: an unchanged one). The class `inline-comment` marks
//!   a comment on the pull request's head commit; one without stayed on an older commit, its line
//!   changed since (outdated), at its line there.
//! - A comment on a whole commit is a `div.panel.commit-comment-box.commit-comment-{id}` of its own.
//! - Each comment has its author (`a.username`), its time (the tooltip of
//!   `span[data-toggle=tooltip]`, `yyyy-MM-dd HH:mm:ss` in the server's time zone, without the
//!   zone) and its rendered body (`div.commit-commentContent-{id}`), written back as Markdown
//!   ([`super::markdown`]). The description's tooltip is the pull request's opening, whose UTC time
//!   the API names, so the two give the server's offset.
//! - Only these places are read, by nesting: a body's own markup never reads as a comment. A page
//!   without the comment list, or a group or comment without its parts, is refused, never guessed.

// RS-DONT-04: parses the host's pages, so indexing is checked here.
#![warn(clippy::string_slice, clippy::indexing_slicing)]

use review_core::{ProviderError, Result};
use time::macros::format_description;
use time::{Duration, OffsetDateTime, PrimitiveDateTime, UtcOffset};

use super::html::{Document, NodeId};
use super::markdown;

/// A comment as the page shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PageComment {
    pub id: u64,
    pub author: String,
    /// In the server's time zone.
    pub time: PrimitiveDateTime,
    /// The rendered body written as Markdown.
    pub body: String,
    pub place: Option<Place>,
}

/// Where a line comment sits now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Place {
    pub file: String,
    pub old_line: Option<u32>,
    pub new_line: Option<u32>,
    /// On the pull request's head commit (`inline-comment`).
    pub is_current: bool,
}

/// A group of comments the page shows as one conversation: the line comments of one file and
/// original line, or one comment on a whole commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PageThread {
    pub comments: Vec<PageComment>,
    /// The lines GitBucket saved with the first comment (`table.diff.inlinediff`), as a unified
    /// diff hunk's lines; `None` where it saved none.
    pub saved_lines: Option<String>,
}

/// What the conversation page names.
pub(crate) struct Conversation {
    /// When the description was written: the pull request's opening, in the server's time zone.
    pub opened_at: PrimitiveDateTime,
    pub threads: Vec<PageThread>,
}

pub(crate) fn parse(page: &str, origin: &str) -> Result<Conversation> {
    let document = Document::parse(page);
    let list = document.by_id("comment-list").ok_or_else(|| unrecognized("no comment list"))?;
    let mut opened_at = None;
    let mut threads = Vec::new();
    for entry in document.elements(list) {
        if document.has_class(entry, "commit-comment-box") {
            let comment = comment(&document, entry, origin, false)?;
            threads.push(PageThread { comments: vec![comment], saved_lines: None });
        } else if let Some(group) = group(&document, entry, origin)? {
            threads.push(group);
        } else if opened_at.is_none()
            && document.has_class(entry, "issue-comment-box")
            && document
                .find(entry, |node| {
                    document.attribute(node, "id").as_deref() == Some("issueContent")
                })
                .is_some()
        {
            opened_at = Some(tooltip_time(&document, entry)?);
        }
    }
    let opened_at = opened_at.ok_or_else(|| unrecognized("no description"))?;
    Ok(Conversation { opened_at, threads })
}

/// The line comment GitBucket answers a new one with: its `div.commit-comment-box` alone, on the
/// head commit it was written on.
pub(crate) fn parse_created(snippet: &str, origin: &str) -> Result<PageComment> {
    let document = Document::parse(snippet);
    let box_ = document
        .elements(0)
        .find(|node| document.has_class(*node, "commit-comment-box"))
        .ok_or_else(|| unrecognized("no new comment in the answer"))?;
    let mut created = comment(&document, box_, origin, true)?;
    if let Some(place) = &mut created.place {
        place.is_current = true;
    }
    Ok(created)
}

/// A comment's Markdown from its editor (`commit_comments/_data/{id}?dataType=html`), the text of
/// its `textarea[name=content]`.
pub(crate) fn parse_source(page: &str) -> Option<String> {
    let document = Document::parse(page);
    let area = document.find(0, |node| {
        document.name(node) == Some("textarea")
            && document.attribute(node, "name").as_deref() == Some("content")
    })?;
    Some(document.raw_text(area))
}

/// The comments of one group panel; `None` for any other panel (a general comment, a note).
fn group(document: &Document, panel: NodeId, origin: &str) -> Result<Option<PageThread>> {
    let fold = document.elements(panel).find(|child| {
        document.attribute(*child, "class").is_some_and(|classes| {
            classes.split_whitespace().any(|class| class.starts_with("fold-comments-"))
        })
    });
    let Some(fold) = fold else {
        return Ok(None);
    };
    let body = document
        .elements(fold)
        .find(|child| document.has_class(*child, "panel-body"))
        .ok_or_else(|| unrecognized("a group of line comments without its comments"))?;
    let comments = document
        .elements(body)
        .filter(|child| document.has_class(*child, "commit-comment-box"))
        .map(|box_| comment(document, box_, origin, true))
        .collect::<Result<Vec<_>>>()?;
    if comments.is_empty() {
        return Err(unrecognized("a group of line comments without its comments"));
    }
    let saved_lines = document
        .elements(fold)
        .find(|child| document.name(*child) == Some("table") && document.has_class(*child, "diff"))
        .map(|table| saved_lines(document, table));
    Ok(Some(PageThread { comments, saved_lines }))
}

/// One `div.commit-comment-box`: a line comment (`is_line`) or a comment on a whole commit.
fn comment(document: &Document, box_: NodeId, origin: &str, is_line: bool) -> Result<PageComment> {
    let id = comment_id(document, box_, is_line)?;
    let content_class = format!("commit-commentContent-{id}");
    let content = document
        .find(box_, |node| document.has_class(node, &content_class))
        .ok_or_else(|| unrecognized("a comment without its body"))?;
    let author = document
        .find(box_, |node| document.name(node) == Some("a") && document.has_class(node, "username"))
        .map(|link| document.text(link))
        .filter(|login| !login.is_empty())
        .ok_or_else(|| unrecognized("a comment without its author"))?;
    let place = if is_line {
        let line = |name: &str| -> Result<Option<u32>> {
            document
                .attribute(box_, name)
                .map(|value| {
                    value
                        .trim()
                        .parse::<u32>()
                        .map_err(|_| unrecognized("a line that is no number"))
                })
                .transpose()
        };
        let file = document
            .attribute(box_, "filename")
            .filter(|file| !file.is_empty())
            .ok_or_else(|| unrecognized("a line comment without its file"))?;
        let (old_line, new_line) = (line("oldline")?, line("newline")?);
        if old_line.is_none() && new_line.is_none() {
            return Err(unrecognized("a line comment without its line"));
        }
        Some(Place {
            file,
            old_line,
            new_line,
            is_current: document.has_class(box_, "inline-comment"),
        })
    } else {
        None
    };
    Ok(PageComment {
        id,
        author,
        time: tooltip_time(document, box_)?,
        body: markdown::of(document, content, origin),
        place,
    })
}

/// `discussion_r{id}` of a line comment, `commit-comment-{id}` of a commit's comment.
fn comment_id(document: &Document, box_: NodeId, is_line: bool) -> Result<u64> {
    let id = if is_line {
        document
            .attribute(box_, "id")
            .and_then(|id| id.strip_prefix("discussion_r").map(str::to_owned))
    } else {
        document.attribute(box_, "class").and_then(|classes| {
            classes
                .split_whitespace()
                .find_map(|class| class.strip_prefix("commit-comment-").map(str::to_owned))
        })
    };
    id.and_then(|id| id.parse().ok()).ok_or_else(|| unrecognized("a comment without its id"))
}

/// The first tooltip time below `id`.
fn tooltip_time(document: &Document, id: NodeId) -> Result<PrimitiveDateTime> {
    let span = document
        .find(id, |node| {
            document.name(node) == Some("span")
                && document.attribute(node, "data-toggle").as_deref() == Some("tooltip")
        })
        .ok_or_else(|| unrecognized("a comment without its time"))?;
    let title = document.attribute(span, "title").unwrap_or_default();
    PrimitiveDateTime::parse(
        title.trim(),
        format_description!("[year]-[month]-[day] [hour]:[minute]:[second]"),
    )
    .map_err(|_| unrecognized("a time GitBucket does not write"))
}

/// The saved lines as unified diff lines: ` `, `+` or `-` and the text.
fn saved_lines(document: &Document, table: NodeId) -> String {
    let mut lines = Vec::new();
    let rows = document.elements(table).flat_map(|child| {
        // The browser's parser puts rows into a `tbody`; GitBucket writes them right in the table.
        if document.name(child) == Some("tbody") {
            document.elements(child).collect()
        } else {
            vec![child]
        }
    });
    for row in rows.filter(|row| document.name(*row) == Some("tr")) {
        let Some(cell) = document.elements(row).find(|cell| document.has_class(*cell, "body"))
        else {
            continue;
        };
        let sign = if document.has_class(cell, "insert") {
            '+'
        } else if document.has_class(cell, "delete") {
            '-'
        } else {
            ' '
        };
        lines.push(format!("{sign}{}", document.raw_text(cell)));
    }
    lines.join("\n")
}

/// The server's offset from UTC: its time of the pull request's opening against the API's,
/// rounded to a quarter hour as time zones are. UTC when the two lie a day or more apart, which no
/// zone does (our own fallback). A comment written across a daylight saving change from the
/// opening is off by that change: the page names no zone.
pub(crate) fn server_offset(
    opened_local: PrimitiveDateTime,
    opened_utc: OffsetDateTime,
) -> UtcOffset {
    const QUARTER: i64 = 15 * 60;
    let difference = opened_local.assume_utc() - opened_utc.to_offset(UtcOffset::UTC);
    let seconds = (difference.whole_seconds() + QUARTER / 2).div_euclid(QUARTER) * QUARTER;
    if seconds.abs() >= Duration::DAY.whole_seconds() {
        return UtcOffset::UTC;
    }
    i32::try_from(seconds)
        .ok()
        .and_then(|seconds| UtcOffset::from_whole_seconds(seconds).ok())
        .unwrap_or(UtcOffset::UTC)
}

fn unrecognized(what: &str) -> ProviderError {
    ProviderError::Decode(format!(
        "GitBucket's pull request page is not as Code View knows it ({what}); open it on GitBucket"
    ))
}

#[cfg(test)]
mod tests {
    use time::macros::datetime;

    use super::*;

    const ORIGIN: &str = "http://localhost:18081";

    /// `(id, author, current line, is_current)` of a comment.
    type Shape<'a> = (u64, &'a str, Option<u32>, bool);

    /// The shape of each comment, per thread.
    fn shape(conversation: &Conversation) -> Vec<Vec<Shape<'_>>> {
        conversation
            .threads
            .iter()
            .map(|thread| {
                thread
                    .comments
                    .iter()
                    .map(|comment| {
                        let place = comment.place.as_ref().expect("a line comment");
                        (comment.id, comment.author.as_str(), place.new_line, place.is_current)
                    })
                    .collect()
            })
            .collect()
    }

    /// Recorded on 4.48.0 and master after a push: root's comment on line 5 and carol's reply moved
    /// to line 6, the one on line 20 stayed on the older commit (its line changed), the one on 25
    /// moved to 26. The last one's body holds a forged comment box, which reads as its text.
    #[test]
    fn reads_moved_outdated_and_forged_comments_on_both_versions() {
        for page in [
            include_str!("../../tests/fixtures/web/pull_4.48.0.html"),
            include_str!("../../tests/fixtures/web/pull_master.html"),
        ] {
            let conversation = parse(page, ORIGIN).unwrap();
            assert_eq!(
                shape(&conversation),
                vec![
                    vec![(5, "root", Some(6), true), (8, "carol", Some(6), true)],
                    vec![(6, "root", Some(20), false)],
                    vec![(7, "root", Some(26), true)],
                ]
            );
            let threads = &conversation.threads;
            assert_eq!(threads[0].comments[0].body, "Root on five");
            assert_eq!(threads[0].comments[0].place.as_ref().unwrap().file, "notes.txt");
            assert_eq!(threads[0].comments[0].place.as_ref().unwrap().old_line, None);
            assert_eq!(threads[2].comments[0].body, "Look:\n\nand `</div>` end");
        }
    }

    /// The prefix instance counts its own ids; a visitor without a session sees the same comments
    /// (recorded before the push: all on the head commit).
    #[test]
    fn reads_the_prefix_instance_and_a_visitors_page() {
        let prefix =
            parse(include_str!("../../tests/fixtures/web/pull_prefix.html"), ORIGIN).unwrap();
        let ids: Vec<Vec<u64>> = prefix
            .threads
            .iter()
            .map(|thread| thread.comments.iter().map(|comment| comment.id).collect())
            .collect();
        assert_eq!(ids, vec![vec![3, 6], vec![4], vec![5]]);

        let visitor =
            parse(include_str!("../../tests/fixtures/web/pull_anonymous_4.48.0.html"), ORIGIN)
                .unwrap();
        assert_eq!(
            shape(&visitor),
            vec![
                vec![(5, "root", Some(5), true), (8, "carol", Some(5), true)],
                vec![(6, "root", Some(20), true)],
                vec![(7, "root", Some(25), true)],
            ]
        );
        assert_eq!(visitor.opened_at, datetime!(2026-12-16 15:59:47));
    }

    /// Recorded on a 4.48.0 server in Europe/Berlin: the page writes 17:01:58 for the opening the
    /// API names as 16:01:58Z, so a comment written at 17:02:00 there was written at 16:02:00Z.
    #[test]
    fn the_descriptions_time_gives_the_servers_offset() {
        let conversation =
            parse(include_str!("../../tests/fixtures/web/pull_berlin_4.48.0.html"), ORIGIN)
                .unwrap();
        let offset = server_offset(conversation.opened_at, datetime!(2026-12-16 16:01:58 UTC));
        assert_eq!(offset, UtcOffset::from_hms(1, 0, 0).unwrap());
        let comment = &conversation.threads[0].comments[0];
        assert_eq!(comment.time.assume_offset(offset), datetime!(2026-12-16 16:02:00 UTC));

        let utc = server_offset(datetime!(2026-12-16 15:59:47), datetime!(2026-12-16 15:59:46 UTC));
        assert_eq!(utc, UtcOffset::UTC, "a second apart is the same zone");
        let india =
            server_offset(datetime!(2026-12-16 21:30:10), datetime!(2026-12-16 16:00:09 UTC));
        assert_eq!(india, UtcOffset::from_hms(5, 30, 0).unwrap());
    }

    #[test]
    fn reads_a_new_comment_and_an_editor() {
        let created = parse_created(
            include_str!("../../tests/fixtures/web/comment_created_4.48.0.html"),
            ORIGIN,
        )
        .unwrap();
        assert_eq!(
            (created.id, created.author.as_str(), created.body.as_str()),
            (4, "root", "A reply")
        );
        let place = created.place.unwrap();
        assert_eq!(
            (place.file.as_str(), place.new_line, place.old_line),
            ("notes.txt", Some(5), None)
        );
        assert!(place.is_current, "a new comment sits on the head commit");

        let editor = include_str!("../../tests/fixtures/web/comment_editor_4.48.0.html");
        assert_eq!(parse_source(editor).as_deref(), Some("Root on five"));
    }

    #[test]
    fn an_unknown_page_is_refused() {
        for page in ["<html><body>Sign in</body></html>", r#"<div id="comment-list"></div>"#] {
            let error = parse(page, ORIGIN).err().expect("refused");
            assert!(error.to_string().contains("not as Code View knows it"), "{error}");
        }
        let broken = r#"<div id="comment-list"><div class="panel"><div class="fold-comments-1"></div></div></div>"#;
        assert!(parse(broken, ORIGIN).is_err(), "a group without its comments");
    }
}
