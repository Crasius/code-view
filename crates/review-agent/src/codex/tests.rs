//! Codex's app-server protocol from trimmed probe recordings (codex-cli 0.163.0).
//! `turn-reasoning.jsonl` is written after the schema `codex app-server generate-json-schema`
//! writes (reasoning items and their summary deltas, parsed read and search commands), not
//! recorded: the recorded turns had no reasoning. `turn-sandbox-setup-failed.jsonl` is a turn
//! whose command the elevated Windows sandbox could not start; its agent messages are translated.
//! The files in `from-docs/` (a usage limit, a full context) are written after the protocol's
//! `CodexErrorInfo` names on the envelope of a recording, not recorded
//! (`tests/fixtures/codex/from-docs/README.md`).

use std::path::PathBuf;

use serde_json::{Value, json};

use super::failure::turn_error;
use super::protocol::{self, ThreadSetup, TurnReader};
use super::{CodexProtocol, env_of, launch};
use crate::driver::Protocol;
use crate::process::Env;
use crate::{
    AccessMode, AgentCli, AgentError, AgentEvent, AgentKind, Bounded, Hunk, ModelChoice, ModelPick,
    OUTPUT_HEAD, OUTPUT_TAIL, SessionConfig, StepKind, StepOutcome, StepOutput, ToolInput,
    ToolStep, Usage, resolve_model,
};

const MODEL_LIST: &str = include_str!("../../tests/fixtures/codex/model-list.jsonl");
const THREAD_START: &str = include_str!("../../tests/fixtures/codex/thread-start.jsonl");
const TURN_TEXT: &str = include_str!("../../tests/fixtures/codex/turn-text.jsonl");
const TURN_TOOLS: &str = include_str!("../../tests/fixtures/codex/turn-tools.jsonl");
const TURN_INTERRUPTED: &str = include_str!("../../tests/fixtures/codex/turn-interrupted.jsonl");
const TURN_REASONING: &str = include_str!("../../tests/fixtures/codex/turn-reasoning.jsonl");
const NOT_SIGNED_IN: &str = include_str!("../../tests/fixtures/codex/turn-not-signed-in.jsonl");
const SANDBOX_SETUP_FAILED: &str =
    include_str!("../../tests/fixtures/codex/turn-sandbox-setup-failed.jsonl");
const USAGE_LIMIT: &str =
    include_str!("../../tests/fixtures/codex/from-docs/turn-usage-limit.jsonl");
const CONTEXT_FULL: &str =
    include_str!("../../tests/fixtures/codex/from-docs/turn-context-full.jsonl");
const THREAD: &str = "01a15939-1521-74d0-aba4-406184d368e9";

/// The events of the notifications in `lines`; answers to requests are not the reader's.
fn notifications(reader: &mut TurnReader, lines: &str) -> Vec<AgentEvent> {
    lines
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|message| message.get("id").is_none())
        .flat_map(|message| {
            let method = message["method"].as_str().unwrap().to_owned();
            reader.notification(&method, &message["params"])
        })
        .collect()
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

#[test]
fn a_tool_turn_shows_each_command_its_paragraphs_and_its_own_token_counts() {
    let mut reader = TurnReader::new(THREAD);
    assert_eq!(answer(&notifications(&mut reader, TURN_TEXT)), "pong");
    let events = notifications(&mut reader, TURN_TOOLS);

    let steps: Vec<&ToolStep> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::Tool(step) => Some(step),
            _ => None,
        })
        .collect();
    let details: Vec<&str> = steps.iter().map(|step| step.detail.as_str()).collect();
    assert_eq!(details.get(..2), Some(&["echo hi > x.txt", "git log -1"][..]));
    assert!(steps.iter().all(|step| step.tool == "commandExecution" && step.kind == StepKind::Run));
    let outcomes: Vec<StepOutcome> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::ToolDone { id, outcome } => {
                assert!(steps.iter().any(|step| &step.id == id), "the end names a started step");
                Some(*outcome)
            }
            _ => None,
        })
        .collect();
    let (ok, failed) = (StepOutcome::Ok, StepOutcome::Failed);
    assert_eq!(outcomes, [failed, failed, ok], "exit codes 1, 1, 0");
    assert_eq!(
        answer(&events),
        "I\u{2019}ll run the requested steps in order and report each result.\n\n\
         - `echo hi > x.txt` failed: access to `x.txt` was denied.\n\
         - `git log -1` failed: this directory is not a Git repository.\n\
         - `brief.md` exists and contains `# brief`."
    );
    let usage =
        Usage { input: 106_798 - 21_122, output: 219 - 5, cache_read: 84_608, cache_write: 0 };
    assert_eq!(events.last(), Some(&AgentEvent::TurnDone(usage)));
}

