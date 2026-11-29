//! The whole of one tool call, for the chat's rows that open in place: what the call was given
//! ([`ToolInput`]) and what it gave back ([`StepOutput`]). Both CLIs' readers build the same
//! shapes through the constructors here, so a command, an edit or a written file looks the same
//! whichever CLI ran it.
//!
//! Every text is bounded ([`Bounded`]): a command's output can run to megabytes, and the chat keeps
//! each call's detail in memory for as long as the conversation shows. The bounds are our own
//! budgets, not a limit of either CLI. An edit is kept as diff hunks ([`Hunk`]): from the old and
//! new text of an edit call, from a new file's content, or from a unified diff the CLI reports.

#![warn(clippy::string_slice, clippy::indexing_slicing)]

use std::borrow::Cow;

use serde_json::Value;

/// Our own budget for one input: one command line, one written file's content, one raw JSON input.
pub const INPUT_MAX: usize = 8 * 1024;
/// Our own budget for the start of one output.
pub const OUTPUT_HEAD: usize = 32 * 1024;
/// Our own budget for the end of one output.
pub const OUTPUT_TAIL: usize = 32 * 1024;
/// Our own budget for the hunk lines of one step, summed.
pub const PATCH_MAX: usize = 16 * 1024;

/// A text cut to its start and its end: `head`, then `dropped` bytes left out, then `tail`. A text
/// that fits is all in `head`. Cuts fall on char boundaries.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Bounded {
    pub head: String,
    pub tail: String,
    /// Bytes of the text between `head` and `tail` that were left out.
    pub dropped: usize,
}

impl Bounded {
    /// `text` within `head` bytes of its start and `tail` bytes of its end.
    pub fn of(text: &str, head: usize, tail: usize) -> Self {
        if text.len() <= head.saturating_add(tail) {
            return Self { head: text.to_owned(), tail: String::new(), dropped: 0 };
        }
        let head_end = floor_boundary(text, head);
        let tail_start = ceil_boundary(text, text.len().saturating_sub(tail)).max(head_end);
        Self {
            head: text.get(..head_end).unwrap_or_default().to_owned(),
            tail: text.get(tail_start..).unwrap_or_default().to_owned(),
            dropped: tail_start - head_end,
        }
    }

    /// Whether part of the text was left out.
    pub fn is_cut(&self) -> bool {
        self.dropped > 0
    }

    /// The bytes kept.
    pub fn bytes(&self) -> usize {
        self.head.len() + self.tail.len()
    }

    /// The kept text as one string, with "…" where the cut is.
    pub fn joined(&self) -> Cow<'_, str> {
        if self.is_cut() {
            Cow::Owned(format!("{}…{}", self.head, self.tail))
        } else {
            Cow::Borrowed(&self.head)
        }
    }
}

/// The largest char boundary of `text` at or below `at`.
fn floor_boundary(text: &str, at: usize) -> usize {
    let mut at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at = at.saturating_sub(1);
    }
    at
}

/// The smallest char boundary of `text` at or above `at`.
fn ceil_boundary(text: &str, at: usize) -> usize {
    let mut at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at = at.saturating_add(1);
    }
    at
}

/// What a tool call was given, by the kind of call.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ToolInput {
    /// Nothing known beyond the step's one-line detail.
    #[default]
    None,
    /// A shell command and what the agent said it is for.
    Command { line: Bounded, purpose: String },
    /// A file read, from line `start` for `count` lines when the call names them.
    Read { path: String, start: Option<u32>, count: Option<u32> },
    /// A search for `pattern` within `scope` (a folder, a glob; empty for the checkout).
    Search { pattern: String, scope: String },
    /// A change to an existing file.
    Edit { path: String, hunks: Vec<Hunk> },
    /// A file written whole.
    Write { path: String, content: Bounded },
    /// A sub-agent started with `prompt`.
    Agent { agent: String, description: String, prompt: Bounded },
    /// The raw input, pretty-printed: the fallback for every shape this version does not know.
    Other { json: Bounded },
}

