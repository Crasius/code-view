//! The whole input and output of the conversation's calls, in memory only. A chat file keeps only
//! the start of a call's input: the saver clones the whole store on the UI thread for each save,
//! so the store stays small and the details stay here, until the conversation is replaced or the
//! app closes. Past [`MAX_DETAIL_BYTES`] the oldest call's detail leaves first; the store keeps
//! the names of the calls that left, so their rows tell a call cut for the bound from one of a
//! conversation read from disk.
//!
//! Each text a row shows as lines (an output, an error output, a written file, a sub-agent's
//! prompt) is split into its lines once, when it is stored ([`Shown`]), so an opened row draws
//! only the lines in view and never splits a text per frame. The split lines count against the
//! bound like the texts they come from.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet, VecDeque};

use cv_widgets::numbers::format_bytes;
use review_agent::{Bounded, Hunk, HunkLine, StepOutput, ToolInput};

/// The most detail one conversation keeps, in bytes: our own bound.
pub(crate) const MAX_DETAIL_BYTES: usize = 4 * 1024 * 1024;

/// A call's input and, once it came, its output, with their texts split into lines.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct StepDetail {
    pub(crate) input: ToolInput,
    pub(crate) output: Option<StepOutput>,
    pub(crate) shown: Shown,
}

impl StepDetail {
    /// The call as its opened row shows it: the whole command, the path, the sub-agent's task or
    /// the raw input. Empty for [`ToolInput::None`].
    pub(crate) fn call(&self) -> Cow<'_, str> {
        match &self.input {
            ToolInput::Command { line, .. } => joined(line),
            ToolInput::Edit { path, .. } | ToolInput::Write { path, .. } => Cow::Borrowed(path),
            ToolInput::Agent { agent, description, .. } if agent.is_empty() => {
                Cow::Borrowed(description)
            }
            ToolInput::Agent { agent, description, .. } => {
                Cow::Owned(format!("{description} ({agent})"))
            }
            ToolInput::Other { json } => joined(json),
            ToolInput::None | ToolInput::Read { .. } | ToolInput::Search { .. } => {
                Cow::Owned(self.input.stored_text())
            }
        }
    }
}

/// The kept text of `text`, "…" where the cut is.
fn joined(text: &Bounded) -> Cow<'_, str> {
    if text.is_cut() {
        Cow::Owned(format!("{}…{}", text.head, text.tail))
    } else {
        Cow::Borrowed(&text.head)
    }
}

/// The texts of a call that a row draws line by line.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Shown {
    /// A written file's content or a sub-agent's prompt.
    pub(crate) input: Lines,
    /// The output, or a sub-agent's report.
    pub(crate) output: Lines,
    pub(crate) stderr: Lines,
}

impl Shown {
    fn of(input: &ToolInput, output: Option<&StepOutput>) -> Self {
        let input = match input {
            ToolInput::Write { content: text, .. } | ToolInput::Agent { prompt: text, .. } => {
                Lines::of(text)
            }
            ToolInput::None
            | ToolInput::Command { .. }
            | ToolInput::Read { .. }
            | ToolInput::Search { .. }
            | ToolInput::Edit { .. }
            | ToolInput::Other { .. } => Lines::default(),
        };
        let output_lines = output.map(|output| Lines::of(&output.text)).unwrap_or_default();
        let stderr = output.and_then(|output| output.stderr.as_ref()).map(Lines::of);
        Self { input, output: output_lines, stderr: stderr.unwrap_or_default() }
    }

    fn bytes(&self) -> usize {
        self.input.bytes() + self.output.bytes() + self.stderr.bytes()
    }
}

/// A bounded text as its lines: the lines of its start, then, when the text was cut, a line that
/// says how much was left out ([`Lines::gap`]), then the lines of its end.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Lines {
    pub(crate) lines: Vec<String>,
    /// The index of the line that marks the cut; `None` for a whole text.
    pub(crate) gap: Option<usize>,
}