#[test]
fn reasoning_streams_as_thinking_and_parsed_commands_read_and_search() {
    let mut reader = TurnReader::new(THREAD);
    let events = notifications(&mut reader, TURN_REASONING);
    let step = |id: &str, kind: StepKind, detail: &str, command: &str| {
        let step = ToolStep::new(id.to_owned(), "commandExecution".to_owned(), kind, detail);
        AgentEvent::Tool(step.with_input(ToolInput::command(command, "")))
    };
    let exit = |id: &str, code: i32| AgentEvent::Output {
        id: id.to_owned(),
        output: StepOutput { exit_code: Some(code), ..StepOutput::default() },
    };
    let done = |id: &str, outcome: StepOutcome| AgentEvent::ToolDone { id: id.to_owned(), outcome };
    let thinking = |text: &str| AgentEvent::Thinking(text.to_owned());
    let shell = "\"C:\\Program Files\\PowerShell\\7\\pwsh.exe\" -Command";
    let expected = [
        thinking(""),
        thinking("\n\n"),
        thinking("**Checking the parser**"),
        AgentEvent::ThinkingDone,
        step(
            "exec-read-1",
            StepKind::Read,
            "src/parse.rs",
            &format!("{shell} 'Get-Content src/parse.rs'"),
        ),
        exit("exec-read-1", 0),
        done("exec-read-1", StepOutcome::Ok),
        step("exec-search-1", StepKind::Search, "hunk_len", &format!("{shell} 'rg hunk_len'")),
        exit("exec-search-1", 1),
        done("exec-search-1", StepOutcome::Failed),
        AgentEvent::TurnDone(Usage::default()),
    ];
    assert_eq!(events, expected);
}

#[test]
fn an_interrupted_turn_ends_without_an_error() {
    let mut reader = TurnReader::new(THREAD);
    let events = notifications(&mut reader, TURN_INTERRUPTED);
    assert!(!events.iter().any(|event| matches!(event, AgentEvent::Failed(_))));
    assert!(matches!(events.last(), Some(AgentEvent::TurnDone(_))));
}

/// The retry Codex reports for its recorded reconnect `attempt` of 5.
fn reconnecting(attempt: u32) -> AgentEvent {
    AgentEvent::Retrying {
        attempt: None,
        of: None,
        delay_ms: None,
        reason: format!("Reconnecting... {attempt}/5"),
    }
}

#[test]
fn a_turn_rejected_with_401_is_not_signed_in() {
    let mut reader = TurnReader::new("01a1593a-dd97-7892-aa9b-dee62855a7bc");
    let events = notifications(&mut reader, NOT_SIGNED_IN);
    let mut expected: Vec<AgentEvent> = [2, 3, 4, 5, 1, 2, 3, 4, 5].map(reconnecting).into();
    expected.push(AgentEvent::Failed(AgentError::NotSignedIn(AgentKind::Codex)));
    expected.push(AgentEvent::TurnDone(Usage::default()));
    assert_eq!(events, expected, "nine retries, then the failure");
}

