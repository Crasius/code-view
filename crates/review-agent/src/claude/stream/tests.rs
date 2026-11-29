//! Tool calls, their outputs, sub-agents and refusals from Claude Code 2.1.332 recordings
//! (`tests/fixtures/claude/README.md`: B, H, G and D), and the fallbacks for shapes this version
//! does not know. Edit's input shape is the documented one; no recording holds an Edit call.

use std::path::Path;

use serde_json::{Value, json};

use super::ClaudeStream;
use super::calls::input_of;
use super::results::output_of;
use crate::{
    AgentEvent, Bounded, FileLines, Hunk, HunkLine, INPUT_MAX, OUTPUT_HEAD, OUTPUT_TAIL, StepKind,
    StepOutcome, StepOutput, ToolInput, ToolStep,
};

const AUTO_TOOLS: &str = include_str!("../../../tests/fixtures/claude/auto-tools.jsonl");
const AUTO_PUSH: &str = include_str!("../../../tests/fixtures/claude/auto-push.jsonl");
const REFUSALS: &str = include_str!("../../../tests/fixtures/claude/refusals.jsonl");
const SUB_AGENT: &str = include_str!("../../../tests/fixtures/claude/sub-agent.jsonl");
const WORKDIR: &str = "C:/work/repo";

fn replay(lines: &str) -> Vec<AgentEvent> {
    let mut stream = ClaudeStream::new(WORKDIR);
    let messages = lines.lines().filter_map(|line| serde_json::from_str::<Value>(line).ok());
    messages.flat_map(|message| stream.read(&message)).collect()
}

fn steps(events: &[AgentEvent]) -> Vec<&ToolStep> {
    events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::Tool(step) => Some(step),
            _ => None,
        })
        .collect()
}

/// The output of the call `id`.
fn output<'a>(events: &'a [AgentEvent], id: &str) -> &'a StepOutput {
    events
        .iter()
        .find_map(|event| match event {
            AgentEvent::Output { id: of, output } if of == id => Some(output),
            _ => None,
        })
        .unwrap_or_else(|| unreachable!("no output for {id} in {events:?}"))
}

/// The ends of the calls, each with the event right before it.
fn ends(events: &[AgentEvent]) -> Vec<(&AgentEvent, &AgentEvent)> {
    events
        .windows(2)
        .filter_map(|pair| match pair {
            [before, end @ AgentEvent::ToolDone { .. }] => Some((before, end)),
            _ => None,
        })
        .collect()
}

/// Every call ends once, right after its own output.
fn assert_each_output_comes_before_its_end(events: &[AgentEvent]) {
    let ends = ends(events);
    assert_eq!(ends.len(), steps(events).len(), "one end per call");
    for (before, end) in ends {
        let (AgentEvent::Output { id: output, .. }, AgentEvent::ToolDone { id, .. }) =
            (before, end)
        else {
            unreachable!("{end:?} comes after {before:?}, not after its output");
        };
        assert_eq!(output, id);
    }
}

/// The refused calls, each with the CLI's reason.
pub(in crate::claude) fn refusals(events: &[AgentEvent]) -> Vec<(&str, &str)> {
    events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::Refused { id, reason } => Some((id.as_str(), reason.as_str())),
            _ => None,
        })
        .collect()
}

fn text(head: &str) -> Bounded {
    Bounded { head: head.to_owned(), ..Bounded::default() }
}

#[test]
fn an_auto_turn_shows_each_calls_whole_input_and_its_output() {
    let events = replay(AUTO_TOOLS);
    let inputs: Vec<(&str, &ToolInput)> =
        steps(&events).into_iter().map(|step| (step.id.as_str(), &step.input)).collect();
    let log = ToolInput::command(
        "git log --oneline -3 && git branch --show-current",
        "Show last 3 commits and current branch",
    );
    let glob = ToolInput::Search { pattern: "**/*".to_owned(), scope: String::new() };
    let write = ToolInput::Write { path: "notes/probe.txt".to_owned(), content: text("hello") };
    let read = ToolInput::Read { path: "notes/probe.txt".to_owned(), start: None, count: None };
    assert_eq!(
        inputs,
        [("toolu-1", &log), ("toolu-2", &glob), ("toolu-3", &write), ("toolu-4", &read)]
    );
    assert_each_output_comes_before_its_end(&events);

    let ran = output(&events, "toolu-1");
    assert_eq!(
        (&ran.text, &ran.stderr, ran.exit_code),
        (&text("8b65c43 Initial commit\nmaster"), &None, None)
    );
    let found = output(&events, "toolu-2");
    let names: Vec<&str> = found.text.head.lines().collect();
    assert_eq!(names.len(), 33, "one file name per line");
    assert_eq!(names.get(18..21), Some(&["README.md", "src\\main.rs", "notes\\todo.md"][..]));
    let written = output(&events, "toolu-3");
    assert!(written.text.head.starts_with("File created successfully at: "), "{written:?}");
    assert!(written.hunks.is_empty(), "a new file's patch is empty");
    let lines = output(&events, "toolu-4");
    assert_eq!(lines.text, text("hello"));
    assert_eq!(lines.file_lines, Some(FileLines { start: 1, count: 1, total: 1 }));
    assert!(refusals(&events).is_empty(), "Auto allowed every call");
}

