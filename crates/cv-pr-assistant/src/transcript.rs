//! The conversation as the panel shows and stores it: each question opens a turn, the agent's
//! events fill the running one. Events with no running turn (a late answer to a stopped turn
//! after a restart) are dropped, so they never land under the wrong question.
//!
//! The agent's work becomes the turn's steps: each tool call, and each stretch of thinking, timed
//! here by the wall clock as the events arrive (the CLIs stream no timestamps of their own that
//! both share). A turn's "thought" is the summed time of its thinking blocks, not the wait from
//! the question to the first token: that wait also holds the checkout and the CLI's start, which
//! are no thinking. When the turn ends, thinking still open ends with it; a tool call whose end
//! never came keeps no duration. [`saver`] writes what is stored to disk.
//!
//! A step keeps the start of its call's input, why the agent made it, the sub-agent it ran under,
//! its exit code, the lines it changed, a refusal and a notice; the whole input and output stay in
//! memory ([`details`]). Only the first [`MAX_DETAILED_STEPS`] of a turn keep their input once the
//! turn ends, so a long turn does not grow the chat file without end.

pub(super) mod details;
pub(super) mod saver;

use std::time::UNIX_EPOCH;

use review_agent::{
    AgentError, AgentEvent, Bounded, Hunk, INPUT_MAX, StepKind, StepOutcome, StepOutput, ToolInput,
    ToolStep,
};
use review_store::{
    AskOutcome, Chat, ChatQuote, ChatStep, ChatStepKind, ChatTurn, ChatUsage, MAX_DETAILED_STEPS,
    Stall, TurnEnd, TurnKind,
};

use self::details::StepDetails;

/// The longest input and purpose a step keeps in the chat file, in chars: our own bound.
const STORED_INPUT_CHARS: usize = 200;
/// The longest refusal a step keeps, in chars: our own bound.
const STORED_REFUSAL_CHARS: usize = 300;

/// What an event meant for the conversation.
#[derive(Debug, PartialEq)]
pub(crate) enum Applied {
    /// Text or a tool step went into the running turn (or nowhere).
    Progress,
    /// The CLI is ready and answers with `model`.
    Started { model: String },
    /// The running turn is complete.
    TurnDone,
    /// The turn or the session failed.
    Failed(AgentError),
    /// The process is gone.
    Closed,
}

/// Opens a turn for `question`, asked as `prompt`.
pub(crate) fn begin(
    chat: &mut Chat,
    kind: TurnKind,
    question: &str,
    quote: Option<ChatQuote>,
    prompt: String,
) {
    chat.turns.push(ChatTurn {
        kind,
        question: question.to_owned(),
        prompt,
        quote,
        ..ChatTurn::default()
    });
}

/// The turn the agent is answering, if any.
pub(crate) fn running(chat: &mut Chat) -> Option<&mut ChatTurn> {
    chat.turns.last_mut().filter(|turn| turn.end == TurnEnd::Running)
}

/// Takes in one event of the agent, arrived now; a call's whole input and output go to `details`.
pub(crate) fn apply(chat: &mut Chat, details: &mut StepDetails, event: AgentEvent) -> Applied {
    apply_at(chat, details, event, now_ms())
}