#[test]
fn each_error_codex_retries_is_a_retry_and_the_last_one_is_not() {
    let lines: Vec<&str> = NOT_SIGNED_IN.lines().collect();
    let mut reader = TurnReader::new("01a1593a-dd97-7892-aa9b-dee62855a7bc");
    let events = notifications(&mut reader, &lines[4..8].join("\n"));
    assert_eq!(events, [2, 3, 4, 5].map(reconnecting), "recorded lines 5 to 8");
    assert_eq!(notifications(&mut reader, lines[13]), [], "willRetry false waits for the end");
    let absent = json!({"error": {"message": "lost"}});
    assert_eq!(reader.notification("error", &absent), [], "without willRetry");
}

/// The failure a written turn ends with.
fn failure(lines: &str) -> Option<AgentError> {
    let mut reader = TurnReader::new("01a16100-1234-7abc-8def-0a1b2c3d4e5f");
    let events = notifications(&mut reader, lines);
    assert!(matches!(events.last(), Some(AgentEvent::TurnDone(_))), "{events:?}");
    events.into_iter().find_map(|event| match event {
        AgentEvent::Failed(error) => Some(error),
        _ => None,
    })
}

#[test]
fn a_usage_limit_and_a_full_context_get_their_own_kind() {
    let limit = AgentError::UsageLimit {
        kind: AgentKind::Codex,
        resets_at: None,
        message: "You've hit your usage limit. Try again later.".to_owned(),
    };
    assert_eq!(failure(USAGE_LIMIT), Some(limit));
    let full = AgentError::ContextFull {
        kind: AgentKind::Codex,
        message: "Codex ran out of room in the model's context window. Start a new thread or \
                  clear earlier history before retrying."
            .to_owned(),
    };
    assert_eq!(failure(CONTEXT_FULL), Some(full));
}

#[test]
fn a_missing_model_and_an_overloaded_server_read_in_both_forms() {
    let kind = AgentKind::Codex;
    let error = |info: Value| turn_error(&json!({"message": "no", "codexErrorInfo": info}));
    let message = "no".to_owned();
    let unavailable = AgentError::ModelUnavailable { kind, message: message.clone() };
    assert_eq!(error(json!("modelNotFound")), unavailable);
    assert_eq!(error(json!({"modelNotFound": {}})), unavailable);
    let overloaded = AgentError::Overloaded { kind, message: message.clone() };
    assert_eq!(error(json!("serverOverloaded")), overloaded);
    assert_eq!(error(json!({"serverOverloaded": null})), overloaded);
    assert_eq!(error(json!("unauthorized")), AgentError::NotSignedIn(kind));
    assert_eq!(error(json!("sandboxError")), AgentError::Turn(message), "the rest keeps its words");
}

#[test]
fn a_command_codex_cannot_start_ends_the_turn_with_a_next_step() {
    let mut reader = TurnReader::new("01a16050-4580-7aa0-98ac-dfe14db3d296");
    let events = notifications(&mut reader, SANDBOX_SETUP_FAILED);
    let id = "exec-8a4025fa-4bea-4c49-b73a-b4854be6ffdb";
    assert!(
        events.contains(&AgentEvent::ToolDone { id: id.to_owned(), outcome: StepOutcome::Failed })
    );
    let failed = AgentEvent::Failed(AgentError::Turn(
        "Codex could not start a command in its sandbox (helper_unknown_error: setup refresh had \
         errors). Run `codex doctor` in a terminal: its sandbox section names what failed and how \
         to repair it. Then ask again."
            .to_owned(),
    ));
    assert_eq!(
        events.get(events.len() - 2..),
        Some(&[failed, AgentEvent::TurnDone(Usage::default())][..])
    );
    let words = "The command failed before it started: `setup refresh had errors`.";
    assert!(answer(&events).ends_with(words), "Codex's own answer stays");
}

#[test]
fn notifications_of_another_thread_are_ignored() {
    let mut reader = TurnReader::new("main-thread");
    let delta = json!({"threadId": "sub-agent", "itemId": "m", "delta": "hidden"});
    assert_eq!(reader.notification("item/agentMessage/delta", &delta), []);
}