impl ToolInput {
    /// A command `line`, run for `purpose`.
    pub fn command(line: &str, purpose: &str) -> Self {
        Self::Command { line: Bounded::of(line, INPUT_MAX, 0), purpose: purpose.to_owned() }
    }

    /// The raw `input` of a call, pretty-printed.
    pub fn other(input: &Value) -> Self {
        let json = serde_json::to_string_pretty(input).unwrap_or_else(|_| input.to_string());
        Self::Other { json: Bounded::of(&json, INPUT_MAX, 0) }
    }

    /// The whole call as one text, for the chat file: the command line, the path with the lines
    /// read (`path:start-end`), the pattern and its scope, the path and its change, the written
    /// file, the sub-agent's task, or the raw input. Empty for [`ToolInput::None`].
    pub fn stored_text(&self) -> String {
        match self {
            Self::None => String::new(),
            Self::Command { line, .. } => line.joined().into_owned(),
            Self::Read { path, start, count } => match (start, count) {
                (Some(start), Some(count)) if *count > 1 => {
                    format!("{path}:{start}-{}", start.saturating_add(count - 1))
                }
                (Some(start), _) => format!("{path}:{start}"),
                (None, _) => path.clone(),
            },
            Self::Search { pattern, scope } if scope.is_empty() => pattern.clone(),
            Self::Search { pattern, scope } => format!("{pattern} in {scope}"),
            Self::Edit { path, hunks } => {
                let mut text = path.clone();
                for line in hunks.iter().flat_map(|hunk| &hunk.lines) {
                    text.push('\n');
                    text.push_str(&line.marked());
                }
                text
            }
            Self::Write { path, content } => format!("{path}\n{}", content.joined()),
            Self::Agent { agent, description, prompt } => {
                format!("{description} ({agent})\n{}", prompt.joined())
            }
            Self::Other { json } => json.joined().into_owned(),
        }
    }
}

/// One hunk of a change: its lines, starting at `old_start` in the old file and `new_start` in the
/// new one (1-based; 0 when the CLI did not say).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Hunk {
    pub old_start: u32,
    pub new_start: u32,
    pub lines: Vec<HunkLine>,
}

/// One line of a hunk, without its marker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HunkLine {
    Context(String),
    Added(String),
    Removed(String),
}

impl HunkLine {
    fn text(&self) -> &str {
        match self {
            Self::Context(text) | Self::Added(text) | Self::Removed(text) => text,
        }
    }

    /// The line with its unified-diff marker.
    fn marked(&self) -> String {
        let marker = match self {
            Self::Context(_) => ' ',
            Self::Added(_) => '+',
            Self::Removed(_) => '-',
        };
        format!("{marker}{}", self.text())
    }
}

impl Hunk {
    /// An edit that replaces `old` with `new`: every old line removed, every new line added. Where
    /// in the file it sits is not known.
    pub fn from_edit(old: &str, new: &str) -> Self {
        let removed = old.lines().map(|line| HunkLine::Removed(line.to_owned()));
        let added = new.lines().map(|line| HunkLine::Added(line.to_owned()));
        Self { old_start: 0, new_start: 0, lines: removed.chain(added).collect() }
    }

    /// A new file: every line of `content` added, from line 1.
    pub fn from_new_file(content: &str) -> Self {
        let lines = content.lines().map(|line| HunkLine::Added(line.to_owned())).collect();
        Self { old_start: 0, new_start: 1, lines }
    }