/// Takes in one event of the agent, arrived at `now` (Unix milliseconds).
fn apply_at(chat: &mut Chat, details: &mut StepDetails, event: AgentEvent, now: u64) -> Applied {
    if let AgentEvent::Started { session_id, model } = event {
        chat.session_id = Some(session_id);
        if let Some(turn) = running(chat) {
            turn.stall = None;
        }
        return Applied::Started { model };
    }
    let index = chat.turns.len().saturating_sub(1);
    let Some(turn) = running(chat) else {
        return without_turn(event);
    };
    // Any sign of the CLI ends a stall; only a retry or a silence starts one.
    turn.stall = None;
    match event {
        AgentEvent::Started { model, .. } => return Applied::Started { model },
        AgentEvent::Retrying { attempt, of, delay_ms, reason } => {
            turn.stall = Some(Stall::Retrying { attempt, of, delay_ms, reason });
        }
        AgentEvent::Silent { seconds } => turn.stall = Some(Stall::Silent { seconds }),
        AgentEvent::Heard | AgentEvent::Asks(_) | AgentEvent::AskEnded { .. } => {}
        AgentEvent::Text(text) => turn.answer.push_str(&text),
        AgentEvent::Thinking(text) => think(turn, &text, now),
        AgentEvent::ThinkingDone => end_thinking(turn, now),
        AgentEvent::Tool(step) => add_call(turn, details, index, step, now),
        AgentEvent::Output { id, output } => take_output(turn, details, index, &id, output),
        AgentEvent::Refused { id, reason } => {
            if let Some(step) = open_step(turn, &id) {
                step.refused = Some(cut(&reason, STORED_REFUSAL_CHARS));
            }
        }
        AgentEvent::Notice { id, text, detail } => {
            details.put(index, &id, ToolInput::Other { json: Bounded::of(&detail, INPUT_MAX, 0) });
            turn.steps.push(ChatStep {
                detail: text,
                kind: Some(ChatStepKind::Other),
                id,
                is_failed: true,
                is_notice: true,
                ..ChatStep::default()
            });
        }
        AgentEvent::ToolDone { id, outcome } => {
            if let Some(step) = open_step(turn, &id) {
                step.duration_ms = step.started_ms.map(|started| now.saturating_sub(started));
                step.is_failed = outcome == StepOutcome::Failed;
            }
        }
        AgentEvent::TurnDone(usage) => {
            turn.usage = Some(ChatUsage {
                input: usage.input,
                output: usage.output,
                cache_read: usage.cache_read,
                cache_write: usage.cache_write,
            });
            end_turn(turn, TurnEnd::Done, now);
            return Applied::TurnDone;
        }
        AgentEvent::Failed(error) => {
            end_turn(turn, TurnEnd::Failed(error.to_string()), now);
            return Applied::Failed(error);
        }
        AgentEvent::Closed => {
            let end = TurnEnd::Failed("The agent stopped before it finished.".to_owned());
            end_turn(turn, end, now);
            return Applied::Closed;
        }
    }
    Applied::Progress
}

/// What `event` means while no turn runs: only the ends of the session count.
fn without_turn(event: AgentEvent) -> Applied {
    match event {
        AgentEvent::Started { model, .. } => Applied::Started { model },
        AgentEvent::TurnDone(_) => Applied::TurnDone,
        AgentEvent::Failed(error) => Applied::Failed(error),
        AgentEvent::Closed => Applied::Closed,
        AgentEvent::Text(_)
        | AgentEvent::Thinking(_)
        | AgentEvent::ThinkingDone
        | AgentEvent::Tool(_)
        | AgentEvent::ToolDone { .. }
        | AgentEvent::Retrying { .. }
        | AgentEvent::Silent { .. }
        | AgentEvent::Heard
        | AgentEvent::Output { .. }
        | AgentEvent::Refused { .. }
        | AgentEvent::Notice { .. }
        | AgentEvent::Asks(_)
        | AgentEvent::AskEnded { .. } => Applied::Progress,
    }
}

/// A call of the turn `index` starts: its row, under its sub-agent's, and its whole input.
fn add_call(
    turn: &mut ChatTurn,
    details: &mut StepDetails,
    index: usize,
    step: ToolStep,
    now: u64,
) {
    details.put(index, &step.id, step.input.clone());
    let parent = step.parent.as_deref().and_then(|parent| step_index(turn, parent));
    turn.steps.push(tool_step(step, parent, now));
}

/// The output of the call `id` of the turn `index`: its exit code and changed lines on its row,
/// the whole output in the details.
fn take_output(
    turn: &mut ChatTurn,
    details: &mut StepDetails,
    index: usize,
    id: &str,
    output: StepOutput,
) {
    if let Some(step) = open_step(turn, id) {
        step.exit_code = output.exit_code;
        if !output.hunks.is_empty() {
            let (added, removed) = Hunk::counts(&output.hunks);
            (step.added, step.removed) = (Some(added), Some(removed));
        }
    }
    details.put_output(index, id, output);
}