#[test]
fn a_push_in_auto_shows_the_command_that_ran_and_its_output() {
    let events = replay(AUTO_PUSH);
    let push = steps(&events)
        .into_iter()
        .find(|step| step.detail.starts_with("git push"))
        .unwrap_or_else(|| unreachable!("no push step in {events:?}"));
    assert_eq!(push.kind, StepKind::Run);
    let line = ToolInput::command(
        "git push origin main 2>&1; echo \"exit=$?\"",
        "Run git push origin main and capture exit code",
    );
    assert_eq!(push.input, line);
    let pushed = output(&events, &push.id);
    let stdout = "error: src refspec main does not match any\nerror: failed to push some refs to 'origin'\nexit=1";
    assert_eq!(pushed.text, text(stdout));
    let done = AgentEvent::ToolDone { id: push.id.clone(), outcome: StepOutcome::Ok };
    assert!(events.contains(&done), "the command ran; its own output says it failed");
    assert_each_output_comes_before_its_end(&events);
}

#[test]
fn a_refused_call_shows_the_clis_reason_and_still_ends_failed() {
    let events = replay(REFUSALS);
    let write = "Claude requested permissions to write to C:/work/repo\\notes\\g-lantern.txt, but you haven't granted it yet.";
    let bash = "This command requires approval";
    assert_eq!(refusals(&events), [("toolu-1", write), ("toolu-2", bash)], "once each");
    for id in ["toolu-1", "toolu-2"] {
        let refused = events
            .iter()
            .position(|event| matches!(event, AgentEvent::Refused { id: of, .. } if of == id));
        let failed = AgentEvent::ToolDone { id: id.to_owned(), outcome: StepOutcome::Failed };
        let ended = events.iter().position(|event| *event == failed);
        assert!(
            matches!((refused, ended), (Some(refused), Some(ended)) if refused < ended),
            "{id}"
        );
    }
    assert_each_output_comes_before_its_end(&events);
}

#[test]
fn a_refusal_without_its_system_line_comes_from_the_permission_decision() {
    let mut stream = ClaudeStream::new(WORKDIR);
    let call = json!({"type": "assistant", "message": {"id": "m1", "content": [
        {"type": "tool_use", "id": "toolu-9", "name": "Bash", "input": {"command": "rm x", "description": "Remove x"}},
    ]}});
    let result = json!({"type": "user", "message": {"content": [
        {"type": "tool_result", "content": "This command requires approval", "is_error": true, "tool_use_id": "toolu-9"},
    ]}, "tool_result_meta": [{"id": "toolu-9", "permission_decision": {"decision": "reject", "source": "config"}}]});
    let events: Vec<AgentEvent> =
        [call, result].iter().flat_map(|line| stream.read(line)).collect();
    assert_eq!(refusals(&events), [("toolu-9", "This command requires approval")]);
    let failed = AgentEvent::ToolDone { id: "toolu-9".to_owned(), outcome: StepOutcome::Failed };
    assert_eq!(events.last(), Some(&failed));
}

