//! The whole input and output of the conversation's calls, in memory only. A chat file keeps only
//! the start of a call's input: the saver clones the whole store on the UI thread for each save,
//! so the store stays small and the details stay here, until the conversation is replaced or the
//! app closes. Past [`MAX_DETAIL_BYTES`] the oldest call's detail leaves first.

use std::collections::{HashMap, VecDeque};

use review_agent::{Hunk, HunkLine, StepOutput, ToolInput};

/// The most detail one conversation keeps, in bytes: our own bound.
pub(crate) const MAX_DETAIL_BYTES: usize = 4 * 1024 * 1024;

/// A call's input and, once it came, its output.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct StepDetail {
    pub(crate) input: ToolInput,
    pub(crate) output: Option<StepOutput>,
}

/// A call is named by its turn's index and the CLI's id of it.
type Key = (usize, String);

/// The details of one conversation's calls, the oldest first out.
#[derive(Debug, Default)]
pub(crate) struct StepDetails {
    details: HashMap<Key, (StepDetail, usize)>,
    /// The calls in the order their detail came first.
    order: VecDeque<Key>,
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
    #[cfg_attr(not(test), expect(dead_code, reason = "the step rows do not open yet"))]
    pub(crate) fn get(&self, turn: usize, id: &str) -> Option<&StepDetail> {
        self.details.get(&(turn, id.to_owned())).map(|(detail, _)| detail)
    }

    /// Forgets every detail: the conversation was replaced.
    pub(crate) fn clear(&mut self) {
        self.details.clear();
        self.order.clear();
        self.bytes = 0;
    }

    /// Applies `change` to the call's detail, whose size is counted anew, so a replaced input or
    /// output no longer counts; then lets the oldest go until the bound holds.
    fn change(&mut self, turn: usize, id: &str, change: impl FnOnce(&mut StepDetail)) {
        let key = (turn, id.to_owned());
        let (detail, bytes) = self.details.entry(key.clone()).or_insert_with(|| {
            self.order.push_back(key);
            (StepDetail::default(), 0)
        });
        change(detail);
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
        }
    }
}

/// About how much memory `detail` holds.
fn detail_bytes(detail: &StepDetail) -> usize {
    input_bytes(&detail.input) + detail.output.as_ref().map_or(0, output_bytes)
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
        assert_eq!(details.bytes, 120);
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
}
