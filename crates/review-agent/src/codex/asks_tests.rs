//! Codex's requests in an Auto session, replayed from the source-derived fixtures
//! (`tests/fixtures/codex/from-source/README.md`): each request becomes its card, each answer is
//! the result its response type takes with the request's own id, and what this version cannot
//! answer is shown, not declined unseen. Read only answers as before and shows nothing.

use serde_json::{Value, json};

use crate::codex::CodexProtocol;
use crate::codex::tests::{after_config, fixture_lines as lines};
use crate::driver::Protocol;
use crate::{AccessMode, AgentEvent, Ask, AskAnswer, AskKind, AskOption, AskQuestion, Hunk};

const COMMANDS: &str =
    include_str!("../../tests/fixtures/codex/from-source/approval-command.jsonl");
const FILES: &str = include_str!("../../tests/fixtures/codex/from-source/approval-file.jsonl");
const USER_INPUT: &str = include_str!("../../tests/fixtures/codex/from-source/user-input.jsonl");
const PERMISSIONS: &str = include_str!("../../tests/fixtures/codex/from-source/permissions.jsonl");
const ELICITATION: &str = include_str!("../../tests/fixtures/codex/from-source/elicitation.jsonl");
const RESOLVED: &str = include_str!("../../tests/fixtures/codex/from-source/resolved.jsonl");
const UNKNOWN: &str = include_str!("../../tests/fixtures/codex/from-source/unknown-request.jsonl");
const STARTS: &str =
    include_str!("../../tests/fixtures/codex/from-source/thread-start-instruction-sources.jsonl");

/// A session of `access` set up up to the thread's answer `thread`, and the events it gave.
fn session_with(access: AccessMode, thread: &Value) -> (CodexProtocol, Vec<AgentEvent>) {
    let user = json!({"name": {"type": "user", "file": "C:\\home\\.codex\\config.toml"}});
    let layers = json!({"id": 3, "result": {"layers": [user]}});
    let (mut codex, thread_start) = after_config(access, &layers);
    assert_eq!(thread_start.send.first().map(|line| &line["method"]), Some(&json!("thread/start")));
    let mut thread = thread.clone();
    thread["id"] = json!(4);
    let events = codex.read(&thread.to_string()).events;
    (codex, events)
}

/// A started session of `access`, its thread in Auto's sandbox and approval policy.
fn session(access: AccessMode) -> CodexProtocol {
    let started = lines(STARTS).into_iter().nth(1).unwrap();
    let (codex, events) = session_with(access, &started);
    assert!(matches!(events.as_slice(), [AgentEvent::Started { .. }]), "{events:?}");
    codex
}

/// Feeds every line of `fixture` and returns the cards it gave.
fn asks(codex: &mut CodexProtocol, fixture: &str) -> Vec<Ask> {
    let events = fixture.lines().flat_map(|line| codex.read(line).events);
    events
        .filter_map(|event| match event {
            AgentEvent::Asks(ask) => Some(ask),
            _ => None,
        })
        .collect()
}

fn command(line: &str, reason: &str, is_input: bool) -> AskKind {
    AskKind::Command {
        line: line.to_owned(),
        purpose: String::new(),
        reason: reason.to_owned(),
        is_input,
    }
}

/// The one line that answers the request `id` with `result`.
fn result(id: Value, result: Value) -> Vec<Value> {
    let line = [("id".to_owned(), id), ("result".to_owned(), result)];
    vec![Value::Object(line.into_iter().collect())]
}