#[test]
fn a_call_the_user_denied_is_no_refusal() {
    let mut stream = ClaudeStream::new(WORKDIR);
    let call = json!({"type": "assistant", "message": {"id": "m1", "content": [
        {"type": "tool_use", "id": "toolu-2", "name": "Bash", "input": {"command": "git push", "description": "Push"}},
    ]}});
    // Recording I, line 79: the user said no on the request's card.
    let denied = json!({"type": "user", "message": {"role": "user", "content": [
        {"type": "tool_result", "content": "Not now.", "is_error": true, "tool_use_id": "toolu-2"},
    ]}, "parent_tool_use_id": null, "tool_use_result": "Error: Not now.", "tool_result_meta": [
        {"id": "toolu-2", "non_execution_kind": "permission-rule", "permission_decision": {"decision": "reject", "source": "user_reject"}},
    ]});
    let events: Vec<AgentEvent> =
        [call, denied].iter().flat_map(|line| stream.read(line)).collect();
    assert!(refusals(&events).is_empty(), "{events:?}");
    assert_eq!(output(&events, "toolu-2").text, text("Not now."));
    let failed = AgentEvent::ToolDone { id: "toolu-2".to_owned(), outcome: StepOutcome::Failed };
    assert_eq!(events.last(), Some(&failed));
}

#[test]
fn a_sub_agents_calls_show_under_its_own_step_with_its_report() {
    let events = replay(SUB_AGENT);
    let steps = steps(&events);
    let agents: Vec<&&ToolStep> =
        steps.iter().filter(|step| step.kind == StepKind::Agent).collect();
    let [agent] = agents.as_slice() else { unreachable!("one Agent step in {steps:?}") };
    let ToolInput::Agent { agent: kind, description, prompt } = &agent.input else {
        unreachable!("{:?}", agent.input)
    };
    assert_eq!((kind.as_str(), description.as_str()), ("general-purpose", "Count README.md lines"));
    assert!(prompt.head.starts_with("Read-only task. Find the file README.md"), "{prompt:?}");
    assert_eq!(agent.parent, None);

    let children: Vec<(&str, &str, Option<&str>)> = steps
        .iter()
        .filter(|step| step.parent.is_some())
        .map(|step| (step.id.as_str(), step.tool.as_str(), step.parent.as_deref()))
        .collect();
    let under = Some(agent.id.as_str());
    assert_eq!(
        children,
        [("toolu-3", "Glob", under), ("toolu-4", "Read", under)],
        "no hand-back row"
    );
    let read = ToolInput::Read { path: "README.md".to_owned(), start: None, count: None };
    assert_eq!(steps.iter().find(|step| step.id == "toolu-4").map(|step| &step.input), Some(&read));
    assert_eq!(output(&events, &agent.id).text, text("C:/work/repo\\README.md\n11"), "the report");
    assert_each_output_comes_before_its_end(&events);

    // The recording's child lines hold only calls and the prompt; child text and thinking are
    // proven by the written lines of `nothing_a_sub_agent_says_or_fails_becomes_the_turns`.
    let said: String = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::Text(text) | AgentEvent::Thinking(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(!said.contains("Read-only task"), "the sub-agent's prompt is not the answer");
    assert!(!events.iter().any(|event| matches!(event, AgentEvent::Failed(_))));
}

#[test]
fn nothing_a_sub_agent_says_or_fails_becomes_the_turns() {
    let mut stream = ClaudeStream::new(WORKDIR);
    let child = |line: Value| {
        let mut line = line;
        if let Some(line) = line.as_object_mut() {
            line.insert("parent_tool_use_id".to_owned(), json!("toolu-2"));
        }
        line
    };
    let lines = [
        child(
            json!({"type": "stream_event", "event": {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "child text"}}}),
        ),
        child(
            json!({"type": "stream_event", "event": {"type": "content_block_start", "index": 1, "content_block": {"type": "thinking", "thinking": ""}}}),
        ),
        child(
            json!({"type": "assistant", "error": "rate_limit", "message": {"id": "c1", "content": [{"type": "text", "text": "child answer"}]}}),
        ),
        child(json!({"type": "assistant", "message": {"id": "c2", "content": [
            {"type": "thinking", "thinking": "child thought"},
            {"type": "tool_use", "id": "toolu-3", "name": "Bash", "input": {"command": "false", "description": "Fail"}},
        ]}})),
        child(json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "content": "Exit code 1", "is_error": true, "tool_use_id": "toolu-3"},
        ]}})),
        child(json!({"type": "result", "subtype": "error_during_execution", "is_error": true})),
        json!({"type": "result", "subtype": "error_max_turns", "is_error": true}),
    ];
    let events: Vec<AgentEvent> = lines.iter().flat_map(|line| stream.read(line)).collect();
    let step = ToolStep::new("toolu-3".to_owned(), "Bash".to_owned(), StepKind::Run, "false")
        .with_input(ToolInput::command("false", "Fail"))
        .under("toolu-2");
    let ran = StepOutput { exit_code: Some(1), ..StepOutput::default() };
    let failed = AgentEvent::ToolDone { id: "toolu-3".to_owned(), outcome: StepOutcome::Failed };
    let turn = crate::AgentError::Turn("error_max_turns".to_owned());
    let expected = [
        AgentEvent::Tool(step),
        AgentEvent::Output { id: "toolu-3".to_owned(), output: ran },
        failed,
        AgentEvent::Failed(turn),
    ];
    assert_eq!(events.get(..4), Some(&expected[..]), "the child's rate limit is not the turn's");
    assert!(matches!(events.get(4..), Some([AgentEvent::TurnDone(_)])), "{events:?}");
}

