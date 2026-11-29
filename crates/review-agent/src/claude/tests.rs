//! Claude Code's stream from trimmed probe recordings (Claude Code 2.1.304, `--model haiku`).
//! `turn-thinking.jsonl` is written after the Messages API's documented streaming shapes (thinking,
//! redacted thinking and signature blocks), not recorded: the recordings kept only the thinking
//! block's stop. The files in `from-docs/` (a usage limit, a model not found, a full context, an
//! unknown `error` value, an API retry) are written after the Agent SDK's documented message
//! shapes, not recorded (`tests/fixtures/claude/from-docs/README.md`).

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::stream::ClaudeStream;
use super::{ALLOWED_COMMANDS, args, models_from_initialize};
use crate::{
    AgentCli, AgentError, AgentEvent, AgentKind, ModelChoice, ModelPick, SessionConfig, StepKind,
    StepOutcome, ToolStep, Usage, resolve_model,
};

const INITIALIZE: &str = include_str!("../../tests/fixtures/claude/initialize.jsonl");
const TURN_TEXT: &str = include_str!("../../tests/fixtures/claude/turn-text.jsonl");
const TURN_TOOLS: &str = include_str!("../../tests/fixtures/claude/turn-tools.jsonl");
const TURN_INTERRUPTED: &str = include_str!("../../tests/fixtures/claude/turn-interrupted.jsonl");
const TURN_THINKING: &str = include_str!("../../tests/fixtures/claude/turn-thinking.jsonl");
const NOT_SIGNED_IN: &str = include_str!("../../tests/fixtures/claude/not-signed-in.jsonl");
const USAGE_LIMIT: &str =
    include_str!("../../tests/fixtures/claude/from-docs/turn-usage-limit.jsonl");
const MODEL_NOT_FOUND: &str =
    include_str!("../../tests/fixtures/claude/from-docs/turn-model-not-found.jsonl");
const CONTEXT_FULL: &str =
    include_str!("../../tests/fixtures/claude/from-docs/turn-context-full.jsonl");
const UNKNOWN_ERROR: &str =
    include_str!("../../tests/fixtures/claude/from-docs/turn-unknown-error.jsonl");
const API_RETRY: &str = include_str!("../../tests/fixtures/claude/from-docs/turn-api-retry.jsonl");
const SESSION: &str = "359d5d55-e977-442a-86e3-a94c827a4672";

fn read_all(stream: &mut ClaudeStream, lines: &str) -> Vec<AgentEvent> {
    lines.lines().flat_map(|line| stream.read(line).0).collect()
}

fn answer(events: &[AgentEvent]) -> String {
    events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

fn final_result(lines: &str) -> String {
    let result =
        lines.lines().filter_map(|line| serde_json::from_str::<Value>(line).ok()).next_back();
    result.and_then(|result| result["result"].as_str().map(str::to_owned)).unwrap()
}

#[test]
fn a_text_turn_starts_the_session_and_shows_the_streamed_text_once() {
    let mut stream = ClaudeStream::new("C:\\work\\pr-1");
    let events = read_all(&mut stream, TURN_TEXT);
    let started = AgentEvent::Started {
        session_id: SESSION.to_owned(),
        model: "claude-haiku-5-5".to_owned(),
    };
    let usage = Usage { input: 2, output: 4, cache_read: 4557, cache_write: 2679 };
    assert_eq!(events, [started, AgentEvent::Text("pong".to_owned()), AgentEvent::TurnDone(usage)]);
}

#[test]
fn a_tool_turn_shows_each_call_and_the_answer_without_repeats() {
    let mut stream = ClaudeStream::new("C:\\work\\pr-1");
    let events = read_all(&mut stream, TURN_TOOLS);
    let tools: Vec<&ToolStep> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::Tool(step) => Some(step),
            _ => None,
        })
        .collect();
    let bash = |id: &str, command: &str| ToolStep {
        id: id.to_owned(),
        tool: "Bash".to_owned(),
        kind: StepKind::Run,
        detail: command.to_owned(),
    };
    let echo = bash("toolu_01Xf9BnUKG6bHvyPMJPzCL43", "echo hi > y.txt");
    let status = bash("toolu_01GPQ6MQw21XU7uYddtNatRb", "git status");
    assert_eq!(tools, [&echo, &status]);
    let ends: Vec<&AgentEvent> =
        events.iter().filter(|event| matches!(event, AgentEvent::ToolDone { .. })).collect();
    let failed =
        |id: &str| AgentEvent::ToolDone { id: id.to_owned(), outcome: StepOutcome::Failed };
    assert_eq!(ends, [&failed(&echo.id), &failed(&status.id)], "denied, then exit code 128");
    assert_eq!(answer(&events), final_result(TURN_TOOLS), "every delta once, nothing twice");
    assert!(!events.iter().any(|event| matches!(event, AgentEvent::Failed(_))));
    assert!(
        matches!(events.last(), Some(AgentEvent::TurnDone(usage)) if usage.cache_read == 14070)
    );
}