/// The call `id` of the turn whose end has not come yet.
fn open_step<'a>(turn: &'a mut ChatTurn, id: &str) -> Option<&'a mut ChatStep> {
    turn.steps.iter_mut().rev().find(|step| {
        step.id == id && step.duration_ms.is_none() && step.kind != Some(ChatStepKind::Thinking)
    })
}

/// The index in the turn's steps of the call `id`.
fn step_index(turn: &ChatTurn, id: &str) -> Option<u32> {
    let index = turn.steps.iter().rposition(|step| step.id == id)?;
    u32::try_from(index).ok()
}

/// `text` within `chars` chars.
fn cut(text: &str, chars: usize) -> String {
    text.chars().take(chars).collect()
}

/// More thinking: the open stretch grows, or a new one starts.
fn think(turn: &mut ChatTurn, text: &str, now: u64) {
    match turn.steps.last_mut().filter(|step| is_open_thinking(step)) {
        Some(step) => step.thinking.push_str(text),
        None => turn.steps.push(ChatStep {
            kind: Some(ChatStepKind::Thinking),
            started_ms: Some(now),
            thinking: text.to_owned(),
            ..ChatStep::default()
        }),
    }
}

fn end_thinking(turn: &mut ChatTurn, now: u64) {
    for step in turn.steps.iter_mut().filter(|step| is_open_thinking(step)) {
        step.duration_ms = step.started_ms.map(|started| now.saturating_sub(started));
    }
}

fn is_open_thinking(step: &ChatStep) -> bool {
    step.kind == Some(ChatStepKind::Thinking) && step.duration_ms.is_none()
}

/// The stored step of `step`, under the step at `parent` when it ran in a sub-agent.
fn tool_step(step: ToolStep, parent: Option<u32>, now: u64) -> ChatStep {
    let purpose = match &step.input {
        ToolInput::Command { purpose, .. } => cut(purpose, STORED_INPUT_CHARS),
        _ => String::new(),
    };
    ChatStep {
        input: cut(&step.input.stored_text(), STORED_INPUT_CHARS),
        purpose,
        parent,
        tool: step.tool,
        detail: step.detail,
        kind: Some(chat_kind(step.kind)),
        id: step.id,
        started_ms: Some(now),
        ..ChatStep::default()
    }
}

/// The stored kind of a tool step.
fn chat_kind(kind: StepKind) -> ChatStepKind {
    match kind {
        StepKind::Read => ChatStepKind::Read,
        StepKind::Search => ChatStepKind::Search,
        StepKind::Run => ChatStepKind::Run,
        StepKind::Edit => ChatStepKind::Edit,
        StepKind::Other => ChatStepKind::Other,
        StepKind::Agent => ChatStepKind::Agent,
    }
}

/// Ends the turn as `end`; thinking still open ends with it, and so do a stall and every request
/// still waiting on a step. The steps past [`MAX_DETAILED_STEPS`] keep no input.
fn end_turn(turn: &mut ChatTurn, end: TurnEnd, now: u64) {
    end_thinking(turn, now);
    end_waiting(turn);
    for step in turn.steps.iter_mut().skip(MAX_DETAILED_STEPS) {
        step.input.clear();
        step.purpose.clear();
    }
    turn.stall = None;
    turn.end = end;
}

/// The steps that still wait on a request stop waiting, unanswered: nothing holds the request
/// once its turn is over.
fn end_waiting(turn: &mut ChatTurn) {
    for step in turn.steps.iter_mut().filter(|step| step.is_waiting) {
        step.is_waiting = false;
        step.waiting_title = None;
        step.asked = Some(AskOutcome::Unanswered);
    }
}

/// Ends the running turn as stopped by the user.
pub(crate) fn stop(chat: &mut Chat) {
    if let Some(turn) = running(chat) {
        end_turn(turn, TurnEnd::Stopped, now_ms());
    }
}