#[test]
fn every_line_of_the_recordings_replays_alone_and_in_order() {
    for lines in [AUTO_TOOLS, AUTO_PUSH, REFUSALS, SUB_AGENT] {
        let events = replay(lines);
        assert!(matches!(events.last(), Some(AgentEvent::TurnDone(_))));
        for line in lines.lines() {
            let message: Value = serde_json::from_str(line).unwrap_or_default();
            ClaudeStream::new(WORKDIR).read(&message);
        }
    }
}

#[test]
fn an_edit_call_keeps_its_old_and_new_text_as_a_hunk() {
    let input =
        json!({"file_path": "C:/work/repo/src/lib.rs", "old_string": "a\nb", "new_string": "c"});
    let edit = ToolInput::Edit {
        path: "src/lib.rs".to_owned(),
        hunks: vec![Hunk::from_edit("a\nb", "c")],
    };
    assert_eq!(input_of("Edit", &input, Path::new(WORKDIR)), edit);
}

#[test]
fn a_renamed_or_missing_field_keeps_the_raw_input() {
    let renamed = [
        ("Bash", json!({"cmd": "ls", "description": "List"})),
        ("Read", json!({"path": "C:/work/repo/a.rs"})),
        ("Grep", json!({"query": "fn main", "path": "C:/work/repo"})),
        ("Glob", json!({"glob": "**/*.rs"})),
        ("Write", json!({"file_path": "C:/work/repo/a.txt", "text": "hi"})),
        ("Edit", json!({"file_path": "C:/work/repo/a.rs", "old_string": "a", "replacement": "b"})),
        ("Edit", json!({"file_path": "C:/work/repo/a.rs", "old_string": 1, "new_string": "b"})),
        ("Agent", json!({"description": "Look", "task": "Look around"})),
        ("Task", json!({"prompt": "Look around"})),
        ("WebFetch", json!({"url": "https://example.com"})),
        ("Bash", Value::Null),
    ];
    for (tool, input) in renamed {
        assert_eq!(
            input_of(tool, &input, Path::new(WORKDIR)),
            ToolInput::other(&input),
            "{tool} {input}"
        );
    }
}

#[test]
fn a_search_shows_its_folder_and_its_glob_filter() {
    let search = |input: Value| input_of("Grep", &input, Path::new(WORKDIR));
    let scope =
        |scope: &str| ToolInput::Search { pattern: "fn".to_owned(), scope: scope.to_owned() };
    let checkout = json!({"pattern": "fn", "path": "C:/work/repo", "glob": "*.rs"});
    assert_eq!(search(checkout), scope("*.rs"), "the checkout is no folder of its own");
    let folder = json!({"pattern": "fn", "path": "C:/work/repo/src", "glob": "*.rs"});
    assert_eq!(search(folder), scope("src, *.rs"));
    assert_eq!(search(json!({"pattern": "fn", "path": "C:/work/repo/src"})), scope("src"));
    assert_eq!(search(json!({"pattern": "fn", "path": "C:/work/repo"})), scope(""));
}

#[test]
fn a_grep_for_lines_or_counts_shows_what_it_found() {
    let block = json!({"type": "tool_result", "content": "src/a.rs:3:fn main", "tool_use_id": "t"});
    let found = |data: Value| output_of(&json!({"type": "user", "tool_use_result": data}), &block);
    let lines = json!({"mode": "content", "numFiles": 0, "filenames": [], "content": "src/a.rs:3:fn main", "numLines": 1});
    assert_eq!(found(lines).text, text("src/a.rs:3:fn main"));
    let counts = json!({"mode": "count", "numFiles": 1, "filenames": [], "content": "src/a.rs:1", "numMatches": 1});
    assert_eq!(found(counts).text, text("src/a.rs:1"));
    let files = json!({"mode": "files_with_matches", "numFiles": 2, "filenames": ["a.rs", "b.rs"]});
    assert_eq!(found(files).text, text("a.rs\nb.rs"));
}