#[test]
fn thinking_streams_as_its_own_steps_around_the_tool_and_its_end() {
    let mut stream = ClaudeStream::new("C:\\work\\pr-1");
    let events = read_all(&mut stream, TURN_THINKING);
    let thinking = |text: &str| AgentEvent::Thinking(text.to_owned());
    let read = ToolStep {
        id: "toolu_read_1".to_owned(),
        tool: "Read".to_owned(),
        kind: StepKind::Read,
        detail: "src/parse.rs".to_owned(),
    };
    let expected = [
        thinking(""),
        thinking("The parser branches on the first byte."),
        thinking(" I should read it."),
        AgentEvent::ThinkingDone,
        AgentEvent::Tool(read),
        AgentEvent::ToolDone { id: "toolu_read_1".to_owned(), outcome: StepOutcome::Ok },
        thinking(""),
        AgentEvent::ThinkingDone,
        AgentEvent::Text("It parses.".to_owned()),
    ];
    assert_eq!(events.get(1..10), Some(&expected[..]), "redacted thinking has no text");
    assert!(matches!(events.last(), Some(AgentEvent::TurnDone(_))));
}

#[test]
fn an_interrupted_turn_ends_without_an_error_and_the_session_goes_on() {
    let mut stream = ClaudeStream::new("C:\\work\\pr-1");
    stream.interrupt_requested();
    let events = read_all(&mut stream, TURN_INTERRUPTED);
    let done = events.iter().filter(|event| matches!(event, AgentEvent::TurnDone(_))).count();
    let started = events.iter().filter(|event| matches!(event, AgentEvent::Started { .. })).count();
    assert_eq!((done, started), (2, 1), "two turns, one start");
    assert!(!events.iter().any(|event| matches!(event, AgentEvent::Failed(_))));
    assert!(
        answer(&events).ends_with(
            "The first thing you asked was for me to reply with the single word \"pong.\""
        )
    );
}

#[test]
fn a_missing_sign_in_is_not_signed_in_and_shows_no_text() {
    let mut stream = ClaudeStream::new("C:\\work\\pr-1");
    let events = read_all(&mut stream, NOT_SIGNED_IN);
    let failed = AgentEvent::Failed(AgentError::NotSignedIn(AgentKind::Claude));
    assert_eq!(events.get(1..), Some(&[failed, AgentEvent::TurnDone(Usage::default())][..]));
    assert_eq!(answer(&events), "");
}

#[test]
fn a_failed_turn_reports_the_clis_own_words() {
    let mut stream = ClaudeStream::new("C:\\work\\pr-1");
    let limit = json!({"type": "result", "subtype": "success", "is_error": true, "result": "Claude AI usage limit reached|1792498800"});
    let events = stream.read(&limit.to_string()).0;
    assert_eq!(
        events.first(),
        Some(&AgentEvent::Failed(AgentError::Turn(
            "Claude AI usage limit reached|1792498800".to_owned()
        )))
    );
}

/// The failure a recorded or written turn ends with; `None` when it does not fail.
fn failure(lines: &str) -> Option<AgentError> {
    let mut stream = ClaudeStream::new("C:\\work\\pr-1");
    let events = read_all(&mut stream, lines);
    assert!(matches!(events.last(), Some(AgentEvent::TurnDone(_))), "{events:?}");
    events.into_iter().find_map(|event| match event {
        AgentEvent::Failed(error) => Some(error),
        _ => None,
    })
}

#[test]
fn a_usage_limit_says_when_it_resets() {
    let limit = AgentError::UsageLimit {
        kind: AgentKind::Claude,
        resets_at: Some(1_795_010_400),
        message: final_result(USAGE_LIMIT),
    };
    assert_eq!(failure(USAGE_LIMIT), Some(limit));
}