impl Lines {
    pub(crate) fn of(text: &Bounded) -> Self {
        let mut lines: Vec<String> = text.head.lines().map(str::to_owned).collect();
        let gap = text.is_cut().then(|| {
            lines.push(gap_line(text.dropped));
            lines.len() - 1
        });
        lines.extend(text.tail.lines().map(str::to_owned));
        Self { lines, gap }
    }

    /// Whether part of the text between its start and its end was left out.
    pub(crate) fn is_cut(&self) -> bool {
        self.gap.is_some()
    }

    /// The kept lines as one text, the cut marked where it is.
    pub(crate) fn kept(&self) -> String {
        self.lines.join("\n")
    }

    /// About how much memory the lines hold.
    fn bytes(&self) -> usize {
        self.lines.iter().map(|line| line.len() + size_of::<String>()).sum()
    }
}

/// "… 12 KB left out …", the line where a cut text's middle was.
fn gap_line(dropped: usize) -> String {
    let size = format_bytes(u64::try_from(dropped).unwrap_or(u64::MAX));
    format!("… {size} left out …")
}

/// A call is named by its turn's index and the CLI's id of it.
type Key = (usize, String);

/// The details of one conversation's calls, the oldest first out.
#[derive(Debug, Default)]
pub(crate) struct StepDetails {
    details: HashMap<Key, (StepDetail, usize)>,
    /// The calls in the order their detail came first.
    order: VecDeque<Key>,
    /// The calls whose detail left for the bound, so their rows can say so; keys only.
    dropped: HashSet<Key>,
    bytes: usize,
}

impl StepDetails {
    /// Keeps the `input` of the call `id` of the turn `turn`.
    pub(crate) fn put(&mut self, turn: usize, id: &str, input: ToolInput) {
        self.change(turn, id, |detail| detail.input = input);
    }

    /// Keeps the `output` of the call `id` of the turn `turn`.
    pub(crate) fn put_output(&mut self, turn: usize, id: &str, output: StepOutput) {
        self.change(turn, id, |detail| detail.output = Some(output));
    }

    /// The detail of the call `id` of the turn `turn`, while it is kept.
    pub(crate) fn get(&self, turn: usize, id: &str) -> Option<&StepDetail> {
        self.details.get(&(turn, id.to_owned())).map(|(detail, _)| detail)
    }

    /// Whether the detail of the call `id` of the turn `turn` came and left for the bound, as
    /// against a call of a conversation read from disk, whose detail never came.
    pub(crate) fn was_dropped(&self, turn: usize, id: &str) -> bool {
        self.dropped.contains(&(turn, id.to_owned()))
    }

    /// Forgets every detail: the conversation was replaced.
    pub(crate) fn clear(&mut self) {
        self.details.clear();
        self.order.clear();
        self.dropped.clear();
        self.bytes = 0;
    }

    /// Applies `change` to the call's detail, splits its texts into lines anew and counts its size
    /// anew, so a replaced input or output no longer counts; then lets the oldest go until the
    /// bound holds.
    fn change(&mut self, turn: usize, id: &str, change: impl FnOnce(&mut StepDetail)) {
        let key = (turn, id.to_owned());
        self.dropped.remove(&key);
        let (detail, bytes) = self.details.entry(key.clone()).or_insert_with(|| {
            self.order.push_back(key);
            (StepDetail::default(), 0)
        });
        change(detail);
        detail.shown = Shown::of(&detail.input, detail.output.as_ref());
        let size = detail_bytes(detail);
        self.bytes = self.bytes - *bytes + size;
        *bytes = size;
        while self.bytes > MAX_DETAIL_BYTES {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some((_, bytes)) = self.details.remove(&oldest) {
                self.bytes -= bytes;
            }
            self.dropped.insert(oldest);
        }
    }
}