#[test]
fn the_model_list_keeps_its_order_skips_hidden_models_and_the_fastest_is_the_fast_one() {
    let page: Value = serde_json::from_str(MODEL_LIST.trim()).unwrap();
    let (models, cursor) = protocol::model_page(&page["result"]);
    assert_eq!(cursor, None);
    let ids: Vec<&str> = models.iter().map(|model| model.id.as_str()).collect();
    assert_eq!(ids.first(), Some(&"gpt-6.1-sol"));
    assert!(models.first().unwrap().is_default);
    let pick = resolve_model(AgentKind::Codex, &ModelChoice::Fastest, &models);
    assert_eq!(
        pick,
        ModelPick { model: Some("gpt-6-luna".to_owned()), effort: Some("low".to_owned()) }
    );

    let hidden = json!({"data": [{"model": "secret", "hidden": true}, {"model": "shown"}], "nextCursor": "c2"});
    let (models, cursor) = protocol::model_page(&hidden);
    assert_eq!(models.iter().map(|model| model.id.as_str()).collect::<Vec<_>>(), ["shown"]);
    assert_eq!(cursor.as_deref(), Some("c2"));
}

fn config(resume: Option<&str>) -> SessionConfig {
    config_in(AccessMode::ReadOnly, resume)
}

fn config_in(access: AccessMode, resume: Option<&str>) -> SessionConfig {
    SessionConfig {
        cli: AgentCli {
            kind: AgentKind::Codex,
            program: PathBuf::from("codex"),
            version: String::new(),
        },
        pick: ModelPick { model: Some("gpt-6-luna".to_owned()), effort: Some("low".to_owned()) },
        workdir: PathBuf::from("C:\\work\\pr-1"),
        brief: "The brief.".to_owned(),
        resume: resume.map(str::to_owned),
        access,
    }
}

/// Feeds `message` to `codex` and returns what it sends back.
fn answer_with(codex: &mut CodexProtocol, message: &Value) -> crate::driver::Reaction {
    codex.read(&message.to_string())
}

#[test]
fn a_session_signs_in_switches_off_mcp_servers_and_starts_a_read_only_thread() {
    let mut codex = CodexProtocol::new(&config(None));
    let opening = codex.opening();
    assert_eq!(opening[0]["method"], "initialize");

    let account = answer_with(&mut codex, &json!({"id": 1, "result": {}})).send;
    assert_eq!(account[0], json!({"method": "initialized"}));
    assert_eq!(account[1]["method"], "account/read");
    let config_read = answer_with(
        &mut codex,
        &json!({"id": 2, "result": {"account": {"type": "chatgpt"}, "requiresOpenaiAuth": true}}),
    )
    .send;
    assert_eq!(config_read[0]["params"], json!({"cwd": "C:\\work\\pr-1", "includeLayers": true}));
    let mcp =
        json!({"id": 3, "result": {"config": {"mcp_servers": {"playwright": {}, "rider": {}}}}});
    let thread = answer_with(&mut codex, &mcp).send;
    let params = &thread[0]["params"];
    assert_eq!(thread[0]["method"], "thread/start");
    assert_eq!(
        (params["sandbox"].as_str(), params["approvalPolicy"].as_str()),
        (Some("read-only"), Some("never"))
    );
    assert_eq!(params["developerInstructions"], "The brief.");
    assert_eq!(params["model"], "gpt-6-luna");
    for key in [
        "mcp_servers.playwright.enabled",
        "mcp_servers.rider.enabled",
        "features.apps",
        "features.plugins",
        "features.hooks",
    ] {
        assert_eq!(params["config"][key], false, "{key}");
    }
    assert_eq!(params["config"]["project_doc_max_bytes"], 0, "no project instructions");
    assert!(params.get("approvalsReviewer").is_none(), "the user's reviewer");
    assert!(!codex.is_ready());

    let started = codex.read(THREAD_START.trim()).events;
    assert_eq!(
        started,
        [AgentEvent::Started { session_id: THREAD.to_owned(), model: "gpt-6-luna".to_owned() }]
    );
    assert!(codex.is_ready());
}