#[test]
fn a_limit_that_still_allows_keeps_no_reset_time() {
    let mut stream = ClaudeStream::new("C:\\work\\pr-1");
    let allowed = json!({"type": "rate_limit_event", "rate_limit_info": {"status": "allowed", "resets_at": 1_795_010_400_u64}});
    let assistant =
        json!({"type": "assistant", "error": "rate_limit", "message": {"id": "m1", "content": []}});
    let result =
        json!({"type": "result", "subtype": "success", "is_error": true, "result": "limit"});
    let events: Vec<AgentEvent> = [allowed, assistant, result]
        .iter()
        .flat_map(|line| stream.read(&line.to_string()).0)
        .collect();
    let limit = AgentError::UsageLimit {
        kind: AgentKind::Claude,
        resets_at: None,
        message: "limit".to_owned(),
    };
    assert_eq!(events.first(), Some(&AgentEvent::Failed(limit)));
}

#[test]
fn a_rejected_limit_in_camel_case_still_says_when_it_resets() {
    let rejected = |info: Value| {
        let event = json!({"type": "rate_limit_event", "rate_limit_info": info});
        let assistant = json!({"type": "assistant", "error": "rate_limit", "message": {"id": "m1", "content": []}});
        let result =
            json!({"type": "result", "subtype": "success", "is_error": true, "result": "limit"});
        failure(&format!("{event}\n{assistant}\n{result}"))
    };
    let limit = |resets_at: Option<u64>| AgentError::UsageLimit {
        kind: AgentKind::Claude,
        resets_at,
        message: "limit".to_owned(),
    };
    let camel = json!({"status": "rejected", "resetsAt": 1_795_010_400_u64});
    assert_eq!(rejected(camel), Some(limit(Some(1_795_010_400))));
    assert_eq!(rejected(json!({"status": "rejected"})), Some(limit(None)), "no reset time");
}

#[test]
fn only_the_last_assistant_message_names_the_failure() {
    let overloaded =
        json!({"type": "assistant", "error": "overloaded", "message": {"id": "m1", "content": []}});
    let answer = json!({"type": "assistant", "message": {"id": "m2", "content": [{"type": "text", "text": "Partly done."}]}});
    let result = json!({"type": "result", "subtype": "error_max_turns", "is_error": true});
    let turn = AgentError::Turn("error_max_turns".to_owned());
    assert_eq!(failure(&format!("{overloaded}\n{answer}\n{result}")), Some(turn));
}

#[test]
fn a_model_the_account_cannot_use_is_unavailable() {
    let unavailable = AgentError::ModelUnavailable {
        kind: AgentKind::Claude,
        message: final_result(MODEL_NOT_FOUND),
    };
    assert_eq!(failure(MODEL_NOT_FOUND), Some(unavailable));
}

#[test]
fn a_prompt_too_long_is_a_full_context() {
    let full = AgentError::ContextFull {
        kind: AgentKind::Claude,
        message: "Prompt is too long".to_owned(),
    };
    assert_eq!(failure(CONTEXT_FULL), Some(full));
}

#[test]
fn account_and_overload_errors_get_their_own_kind() {
    let ends_with = |error: &str| {
        let assistant =
            json!({"type": "assistant", "error": error, "message": {"id": "m1", "content": []}});
        let result =
            json!({"type": "result", "subtype": "success", "is_error": true, "result": "no"});
        failure(&format!("{assistant}\n{result}"))
    };
    let message = "no".to_owned();
    let kind = AgentKind::Claude;
    for error in ["billing_error", "account_on_hold", "oauth_org_not_allowed"] {
        let account = AgentError::Account { kind, message: message.clone() };
        assert_eq!(ends_with(error), Some(account), "{error}");
    }
    assert_eq!(ends_with("overloaded"), Some(AgentError::Overloaded { kind, message }));
    assert_eq!(ends_with("authentication_failed"), Some(AgentError::NotSignedIn(kind)));
}

#[test]
fn an_error_value_this_version_does_not_know_keeps_the_clis_words() {
    let turn = AgentError::Turn("API Error: 500 Internal server error".to_owned());
    assert_eq!(failure(UNKNOWN_ERROR), Some(turn));
}

#[test]
fn an_api_retry_says_which_attempt_and_the_turn_goes_on() {
    let mut stream = ClaudeStream::new("C:\\work\\pr-1");
    let events = read_all(&mut stream, API_RETRY);
    let retrying = AgentEvent::Retrying {
        attempt: Some(2),
        of: Some(10),
        delay_ms: Some(1200),
        reason: "overloaded".to_owned(),
    };
    assert_eq!(events.get(1), Some(&retrying));
    assert_eq!(answer(&events), "pong");
    assert!(!events.iter().any(|event| matches!(event, AgentEvent::Failed(_))));

    let bare = json!({"type": "system", "subtype": "api_retry", "attempt": "two"});
    let unknown =
        AgentEvent::Retrying { attempt: None, of: None, delay_ms: None, reason: String::new() };
    assert_eq!(stream.read(&bare.to_string()).0, [unknown], "what is missing stays unknown");
}