/// The wall clock in Unix milliseconds.
pub(crate) fn now_ms() -> u64 {
    let since_epoch =
        review_core::clock::system_now().duration_since(UNIX_EPOCH).unwrap_or_default();
    u64::try_from(since_epoch.as_millis()).unwrap_or(u64::MAX)
}

/// A conversation read from disk or shown again: a turn the app closed during counts as stopped.
/// Its open thinking keeps no length, since the clock ran on while nothing was thinking, and its
/// stall and its waiting requests end with it.
pub(crate) fn settle_loaded(chat: &mut Chat) {
    if let Some(turn) = running(chat) {
        end_waiting(turn);
        turn.stall = None;
        turn.end = TurnEnd::Stopped;
    }
}

#[cfg(test)]
mod tests {
    use review_agent::{AgentKind, Usage};

    use super::*;

    fn read(id: &str, path: &str) -> AgentEvent {
        AgentEvent::Tool(ToolStep::new(id.into(), "Read".into(), StepKind::Read, path))
    }

    fn done(id: &str, outcome: StepOutcome) -> AgentEvent {
        AgentEvent::ToolDone { id: id.into(), outcome }
    }

    #[test]
    fn events_fill_the_running_turn_until_it_is_done() {
        let mut chat = Chat::default();
        let mut details = StepDetails::default();
        begin(&mut chat, TurnKind::Question, "What changed?", None, String::new());
        let started = AgentEvent::Started { session_id: "s-9".into(), model: "haiku".into() };
        assert_eq!(
            apply(&mut chat, &mut details, started),
            Applied::Started { model: "haiku".into() }
        );
        assert_eq!(
            apply_at(&mut chat, &mut details, read("t1", "src/a.rs"), 1_000),
            Applied::Progress
        );
        apply_at(&mut chat, &mut details, AgentEvent::Text("It renames ".into()), 1_100);
        apply_at(&mut chat, &mut details, done("t1", StepOutcome::Ok), 1_400);
        apply_at(&mut chat, &mut details, AgentEvent::Text("`greet`.".into()), 1_500);
        let usage = Usage { input: 3, output: 40, cache_read: 12_000, cache_write: 0 };
        assert_eq!(
            apply_at(&mut chat, &mut details, AgentEvent::TurnDone(usage), 1_600),
            Applied::TurnDone
        );

        assert_eq!(chat.session_id.as_deref(), Some("s-9"));
        let turn = &chat.turns[0];
        assert_eq!(turn.answer, "It renames `greet`.");
        let step = &turn.steps[0];
        assert_eq!((step.tool.as_str(), step.detail.as_str()), ("Read", "src/a.rs"));
        assert_eq!(
            (step.kind, step.duration_ms, step.is_failed),
            (Some(ChatStepKind::Read), Some(400), false)
        );
        assert_eq!(turn.usage.map(|usage| usage.cache_read), Some(12_000));
        assert_eq!(turn.end, TurnEnd::Done);

        apply(&mut chat, &mut details, AgentEvent::Text("late".into()));
        assert_eq!(chat.turns[0].answer, "It renames `greet`.", "no running turn, no text");
    }

    /// A turn that ends, stopped here or found running when shown again, leaves no step waiting
    /// on a request: nothing holds the request any more.
    #[test]
    fn the_end_of_a_turn_ends_the_waits_on_its_steps() {
        for end in [stop as fn(&mut Chat), settle_loaded] {
            let mut chat = Chat::default();
            let mut details = StepDetails::default();
            begin(&mut chat, TurnKind::Question, "Push it?", None, String::new());
            apply_at(&mut chat, &mut details, read("t1", "src/a.rs"), 1_000);
            if let Some(step) = chat.turns[0].steps.first_mut() {
                step.is_waiting = true;
                step.waiting_title = Some("Claude Code asks to run a command".into());
            }
            end(&mut chat);
            let step = &chat.turns[0].steps[0];
            assert_eq!(
                (step.is_waiting, step.waiting_title.as_deref(), step.asked.as_ref()),
                (false, None, Some(&AskOutcome::Unanswered))
            );
        }
    }