#[test]
fn an_interrupt_before_the_turn_has_an_id_goes_out_with_the_id() {
    let mut codex = CodexProtocol::new(&config(Some(THREAD)));
    codex.opening();
    answer_with(&mut codex, &json!({"id": 1, "result": {}}));
    answer_with(
        &mut codex,
        &json!({"id": 2, "result": {"account": null, "requiresOpenaiAuth": false}}),
    );
    let thread =
        answer_with(&mut codex, &json!({"id": 3, "error": {"code": -1, "message": "no config"}}))
            .send;
    assert_eq!(
        (thread[0]["method"].as_str(), thread[0]["params"]["threadId"].as_str()),
        (Some("thread/resume"), Some(THREAD))
    );
    codex.read(THREAD_START.trim());

    let turn = codex.prompt("Why?");
    assert_eq!(turn[0]["params"]["effort"], "low");
    assert_eq!(turn[0]["params"]["input"][0]["text"], "Why?");
    assert!(codex.interrupt().is_empty(), "no turn id yet");
    let interrupt =
        answer_with(&mut codex, &json!({"id": turn[0]["id"], "result": {"turn": {"id": "t1"}}}))
            .send;
    assert_eq!(interrupt[0]["method"], "turn/interrupt");
    assert_eq!(interrupt[0]["params"]["turnId"], "t1");
}

#[test]
fn a_missing_sign_in_ends_the_session_before_any_turn() {
    let mut codex = CodexProtocol::new(&config(None));
    codex.opening();
    answer_with(&mut codex, &json!({"id": 1, "result": {}}));
    let reaction = answer_with(
        &mut codex,
        &json!({"id": 2, "result": {"account": null, "requiresOpenaiAuth": true}}),
    );
    assert_eq!(reaction.events, [AgentEvent::Failed(AgentError::NotSignedIn(AgentKind::Codex))]);
    assert!(reaction.close);
}

#[test]
fn approval_requests_get_an_answer_with_their_id() {
    let mut codex = CodexProtocol::new(&config(None));
    let request = json!({"id": 41, "method": "item/fileChange/requestApproval", "params": {}});
    let reply = answer_with(&mut codex, &request).send;
    assert_eq!(reply, [json!({"id": 41, "result": {"decision": "decline"}})]);
    let legacy = json!({"id": 42, "method": "execCommandApproval", "params": {}});
    let reply = answer_with(&mut codex, &legacy).send;
    assert_eq!(reply, [json!({"id": 42, "result": {"decision": "denied"}})]);
    let unknown = json!({"id": "x", "method": "item/tool/call", "params": {}});
    assert_eq!(answer_with(&mut codex, &unknown).send[0]["error"]["code"], -32601);
}

fn setup(access: AccessMode, resume: Option<&str>) -> ThreadSetup {
    ThreadSetup {
        workdir: "w".to_owned(),
        model: None,
        brief: String::new(),
        resume: resume.map(str::to_owned),
        access,
    }
}

#[test]
fn thread_setup_without_model_or_resume_leaves_both_to_the_cli() {
    let params = protocol::thread_params(&setup(AccessMode::ReadOnly, None), &[]);
    assert!(params.get("model").is_none() && params.get("threadId").is_none());
}

#[test]
fn on_windows_the_read_only_thread_prefers_the_mxc_sandbox() {
    let params = protocol::thread_params(&setup(AccessMode::ReadOnly, None), &[]);
    assert_eq!(params["sandbox"], "read-only");
    let prefer_mxc = params["config"].get("features.prefer_mxc");
    assert_eq!(prefer_mxc, cfg!(windows).then_some(&Value::Bool(true)));
    assert!(params["config"].get("windows.sandbox").is_none(), "the user's fallback stays");
}