#[test]
fn tool_paths_show_inside_the_checkout_and_permission_requests_are_denied() {
    let mut stream = ClaudeStream::new("C:\\work\\pr-1");
    let call = json!({"type": "assistant", "parent_tool_use_id": null, "message": {"id": "m1", "content": [
        {"type": "tool_use", "name": "Read", "input": {"file_path": "C:\\work\\pr-1\\src\\lib.rs"}},
        {"type": "tool_use", "name": "Grep", "input": {"pattern": "fn main", "path": "C:\\work\\pr-1\\src"}},
    ]}});
    let steps = stream.read(&call.to_string()).0;
    let details: Vec<(&str, StepKind, &str)> = steps
        .iter()
        .filter_map(|event| match event {
            AgentEvent::Tool(step) => Some((step.tool.as_str(), step.kind, step.detail.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(
        details,
        [("Read", StepKind::Read, "src/lib.rs"), ("Grep", StepKind::Search, "fn main in src")]
    );

    let ask = json!({"type": "control_request", "request_id": "r7", "request": {"subtype": "can_use_tool", "tool_name": "Write"}});
    let replies = stream.read(&ask.to_string()).1;
    assert_eq!(replies[0]["response"]["request_id"], "r7");
    assert_eq!(replies[0]["response"]["response"]["behavior"], "deny");
}

#[test]
fn the_cli_lists_its_models_with_their_efforts_and_the_fastest_is_haiku_at_low() {
    let answer =
        INITIALIZE.lines().find_map(|line| serde_json::from_str::<Value>(line).ok()).unwrap();
    let models = models_from_initialize(&answer["response"]["response"]);
    let ids: Vec<&str> = models.iter().map(|model| model.id.as_str()).collect();
    assert_eq!(ids.get(..4), Some(&["opus", "fable", "sonnet", "haiku"][..]));
    assert!(!ids.contains(&"default"));
    let defaults: Vec<&str> =
        models.iter().filter(|model| model.is_default).map(|model| model.id.as_str()).collect();
    assert_eq!(defaults, ["opus"], "the entry the CLI's default resolves to");
    let pick = resolve_model(AgentKind::Claude, &ModelChoice::Fastest, &models);
    assert_eq!(pick, ModelPick { model: Some("haiku".to_owned()), effort: Some("low".to_owned()) });
}

#[test]
fn without_a_model_list_the_documented_aliases_stand_in() {
    let ids: Vec<String> =
        models_from_initialize(&json!({})).into_iter().map(|model| model.id).collect();
    assert_eq!(ids, ["haiku", "sonnet", "opus", "fable"]);
}

#[test]
fn the_session_runs_restricted_with_read_tools_and_the_brief_in_a_file() {
    let config = SessionConfig {
        cli: AgentCli {
            kind: AgentKind::Claude,
            program: PathBuf::from("claude"),
            version: String::new(),
        },
        pick: ModelPick { model: Some("haiku".to_owned()), effort: Some("low".to_owned()) },
        workdir: PathBuf::from("C:\\work\\pr-1"),
        brief: "brief".to_owned(),
        resume: Some(SESSION.to_owned()),
    };
    let args: Vec<String> = args(&config, Path::new("brief.md"))
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let pairs: Vec<(&str, &str)> =
        args.windows(2).map(|pair| (pair[0].as_str(), pair[1].as_str())).collect();
    for pair in [
        ("--model", "haiku"),
        ("--effort", "low"),
        ("--resume", SESSION),
        ("--tools", "Read,Grep,Glob,Bash"),
        ("--permission-mode", "dontAsk"),
        ("--append-system-prompt-file", "brief.md"),
        ("--input-format", "stream-json"),
        ("--output-format", "stream-json"),
    ] {
        assert!(pairs.contains(&pair), "{pair:?} in {args:?}");
    }
    for flag in
        ["-p", "--verbose", "--include-partial-messages", "--restricted", "--strict-mcp-config"]
    {
        assert!(args.iter().any(|arg| arg == flag), "{flag} in {args:?}");
    }
    let allowed = args.iter().position(|arg| arg == "--allowedTools").expect("--allowedTools");
    assert_eq!(
        args.get(allowed + 1..allowed + 1 + ALLOWED_COMMANDS.len()),
        Some(&ALLOWED_COMMANDS.map(str::to_owned)[..])
    );
}