    /// The `@@ -a,b +c,d @@` hunks of a unified diff, each with as many lines as its header
    /// counts. File headers (`---`, `+++`, `diff`, `index`) and "\ No newline at end of file" are
    /// skipped; text that holds no hunk header gives no hunk.
    pub fn parse_unified(diff: &str) -> Vec<Self> {
        let mut hunks = Vec::new();
        // The open hunk and how many old and new lines it still takes.
        let mut open: Option<(Self, u32, u32)> = None;
        for line in diff.lines() {
            if let Some((hunk, old_left, new_left)) = open.as_mut() {
                let parsed = match line.chars().next() {
                    Some('+') => Some((HunkLine::Added(rest(line)), 0, 1)),
                    Some('-') => Some((HunkLine::Removed(rest(line)), 1, 0)),
                    Some(' ') => Some((HunkLine::Context(rest(line)), 1, 1)),
                    // Some tools strip the space of an empty context line.
                    None => Some((HunkLine::Context(String::new()), 1, 1)),
                    _ => None,
                };
                if let Some((parsed, old, new)) = parsed {
                    hunk.lines.push(parsed);
                    *old_left = old_left.saturating_sub(old);
                    *new_left = new_left.saturating_sub(new);
                    if *old_left == 0 && *new_left == 0 {
                        hunks.extend(open.take().map(|(hunk, ..)| hunk));
                    }
                    continue;
                }
                if line.starts_with('\\') {
                    continue;
                }
                hunks.extend(open.take().map(|(hunk, ..)| hunk));
            }
            if let Some((old_start, old_count, new_start, new_count)) = hunk_header(line) {
                let hunk = Self { old_start, new_start, lines: Vec::new() };
                if old_count == 0 && new_count == 0 {
                    hunks.push(hunk);
                } else {
                    open = Some((hunk, old_count, new_count));
                }
            }
        }
        hunks.extend(open.map(|(hunk, ..)| hunk));
        hunks
    }

    /// `hunks` with at most `max_bytes` of line text, summed in order: the hunk that crosses the
    /// bound keeps the lines before it, the hunks after it go.
    pub fn within(hunks: Vec<Self>, max_bytes: usize) -> Vec<Self> {
        let mut left = max_bytes;
        let mut kept = Vec::with_capacity(hunks.len());
        for mut hunk in hunks {
            let fits = hunk.lines.iter().position(|line| {
                let size = line.text().len();
                let fits = size <= left;
                left = left.saturating_sub(size);
                !fits
            });
            match fits {
                None => kept.push(hunk),
                Some(cut) => {
                    hunk.lines.truncate(cut);
                    if !hunk.lines.is_empty() {
                        kept.push(hunk);
                    }
                    break;
                }
            }
        }
        kept
    }

    /// The lines added and removed across `hunks`.
    pub fn counts(hunks: &[Self]) -> (u32, u32) {
        let lines = hunks.iter().flat_map(|hunk| &hunk.lines);
        let (mut added, mut removed) = (0_u32, 0_u32);
        for line in lines {
            match line {
                HunkLine::Added(_) => added = added.saturating_add(1),
                HunkLine::Removed(_) => removed = removed.saturating_add(1),
                HunkLine::Context(_) => {}
            }
        }
        (added, removed)
    }
}

/// The line after its one-char marker.
fn rest(line: &str) -> String {
    let mut chars = line.chars();
    chars.next();
    chars.as_str().to_owned()
}

/// The numbers of a `@@ -a[,b] +c[,d] @@` header: old start, old count, new start, new count (a
/// count left out is 1).
fn hunk_header(line: &str) -> Option<(u32, u32, u32, u32)> {
    let ranges = line.strip_prefix("@@ -")?;
    let (old, rest) = ranges.split_once(" +")?;
    let (new, _) = rest.split_once(" @@")?;
    let range = |text: &str| -> Option<(u32, u32)> {
        match text.split_once(',') {
            Some((start, count)) => Some((start.parse().ok()?, count.parse().ok()?)),
            None => Some((text.parse().ok()?, 1)),
        }
    };
    let ((old_start, old_count), (new_start, new_count)) = (range(old)?, range(new)?);
    Some((old_start, old_count, new_start, new_count))
}

/// What a finished call gave back.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StepOutput {
    /// Its output, or its result text.
    pub text: Bounded,
    pub stderr: Option<Bounded>,
    pub exit_code: Option<i32>,
    /// The change it made, as the CLI reports it.
    pub hunks: Vec<Hunk>,
    /// The lines a read returned, of how many the file has.
    pub file_lines: Option<FileLines>,
}

/// The lines a read returned: `count` lines from line `start` (1-based) of `total`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileLines {
    pub start: u32,
    pub count: u32,
    pub total: u32,
}

#[cfg(test)]
mod tests;