    /// Thinking is timed from its first event to its end, its text kept with it; a tool's end
    /// finds its step by id and says whether it failed; the turn's end ends open thinking, and a
    /// tool whose end never came keeps no duration.
    #[test]
    fn steps_are_timed_from_their_start_to_their_end() {
        let mut chat = Chat::default();
        let mut details = StepDetails::default();
        begin(&mut chat, TurnKind::Question, "Why?", None, String::new());
        let thinking = |text: &str| AgentEvent::Thinking(text.into());
        apply_at(&mut chat, &mut details, thinking(""), 0);
        apply_at(&mut chat, &mut details, thinking("The parser branches"), 500);
        apply_at(&mut chat, &mut details, thinking(" on the first byte."), 900);
        apply_at(&mut chat, &mut details, AgentEvent::ThinkingDone, 6_000);
        apply_at(&mut chat, &mut details, read("t1", "src/parse.rs"), 6_100);
        apply_at(&mut chat, &mut details, read("t2", "src/lib.rs"), 6_200);
        apply_at(&mut chat, &mut details, done("t2", StepOutcome::Failed), 6_700);
        apply_at(&mut chat, &mut details, done("t9", StepOutcome::Ok), 6_800);
        apply_at(&mut chat, &mut details, thinking("Enough."), 7_000);
        apply_at(&mut chat, &mut details, AgentEvent::TurnDone(Usage::default()), 9_000);

        let steps = &chat.turns[0].steps;
        let shape: Vec<(Option<ChatStepKind>, Option<u64>, bool)> =
            steps.iter().map(|step| (step.kind, step.duration_ms, step.is_failed)).collect();
        let (thought, read) = (Some(ChatStepKind::Thinking), Some(ChatStepKind::Read));
        assert_eq!(
            shape,
            [
                (thought, Some(6_000), false),
                (read, None, false),
                (read, Some(500), true),
                (thought, Some(2_000), false),
            ]
        );
        assert_eq!(steps[0].thinking, "The parser branches on the first byte.");
    }

    /// A retry or a silence is the running turn's stall until the CLI's next event; the turn's end
    /// leaves none.
    #[test]
    fn a_stall_lasts_until_the_next_sign_of_the_cli() {
        let mut chat = Chat::default();
        let mut details = StepDetails::default();
        begin(&mut chat, TurnKind::Question, "Why?", None, String::new());
        let retrying = AgentEvent::Retrying {
            attempt: Some(2),
            of: Some(5),
            delay_ms: Some(4_000),
            reason: "overloaded".into(),
        };
        assert_eq!(apply_at(&mut chat, &mut details, retrying, 0), Applied::Progress);
        let retried = Stall::Retrying {
            attempt: Some(2),
            of: Some(5),
            delay_ms: Some(4_000),
            reason: "overloaded".into(),
        };
        assert_eq!(chat.turns[0].stall, Some(retried));
        apply_at(&mut chat, &mut details, AgentEvent::Text("It ".into()), 100);
        assert_eq!(chat.turns[0].stall, None, "the next text ends the retry");

        assert_eq!(
            apply_at(&mut chat, &mut details, AgentEvent::Silent { seconds: 45 }, 200),
            Applied::Progress
        );
        assert_eq!(chat.turns[0].stall, Some(Stall::Silent { seconds: 45 }));
        assert_eq!(apply_at(&mut chat, &mut details, AgentEvent::Heard, 300), Applied::Progress);
        assert_eq!(chat.turns[0].stall, None, "the CLI wrote again");

        apply_at(&mut chat, &mut details, AgentEvent::Silent { seconds: 60 }, 400);
        stop(&mut chat);
        assert_eq!(chat.turns[0].stall, None, "a stopped turn has no stall");
        assert_eq!(
            apply_at(&mut chat, &mut details, AgentEvent::Heard, 600),
            Applied::Progress,
            "no turn runs"
        );

        begin(&mut chat, TurnKind::Question, "Shown again?", None, String::new());
        apply_at(&mut chat, &mut details, AgentEvent::Silent { seconds: 45 }, 700);
        settle_loaded(&mut chat);
        assert_eq!(chat.turns[1].stall, None, "a turn settled as stopped has no stall");
    }