/// About how much memory `detail` holds.
fn detail_bytes(detail: &StepDetail) -> usize {
    input_bytes(&detail.input)
        + detail.output.as_ref().map_or(0, output_bytes)
        + detail.shown.bytes()
}

/// About how much memory `input` holds.
fn input_bytes(input: &ToolInput) -> usize {
    match input {
        ToolInput::None => 0,
        ToolInput::Command { line, purpose } => line.bytes() + purpose.len(),
        ToolInput::Read { path, .. } => path.len(),
        ToolInput::Search { pattern, scope } => pattern.len() + scope.len(),
        ToolInput::Edit { path, hunks } => path.len() + hunks_bytes(hunks),
        ToolInput::Write { path, content } => path.len() + content.bytes(),
        ToolInput::Agent { agent, description, prompt } => {
            agent.len() + description.len() + prompt.bytes()
        }
        ToolInput::Other { json } => json.bytes(),
    }
}

/// About how much memory `output` holds.
fn output_bytes(output: &StepOutput) -> usize {
    let stderr = output.stderr.as_ref().map_or(0, review_agent::Bounded::bytes);
    output.text.bytes() + stderr + hunks_bytes(&output.hunks)
}

fn hunks_bytes(hunks: &[Hunk]) -> usize {
    let line = |line: &HunkLine| match line {
        HunkLine::Context(text) | HunkLine::Added(text) | HunkLine::Removed(text) => text.len(),
    };
    hunks.iter().flat_map(|hunk| &hunk.lines).map(line).sum()
}

#[cfg(test)]
mod tests {
    use review_agent::{Bounded, StepOutput, ToolInput};

    use super::{MAX_DETAIL_BYTES, StepDetails};

    /// An input of `bytes` bytes.
    fn input(bytes: usize) -> ToolInput {
        ToolInput::Other { json: Bounded::of(&"x".repeat(bytes), bytes, 0) }
    }

    #[test]
    fn a_call_keeps_its_input_and_its_output() {
        let mut details = StepDetails::default();
        details.put(0, "t1", input(10));
        let output = StepOutput { exit_code: Some(0), ..StepOutput::default() };
        details.put_output(0, "t1", output.clone());
        let kept = details.get(0, "t1").expect("kept");
        assert_eq!((&kept.input, kept.output.as_ref()), (&input(10), Some(&output)));
        assert_eq!(details.get(1, "t1"), None, "another turn's call of the same id");
    }

    /// Past the bound the oldest call leaves first, and only as many as the bound needs.
    #[test]
    fn the_oldest_detail_leaves_first_past_the_bound() {
        let mut details = StepDetails::default();
        let third = MAX_DETAIL_BYTES / 3;
        for id in ["t1", "t2", "t3"] {
            details.put(0, id, input(third));
        }
        assert!(details.get(0, "t1").is_some(), "three thirds fit");
        details.put(1, "t4", input(third));
        assert_eq!(details.get(0, "t1"), None, "the oldest left");
        for (turn, id) in [(0, "t2"), (0, "t3"), (1, "t4")] {
            assert!(details.get(turn, id).is_some(), "{id} stays");
        }
        assert!(details.bytes <= MAX_DETAIL_BYTES);
    }

    /// An input or output given again for the same call replaces the earlier one in the count.
    #[test]
    fn a_replaced_input_or_output_counts_once() {
        let mut details = StepDetails::default();
        let output = |bytes: usize| StepOutput {
            text: Bounded::of(&"y".repeat(bytes), bytes, 0),
            ..StepOutput::default()
        };
        details.put(0, "t1", input(300));
        details.put(0, "t1", input(100));
        details.put_output(0, "t1", output(50));
        details.put_output(0, "t1", output(20));
        // The input, the output and the output's one split line.
        assert_eq!(details.bytes, 100 + 20 + 20 + size_of::<String>());
        let third = MAX_DETAIL_BYTES / 3;
        for _ in 0..6 {
            details.put(0, "t2", input(third));
        }
        assert!(details.get(0, "t1").is_some(), "t2 counts once, so t1 stays");
    }