#[test]
fn each_command_approval_is_a_card_and_its_answer_carries_the_request_id() {
    let mut codex = session(AccessMode::Auto);
    let asks = asks(&mut codex, COMMANDS);
    let shapes: Vec<(&str, Option<&str>, &AskKind, bool)> = asks
        .iter()
        .map(|ask| (ask.id.as_str(), ask.step.as_deref(), &ask.kind, ask.can_allow_for_session))
        .collect();
    let tests = command("cargo test -p parser", "Run the tests outside the sandbox.", false);
    let fetch = command("cargo fetch", "Fetch the crate index.", false);
    let (input, add, commit) = (
        command("y", "", true),
        command("git add src/lib.rs", "", false),
        command("git commit -m fix", "", false),
    );
    assert_eq!(
        shapes,
        [
            ("10", Some("exec-1"), &tests, true),
            ("req-11", Some("exec-2"), &fetch, false),
            ("12", Some("exec-3"), &input, true),
            ("13", Some("exec-4"), &add, true),
            ("14", Some("exec-4"), &commit, true),
        ],
        "listed, not listed, no list; two approvals for one item are two cards"
    );
    assert!(
        asks.iter().all(|ask| ask.can_allow && !ask.takes_reason && ask.tool == "commandExecution")
    );
    assert_eq!(codex.open_asks(), 5);

    assert_eq!(
        codex.answer_ask("10", &AskAnswer::Allow),
        result(json!(10), json!({"decision": "accept"}))
    );
    let denied = codex.answer_ask("req-11", &AskAnswer::Deny("Not now.".to_owned()));
    assert_eq!(
        denied,
        result(json!("req-11"), json!({"decision": "decline"})),
        "a string id as sent"
    );
    let session_wide = codex.answer_ask("14", &AskAnswer::AllowForSession);
    assert_eq!(session_wide, result(json!(14), json!({"decision": "acceptForSession"})));
    assert_eq!(codex.answer_ask("10", &AskAnswer::Allow), [] as [Value; 0], "answered once");
    assert_eq!(codex.answer_ask("exec-4", &AskAnswer::Allow), [] as [Value; 0], "not an item id");
    assert_eq!(codex.take_open_asks(), ["12", "13"]);
}

#[test]
fn a_file_approval_shows_the_started_items_change() {
    let mut codex = session(AccessMode::Auto);
    let asks = asks(&mut codex, FILES);
    let diff = "@@ -1,2 +1,2 @@\n fn a() {}\n-fn b() {}\n+fn b() -> u8 { 1 }\n";
    let one = AskKind::File {
        path: "C:\\work\\pr-1\\src\\lib.rs".to_owned(),
        is_new: false,
        hunks: Hunk::parse_unified(diff),
    };
    let several = AskKind::Other {
        title: "file changes".to_owned(),
        detail: "C:\\work\\pr-1\\NOTES.md\nC:\\work\\pr-1\\src\\old.rs".to_owned(),
    };
    let kinds: Vec<&AskKind> = asks.iter().map(|ask| &ask.kind).collect();
    assert_eq!(kinds, [&one, &several]);
    assert!(asks.iter().all(|ask| ask.can_allow_for_session && ask.tool == "fileChange"));
    let accepted = codex.answer_ask("20", &AskAnswer::Allow);
    assert_eq!(accepted, result(json!(20), json!({"decision": "accept"})));

    let unknown = json!({"id": 22, "method": "item/fileChange/requestApproval", "params": {"itemId": "patch-9"}});
    let ask = asks_of(&mut codex, &unknown);
    assert!(
        matches!(&ask.kind, AskKind::Other { title, .. } if title == "file changes"),
        "{ask:?}"
    );
}

fn asks_of(codex: &mut CodexProtocol, message: &Value) -> Ask {
    let events = codex.read(&message.to_string()).events;
    let [AgentEvent::Asks(ask)] = events.as_slice() else { unreachable!("{events:?}") };
    ask.clone()
}