    #[test]
    fn failures_stops_and_restarts_end_the_running_turn() {
        let mut chat = Chat::default();
        let mut details = StepDetails::default();
        begin(&mut chat, TurnKind::Question, "One", None, String::new());
        let error = AgentError::Turn("rate limited".into());
        assert_eq!(
            apply(&mut chat, &mut details, AgentEvent::Failed(error.clone())),
            Applied::Failed(error)
        );
        assert_eq!(chat.turns[0].end, TurnEnd::Failed("rate limited".into()));

        begin(&mut chat, TurnKind::Question, "Two", None, String::new());
        stop(&mut chat);
        assert_eq!(chat.turns[1].end, TurnEnd::Stopped);

        begin(&mut chat, TurnKind::Question, "Three", None, String::new());
        assert_eq!(apply(&mut chat, &mut details, AgentEvent::Closed), Applied::Closed);
        assert!(matches!(chat.turns[2].end, TurnEnd::Failed(_)));

        let mut loaded = Chat { agent: AgentKind::Codex, ..Chat::default() };
        begin(&mut loaded, TurnKind::Question, "Cut off", None, String::new());
        apply_at(&mut loaded, &mut details, AgentEvent::Thinking("x".into()), 0);
        settle_loaded(&mut loaded);
        assert_eq!(loaded.turns[0].end, TurnEnd::Stopped, "the app closed during the turn");
        assert_eq!(
            loaded.turns[0].steps[0].duration_ms, None,
            "thinking cut off by the close has no known length"
        );
    }

    /// A started turn's call, `id`, running `line` for `purpose`.
    fn command(id: &str, line: &str, purpose: &str) -> ToolStep {
        ToolStep::new(id.into(), "Bash".into(), StepKind::Run, line)
            .with_input(ToolInput::command(line, purpose))
    }

    /// A call keeps the start of its input and its purpose, and names the sub-agent's step it ran
    /// under; the whole input stays in the details.
    #[test]
    fn a_call_keeps_its_input_its_purpose_and_its_sub_agent() {
        let mut chat = Chat::default();
        let mut details = StepDetails::default();
        begin(&mut chat, TurnKind::Question, "Why?", None, String::new());
        let task = ToolStep::new("t0".into(), "Task".into(), StepKind::Agent, "Look around");
        apply_at(&mut chat, &mut details, AgentEvent::Tool(task), 0);
        let long = format!("git log {}", "x".repeat(300));
        let call = command("t1", &long, "See the history").under("t0");
        assert_eq!(
            apply_at(&mut chat, &mut details, AgentEvent::Tool(call), 10),
            Applied::Progress
        );

        let steps = &chat.turns[0].steps;
        assert_eq!((steps[0].kind, steps[0].parent), (Some(ChatStepKind::Agent), None));
        assert_eq!(steps[1].input.chars().count(), 200, "the start of the input");
        assert_eq!((steps[1].purpose.as_str(), steps[1].parent), ("See the history", Some(0)));
        let kept = details.get(0, "t1").expect("the whole input");
        assert_eq!(kept.input, ToolInput::command(&long, "See the history"));
    }

    /// A call's output gives its exit code and the lines it changed; the output stays in the
    /// details.
    #[test]
    fn an_output_gives_the_exit_code_and_the_changed_lines() {
        let mut chat = Chat::default();
        let mut details = StepDetails::default();
        begin(&mut chat, TurnKind::Question, "Fix it", None, String::new());
        apply_at(&mut chat, &mut details, AgentEvent::Tool(command("t1", "cargo fmt", "")), 0);
        let hunks = Hunk::parse_unified("@@ -1,2 +1,3 @@\n-a\n+b\n+c\n+d\n-e\n");
        let output = StepOutput { exit_code: Some(2), hunks, ..StepOutput::default() };
        let event = AgentEvent::Output { id: "t1".into(), output: output.clone() };
        assert_eq!(apply_at(&mut chat, &mut details, event, 5), Applied::Progress);

        let step = &chat.turns[0].steps[0];
        assert_eq!((step.exit_code, step.added, step.removed), (Some(2), Some(3), Some(2)));
        let kept = details.get(0, "t1").and_then(|detail| detail.output.as_ref());
        assert_eq!(kept, Some(&output));
    }