    /// A call's output counts against the bound too; the call it belongs to is as old as its input.
    #[test]
    fn an_output_counts_as_part_of_its_call() {
        let mut details = StepDetails::default();
        let half = MAX_DETAIL_BYTES / 2;
        details.put(0, "t1", input(half - 10));
        details.put(0, "t2", input(half - 10));
        let output =
            StepOutput { text: Bounded::of(&"y".repeat(100), 100, 0), ..StepOutput::default() };
        details.put_output(0, "t2", output);
        assert_eq!(details.get(0, "t1"), None, "t1 is the oldest call");
        assert!(details.get(0, "t2").is_some_and(|detail| detail.output.is_some()));
        details.clear();
        assert_eq!((details.get(0, "t2"), details.bytes), (None, 0));
    }

    /// An output is split into its lines once, when it is stored; the lines count against the
    /// bound, so a call of many short lines counts more than its text.
    #[test]
    fn the_split_lines_count_inside_the_bound() {
        let mut details = StepDetails::default();
        let text = "ab\n".repeat(1_000);
        let output =
            StepOutput { text: Bounded::of(&text, text.len(), 0), ..StepOutput::default() };
        details.put_output(0, "t1", output);
        let kept = details.get(0, "t1").expect("kept");
        assert_eq!(kept.shown.output.lines.len(), 1_000);
        assert_eq!(
            (kept.shown.output.is_cut(), kept.shown.output.lines[999].as_str()),
            (false, "ab")
        );
        assert_eq!(details.bytes, 3_000 + 1_000 * (2 + size_of::<String>()));

        let lines = MAX_DETAIL_BYTES / (2 + size_of::<String>()) / 2;
        let many = "ab\n".repeat(lines);
        let output =
            StepOutput { text: Bounded::of(&many, many.len(), 0), ..StepOutput::default() };
        details.put_output(0, "t2", output.clone());
        details.put_output(0, "t3", output);
        assert_eq!(details.get(0, "t1"), None, "the split lines pushed the oldest out");
        assert!(details.bytes <= MAX_DETAIL_BYTES);
    }

    /// A cut text keeps the lines of its start and its end, with a line between them that says
    /// how much was left out.
    #[test]
    fn a_cut_text_keeps_the_lines_of_its_start_and_its_end() {
        let lines = super::Lines::of(&Bounded::of("one\ntwo\nthree\nfour\n", 8, 5));
        assert_eq!(lines.lines, ["one", "two", "… 6 B left out …", "four"]);
        assert_eq!((lines.gap, lines.is_cut()), (Some(2), true));
        assert_eq!(lines.kept(), "one\ntwo\n… 6 B left out …\nfour");
        let whole = super::Lines::of(&Bounded::of("one\ntwo\n", 8, 5));
        assert_eq!((whole.lines.len(), whole.is_cut()), (2, false));
    }

    /// A call whose detail left for the bound is told from one whose detail never came; it is
    /// kept again once its detail comes anew, and a replaced conversation forgets it.
    #[test]
    fn a_dropped_call_is_known_as_dropped() {
        let mut details = StepDetails::default();
        let half = MAX_DETAIL_BYTES / 2 + 1;
        details.put(0, "t1", input(half));
        details.put(0, "t2", input(half));
        assert_eq!(details.get(0, "t1"), None);
        assert!(details.was_dropped(0, "t1"));
        assert!(
            !details.was_dropped(0, "t2") && !details.was_dropped(0, "t9"),
            "kept, or never came"
        );
        details.put(0, "t1", input(half));
        assert!(details.get(0, "t1").is_some() && !details.was_dropped(0, "t1"), "came anew");
        assert!(details.was_dropped(0, "t2"), "and pushed t2 out");
        details.clear();
        assert!(!details.was_dropped(0, "t2"));
    }
}