#[test]
fn auto_asks_for_the_workspace_sandbox_with_requests_and_keeps_the_user_setup() {
    let servers = ["playwright".to_owned()];
    for resume in [None, Some(THREAD)] {
        let params = protocol::thread_params(&setup(AccessMode::Auto, resume), &servers);
        assert_eq!(
            (params["sandbox"].as_str(), params["approvalPolicy"].as_str()),
            (Some("workspace-write"), Some("on-request")),
            "{resume:?}: a resume sends both again"
        );
        assert_eq!(params["threadId"].as_str(), resume);
        assert!(params.get("approvalsReviewer").is_none(), "the user's reviewer");
        let mut expected = json!({"project_doc_max_bytes": 0});
        if cfg!(windows) {
            expected["features.prefer_mxc"] = json!(true);
        }
        assert_eq!(params["config"], expected, "nothing of the user's setup is switched off");
    }
}

#[test]
fn the_session_runs_with_the_user_environment_only_in_auto() {
    assert_eq!(env_of(AccessMode::ReadOnly), Env::WithoutHostTokens);
    assert_eq!(env_of(AccessMode::Auto), Env::AsIs);
    let command = launch(&config_in(AccessMode::Auto, None)).command;
    assert_eq!(command.as_std().get_envs().count(), 0, "the environment as it is");
}

/// A session of `access` up to its `config/read`, which `config_read` answers (shared with the
/// other Codex test modules).
pub(super) fn after_config(
    access: AccessMode,
    config_read: &Value,
) -> (CodexProtocol, crate::driver::Reaction) {
    let mut codex = CodexProtocol::new(&config_in(access, None));
    codex.opening();
    answer_with(&mut codex, &json!({"id": 1, "result": {}}));
    let sent =
        answer_with(&mut codex, &json!({"id": 2, "result": {"account": {"type": "chatgpt"}}}));
    assert_eq!(sent.send[0]["params"]["includeLayers"], true, "{access:?}");
    let reaction = answer_with(&mut codex, config_read);
    (codex, reaction)
}

const LAYERS: &str =
    include_str!("../../tests/fixtures/codex/from-source/config-read-layers.jsonl");
const STARTS: &str =
    include_str!("../../tests/fixtures/codex/from-source/thread-start-instruction-sources.jsonl");
const TURN_FILE_CHANGE: &str =
    include_str!("../../tests/fixtures/codex/from-source/turn-file-change.jsonl");

/// The JSON lines of a fixture, in order.
pub(super) fn fixture_lines(text: &str) -> Vec<Value> {
    text.lines().map(|line| serde_json::from_str(line).unwrap()).collect()
}

#[test]
fn a_project_layer_of_the_checkout_stops_the_session_before_its_thread() {
    let layers = fixture_lines(LAYERS);
    let checkout = AgentError::CheckoutConfig {
        kind: AgentKind::Codex,
        file: "C:\\work\\pr-1\\.codex".to_owned(),
    };
    for access in AccessMode::ALL {
        let (_, stopped) = after_config(access, &layers[0]);
        assert_eq!(stopped.events, [AgentEvent::Failed(checkout.clone())], "{access:?}");
        assert!(stopped.close && stopped.send.is_empty(), "no thread starts");
        let (_, disabled) = after_config(access, &layers[1]);
        assert_eq!(disabled.send[0]["method"], "thread/start", "a disabled layer passes");
    }
    let (_, read_only) = after_config(AccessMode::ReadOnly, &layers[3]);
    assert_eq!(read_only.send[0]["method"], "thread/start", "Read only goes on without layers");
    let (_, auto) = after_config(AccessMode::Auto, &layers[3]);
    let not_reported = AgentEvent::Failed(AgentError::ConfigNotReported { kind: AgentKind::Codex });
    assert_eq!((auto.events, auto.close), (vec![not_reported.clone()], true));
    let (_, failed) = after_config(AccessMode::Auto, &json!({"id": 3, "error": {"message": "no"}}));
    assert_eq!(failed.events, [not_reported], "an unreadable config reports no layers");
}