#[test]
fn a_question_takes_the_picked_labels_per_question_id() {
    let mut codex = session(AccessMode::Auto);
    let asks = asks(&mut codex, USER_INPUT);
    let option = |label: &str, description: &str| AskOption {
        label: label.to_owned(),
        description: description.to_owned(),
    };
    let questions = vec![
        AskQuestion {
            id: "scope".to_owned(),
            header: "Scope".to_owned(),
            text: "Which files should I check?".to_owned(),
            options: vec![
                option("All", "Every file of the pull request"),
                option("Changed", "Only the changed files"),
            ],
            is_multi: false,
        },
        AskQuestion {
            id: "note".to_owned(),
            header: "Note".to_owned(),
            text: "Anything else?".to_owned(),
            options: Vec::new(),
            is_multi: false,
        },
    ];
    assert_eq!(
        asks.iter().map(|ask| &ask.kind).collect::<Vec<_>>(),
        [&AskKind::Question { questions }]
    );
    let picked = AskAnswer::Answers(vec![
        ("scope".to_owned(), vec!["Changed".to_owned()]),
        ("note".to_owned(), vec!["Only the parser.".to_owned()]),
    ]);
    let answers = json!({"answers": {"scope": {"answers": ["Changed"]}, "note": {"answers": ["Only the parser."]}}});
    assert_eq!(codex.answer_ask("30", &picked), result(json!(30), answers));

    let mut skipped = session(AccessMode::Auto);
    asks_of(&mut skipped, &lines(USER_INPUT)[0]);
    let empty = skipped.answer_ask("30", &AskAnswer::Deny(String::new()));
    assert_eq!(empty, result(json!(30), json!({"answers": {}})), "a skipped question");
}

#[test]
fn more_permissions_grant_the_requested_profile_for_the_turn() {
    let request = &lines(PERMISSIONS)[0];
    let mut codex = session(AccessMode::Auto);
    let ask = asks_of(&mut codex, request);
    let requested = json!({"network": {"enabled": true}});
    let detail = serde_json::to_string_pretty(&requested).unwrap();
    assert_eq!(ask.kind, AskKind::Other { title: "more permissions".to_owned(), detail });
    assert!(ask.can_allow && !ask.can_allow_for_session);
    let granted = codex.answer_ask("40", &AskAnswer::Allow);
    assert_eq!(granted, result(json!(40), json!({"permissions": requested, "scope": "turn"})));

    let mut refused = session(AccessMode::Auto);
    asks_of(&mut refused, request);
    let none = refused.answer_ask("40", &AskAnswer::Deny(String::new()));
    assert_eq!(none, result(json!(40), json!({"permissions": {}})));
}

#[test]
fn an_mcp_form_can_only_be_declined() {
    let mut codex = session(AccessMode::Auto);
    let ask = asks_of(&mut codex, &lines(ELICITATION)[0]);
    assert!(!ask.can_allow, "{ask:?}");
    assert_eq!(ask.title("Codex"), "Codex asks: input for the MCP server tracker");
    let declined = codex.answer_ask("50", &AskAnswer::Allow);
    assert_eq!(declined, result(json!(50), json!({"action": "decline"})));
}

#[test]
fn a_resolved_request_ends_its_card() {
    let mut codex = session(AccessMode::Auto);
    let events: Vec<AgentEvent> =
        RESOLVED.lines().flat_map(|line| codex.read(line).events).collect();
    assert!(
        matches!(events.as_slice(), [AgentEvent::Asks(_), AgentEvent::AskEnded { id }] if id == "60")
    );
    assert_eq!(codex.open_asks(), 0);
    let again = codex.read(RESOLVED.lines().nth(1).unwrap()).events;
    assert_eq!(again, [], "an id no longer open");
}

#[test]
fn a_stop_cancels_open_approvals_and_refuses_the_rest_before_the_interrupt() {
    let mut codex = session(AccessMode::Auto);
    let turn = codex.prompt("Fix it.");
    codex.read(&json!({"id": turn[0]["id"], "result": {"turn": {"id": "turn-1"}}}).to_string());
    asks_of(&mut codex, &lines(COMMANDS)[0]);
    asks_of(&mut codex, &lines(USER_INPUT)[0]);
    let sent = codex.interrupt();
    assert_eq!(
        sent.get(..2),
        Some(
            &[
                json!({"id": 10, "result": {"decision": "cancel"}}),
                json!({"id": 30, "result": {"answers": {}}}),
            ][..]
        )
    );
    assert_eq!(sent.get(2).map(|line| &line["method"]), Some(&json!("turn/interrupt")));
    assert_eq!(sent.len(), 3);
    assert_eq!(codex.open_asks(), 0);
}