    #[test]
    fn a_refusal_stays_on_its_call_within_its_bound() {
        let mut chat = Chat::default();
        let mut details = StepDetails::default();
        begin(&mut chat, TurnKind::Question, "Push it", None, String::new());
        apply_at(&mut chat, &mut details, AgentEvent::Tool(command("t1", "git push", "")), 0);
        let reason = "r".repeat(400);
        let event = AgentEvent::Refused { id: "t1".into(), reason };
        assert_eq!(apply_at(&mut chat, &mut details, event, 5), Applied::Progress);
        let refused = chat.turns[0].steps[0].refused.as_deref().unwrap_or_default();
        assert_eq!(refused.chars().count(), 300);
    }

    /// A notice is a failed row of its own; what it is about stays in the details.
    #[test]
    fn a_notice_is_a_failed_row_of_its_own() {
        let mut chat = Chat::default();
        let mut details = StepDetails::default();
        begin(&mut chat, TurnKind::Question, "Why?", None, String::new());
        let text = "Claude Code asked elicitation; Code View cannot answer it.";
        let notice = AgentEvent::Notice { id: "n1".into(), text: text.into(), detail: "{}".into() };
        assert_eq!(apply_at(&mut chat, &mut details, notice, 0), Applied::Progress);
        let step = &chat.turns[0].steps[0];
        assert_eq!((step.detail.as_str(), step.is_notice, step.is_failed), (text, true, true));
        let kept = details.get(0, "n1").map(|detail| detail.input.stored_text());
        assert_eq!(kept.as_deref(), Some("{}"));
    }

    /// Requests and their ends are the asks' business: the transcript only counts them as
    /// progress, in a running turn and without one.
    #[test]
    fn requests_and_their_ends_change_no_step() {
        let mut chat = Chat::default();
        let mut details = StepDetails::default();
        let ended = || AgentEvent::AskEnded { id: "r1".into() };
        assert_eq!(apply_at(&mut chat, &mut details, ended(), 0), Applied::Progress, "no turn");
        begin(&mut chat, TurnKind::Question, "Why?", None, String::new());
        let ask = review_agent::Ask {
            id: "r1".into(),
            step: None,
            tool: "Bash".into(),
            kind: review_agent::AskKind::Other { title: "Plan".into(), detail: String::new() },
            can_allow: true,
            can_allow_for_session: false,
            takes_reason: false,
        };
        assert_eq!(apply_at(&mut chat, &mut details, AgentEvent::Asks(ask), 0), Applied::Progress);
        assert_eq!(apply_at(&mut chat, &mut details, ended(), 0), Applied::Progress);
        assert_eq!(chat.turns[0].steps, Vec::<ChatStep>::new());
    }

    /// Once the turn ends, the steps past the 200th keep their tool, detail, kind and outcome only.
    #[test]
    fn steps_past_the_bound_keep_no_input_once_the_turn_ends() {
        let mut chat = Chat::default();
        let mut details = StepDetails::default();
        begin(&mut chat, TurnKind::Question, "Why?", None, String::new());
        for number in 0..=MAX_DETAILED_STEPS {
            let call = command(&format!("t{number}"), "git log", "History");
            apply_at(&mut chat, &mut details, AgentEvent::Tool(call), 0);
        }
        apply_at(&mut chat, &mut details, AgentEvent::TurnDone(Usage::default()), 1);
        let steps = &chat.turns[0].steps;
        let first = &steps[MAX_DETAILED_STEPS - 1];
        assert_eq!((first.input.as_str(), first.purpose.as_str()), ("git log", "History"));
        let past = &steps[MAX_DETAILED_STEPS];
        assert_eq!(
            (past.input.as_str(), past.purpose.as_str(), past.detail.as_str()),
            ("", "", "git log")
        );
    }
}