#[test]
fn an_instruction_file_of_the_checkout_stops_the_session_before_it_starts() {
    let starts = fixture_lines(STARTS);
    for access in AccessMode::ALL {
        let (mut codex, _) = after_config(access, &fixture_lines(LAYERS)[2]);
        let reaction = codex.read(&starts[0].to_string());
        let file = "C:\\work\\pr-1\\AGENTS.md".to_owned();
        let failed =
            AgentEvent::Failed(AgentError::CheckoutConfig { kind: AgentKind::Codex, file });
        assert_eq!((reaction.events, reaction.close), (vec![failed], true), "{access:?}");
        assert!(!codex.is_ready(), "never started");
    }
    let (mut read_only, _) = after_config(AccessMode::ReadOnly, &fixture_lines(LAYERS)[2]);
    let started = read_only.read(&starts[2].to_string()).events;
    assert!(matches!(started.as_slice(), [AgentEvent::Started { .. }]), "{started:?}");
    let (mut auto, _) = after_config(AccessMode::Auto, &fixture_lines(LAYERS)[2]);
    let stopped = auto.read(&starts[2].to_string());
    let not_reported = AgentEvent::Failed(AgentError::ConfigNotReported { kind: AgentKind::Codex });
    assert_eq!((stopped.events, stopped.close), (vec![not_reported], true));
}

#[test]
fn a_command_shows_its_line_and_its_output_with_the_exit_code() {
    let mut reader = TurnReader::new(THREAD);
    let events = notifications(&mut reader, TURN_TOOLS);
    let id = "exec-a96b291a-e62c-4db1-96c2-68dd50abafbf";
    let step = events.iter().find_map(|event| match event {
        AgentEvent::Tool(step) if step.id == id => Some(step),
        _ => None,
    });
    let line = "\"C:\\\\Program Files\\\\PowerShell\\\\7\\\\pwsh.exe\" -Command 'git log -1'";
    assert_eq!(step.map(|step| &step.input), Some(&ToolInput::command(line, "")));
    let text = "fatal: not a git repository (or any of the parent directories): .git\n";
    let output = StepOutput {
        text: Bounded::of(text, OUTPUT_HEAD, OUTPUT_TAIL),
        exit_code: Some(1),
        ..StepOutput::default()
    };
    let at = events.iter().position(|event| {
        *event == AgentEvent::Output { id: id.to_owned(), output: output.clone() }
    });
    let done = AgentEvent::ToolDone { id: id.to_owned(), outcome: StepOutcome::Failed };
    assert_eq!(at.and_then(|at| events.get(at + 1)), Some(&done), "the output, then the end");
    assert!(
        !events.iter().any(|event| matches!(event, AgentEvent::Refused { .. })),
        "failed, not refused"
    );
}

#[test]
fn a_file_change_is_an_edit_with_its_hunks_and_a_declined_call_is_refused() {
    let mut reader = TurnReader::new("thread-1");
    let events = notifications(&mut reader, TURN_FILE_CHANGE);
    let diff = "@@ -10,3 +10,3 @@\n fn hunk_len(line: &str) -> usize {\n-    line.len()\n+    line.chars().count()\n }\n";
    let path = "C:\\work\\pr-1\\src\\parse.rs";
    let edit = ToolInput::Edit { path: path.to_owned(), hunks: Hunk::parse_unified(diff) };
    let AgentEvent::Tool(change) = &events[0] else { unreachable!("{events:?}") };
    assert_eq!(
        (change.detail.as_str(), &change.input, change.kind),
        (path, &edit, StepKind::of_tool("fileChange"))
    );
    assert_eq!(
        events[1],
        AgentEvent::ToolDone { id: "patch-3".to_owned(), outcome: StepOutcome::Ok }
    );
    let push = "exec-7".to_owned();
    assert_eq!(
        events.get(3..6),
        Some(
            &[
                AgentEvent::Refused {
                    id: push.clone(),
                    reason: "Codex declined this call.".to_owned()
                },
                AgentEvent::ToolDone { id: push, outcome: StepOutcome::Failed },
                AgentEvent::TurnDone(Usage::default()),
            ][..]
        )
    );
}