#[test]
fn a_request_code_view_cannot_answer_keeps_its_error_and_is_shown_in_auto() {
    let request = &lines(UNKNOWN)[0];
    let mut auto = session(AccessMode::Auto);
    let reaction = auto.read(&request.to_string());
    assert_eq!(reaction.send.len(), 1);
    assert_eq!(
        (&reaction.send[0]["id"], &reaction.send[0]["error"]["code"]),
        (&json!(70), &json!(-32601))
    );
    let detail = serde_json::to_string_pretty(request).unwrap();
    let notice = AgentEvent::Notice {
        id: "70".to_owned(),
        text: "Codex asked item/tool/call; Code View cannot answer it.".to_owned(),
        detail,
    };
    assert_eq!(reaction.events, [notice]);

    let mut read_only = session(AccessMode::ReadOnly);
    let reaction = read_only.read(&request.to_string());
    assert_eq!(reaction.events, [], "Read only shows nothing");
    assert_eq!(reaction.send[0]["error"]["code"], -32601);
}

#[test]
fn read_only_declines_every_request_at_once_as_before() {
    let mut codex = session(AccessMode::ReadOnly);
    let requests = [COMMANDS, FILES, USER_INPUT, PERMISSIONS, ELICITATION].map(lines).concat();
    for request in requests.iter().filter(|line| line.get("id").is_some()) {
        let reaction = codex.read(&request.to_string());
        let method = request["method"].as_str().unwrap();
        let expected = super::super::protocol::decline(method).unwrap();
        assert_eq!(reaction.send, result(request["id"].clone(), expected), "{method}");
        assert_eq!(reaction.events, [], "{method}");
    }
    assert_eq!(codex.open_asks(), 0);
}

#[test]
fn an_auto_thread_that_runs_with_other_settings_says_so_once() {
    let mut thread = lines(STARTS)[1].clone();
    thread["result"]["sandbox"] = json!({"type": "readOnly", "networkAccess": false});
    thread["result"]["approvalPolicy"] = json!("never");
    let (_, events) = session_with(AccessMode::Auto, &thread);
    let [AgentEvent::Started { .. }, AgentEvent::Notice { id, text, .. }] = events.as_slice()
    else {
        unreachable!("{events:?}")
    };
    assert_eq!(
        (id.as_str(), text.as_str()),
        ("access-mode", "Codex runs with a read-only sandbox and no approvals instead of Auto.")
    );
    let (_, read_only) = session_with(AccessMode::ReadOnly, &thread);
    assert!(matches!(read_only.as_slice(), [AgentEvent::Started { .. }]), "{read_only:?}");

    let worded = |sandbox: Value, approval: Value| {
        let mut thread = lines(STARTS)[1].clone();
        thread["result"]["sandbox"] = sandbox;
        thread["result"]["approvalPolicy"] = approval;
        match session_with(AccessMode::Auto, &thread).1.as_slice() {
            [_, AgentEvent::Notice { text, .. }] => text.clone(),
            events => unreachable!("{events:?}"),
        }
    };
    let granular =
        json!({"granular": {"sandbox_approval": true, "rules": true, "mcp_elicitations": false}});
    assert_eq!(
        worded(json!({"type": "workspaceWrite"}), granular),
        "Codex runs with the workspace sandbox and approvals by category instead of Auto."
    );
    assert_eq!(
        worded(json!({"type": "dangerFullAccess"}), json!("untrusted")),
        "Codex runs with no sandbox and approvals for untrusted commands instead of Auto."
    );
    assert_eq!(
        worded(Value::Null, Value::Null),
        "Codex runs with no reported sandbox and no reported approval policy instead of Auto."
    );
}

#[test]
fn a_legacy_approval_in_auto_is_declined_and_the_notice_says_so() {
    let mut codex = session(AccessMode::Auto);
    for method in ["execCommandApproval", "applyPatchApproval"] {
        let request = json!({"id": 80, "method": method, "params": {}});
        let reaction = codex.read(&request.to_string());
        assert_eq!(reaction.send, result(json!(80), json!({"decision": "denied"})), "{method}");
        let notice = AgentEvent::Notice {
            id: "80".to_owned(),
            text: format!("Codex asked {method}, which Code View cannot show; it was declined."),
            detail: serde_json::to_string_pretty(&request).unwrap(),
        };
        assert_eq!(reaction.events, [notice]);
    }
    assert_eq!(codex.open_asks(), 0);
}