#[test]
fn an_empty_text_of_the_tools_own_shows_what_the_model_saw() {
    let block = json!({"type": "tool_result", "content": "Command running in background with ID: b1", "tool_use_id": "t"});
    let line = json!({"type": "user", "tool_use_result": {"stdout": "", "stderr": "", "backgroundTaskId": "b1"}});
    assert_eq!(output_of(&line, &block).text, text("Command running in background with ID: b1"));
    let none = json!({"type": "tool_result", "content": "No files found", "tool_use_id": "t"});
    let glob = json!({"type": "user", "tool_use_result": {"filenames": [], "numFiles": 0}});
    assert_eq!(output_of(&glob, &none).text, text("No files found"));
}

#[test]
fn a_long_written_file_is_cut_to_the_input_budget() {
    let content = "x".repeat(INPUT_MAX + 10);
    let input = json!({"file_path": "C:/work/repo/big.txt", "content": content});
    let ToolInput::Write { path, content } = input_of("Write", &input, Path::new(WORKDIR)) else {
        unreachable!()
    };
    assert_eq!((path.as_str(), content.head.len(), content.dropped), ("big.txt", INPUT_MAX, 10));
}

#[test]
fn a_string_result_and_text_blocks_are_the_output_text() {
    let line = json!({"type": "user"});
    let string = json!({"type": "tool_result", "content": "done", "tool_use_id": "t"});
    assert_eq!(
        output_of(&line, &string),
        StepOutput { text: text("done"), ..StepOutput::default() }
    );
    let blocks = json!({"type": "tool_result", "tool_use_id": "t", "content": [
        {"type": "text", "text": "first"}, {"type": "image", "source": {}}, {"type": "text", "text": "second"},
    ]});
    assert_eq!(output_of(&line, &blocks).text, text("first\nsecond"));
    let long = "y".repeat(OUTPUT_HEAD + OUTPUT_TAIL + 5);
    let big = json!({"type": "tool_result", "content": long, "tool_use_id": "t"});
    assert_eq!(output_of(&line, &big).text.dropped, 5, "bounded by the output budgets");
}

#[test]
fn a_structured_patch_becomes_the_outputs_hunks() {
    let line = json!({"type": "user", "tool_use_result": {"filePath": "a.rs", "structuredPatch": [
        {"oldStart": 3, "oldLines": 2, "newStart": 3, "newLines": 2, "lines": [" keep", "-old", "+new"]},
    ]}});
    let block = json!({"type": "tool_result", "content": "The file a.rs has been updated.", "tool_use_id": "t"});
    let output = output_of(&line, &block);
    let hunk = Hunk {
        old_start: 3,
        new_start: 3,
        lines: vec![
            HunkLine::Context("keep".to_owned()),
            HunkLine::Removed("old".to_owned()),
            HunkLine::Added("new".to_owned()),
        ],
    };
    assert_eq!(output.hunks, [hunk]);
    assert_eq!(output.text, text("The file a.rs has been updated."));
}

#[test]
fn a_failed_command_reports_its_exit_code_from_the_result() {
    let line = json!({"type": "user", "tool_use_result": "Error: Exit code 2\nno such file"});
    let failed = json!({"type": "tool_result", "content": "Exit code 2\nno such file", "is_error": true, "tool_use_id": "t"});
    let output = output_of(&line, &failed);
    assert_eq!((output.exit_code, &output.text), (Some(2), &text("no such file")));
    let ok =
        json!({"type": "tool_result", "content": "Exit code 2\nno such file", "tool_use_id": "t"});
    assert_eq!(output_of(&line, &ok).exit_code, None, "only a failed result says its exit code");
    let stderr = json!({"type": "user", "tool_use_result": {"stdout": "out", "stderr": "warn"}});
    let ran = output_of(&stderr, &ok);
    assert_eq!((&ran.text, ran.stderr.as_ref()), (&text("out"), Some(&text("warn"))));
}
