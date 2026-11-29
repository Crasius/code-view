//! Claude Code's requests, replayed from the recordings: Read only refuses each at once, Auto
//! hands each to the user and writes the user's answer as the recording's host did.

use std::path::Path;

use serde_json::{Value, json};

use super::{Asks, MODE_NOTICE, Seen};
use crate::claude::ClaudeProtocol;
use crate::driver::{Protocol, Reaction};
use crate::{AccessMode, AgentEvent, Ask, AskAnswer, AskKind, AskOption, AskQuestion};

const APPROVALS: &str = include_str!("../../../tests/fixtures/claude/asks/approvals.jsonl");
const APPROVALS_CONTROL: &str =
    include_str!("../../../tests/fixtures/claude/asks/approvals.control.jsonl");
const QUESTION: &str = include_str!("../../../tests/fixtures/claude/asks/question.jsonl");
const QUESTION_CONTROL: &str =
    include_str!("../../../tests/fixtures/claude/asks/question.control.jsonl");
const CANCEL: &str = include_str!("../../../tests/fixtures/claude/from-docs/control-cancel.jsonl");
const OTHER: &str = include_str!("../../../tests/fixtures/claude/from-docs/control-other.jsonl");

fn lines(fixture: &str) -> Vec<Value> {
    fixture.lines().map(|line| serde_json::from_str(line).expect("a JSON line")).collect()
}

/// What `asks` makes of every line of `fixture`: the replies it sends and the events it gives.
fn replay(asks: &mut Asks, fixture: &str) -> (Vec<Value>, Vec<AgentEvent>) {
    let (mut sent, mut events) = (Vec::new(), Vec::new());
    for line in lines(fixture) {
        match asks.read(&line) {
            Seen::Request(Reaction { events: given, send, .. }) => {
                sent.extend(send);
                events.extend(given);
            }
            Seen::Line(given) => events.extend(given),
        }
    }
    (sent, events)
}

fn asks_in(events: &[AgentEvent]) -> Vec<Ask> {
    let asks = events.iter().filter_map(|event| match event {
        AgentEvent::Asks(ask) => Some(ask.clone()),
        _ => None,
    });
    asks.collect()
}

fn notices(events: &[AgentEvent]) -> Vec<(String, String)> {
    let notices = events.iter().filter_map(|event| match event {
        AgentEvent::Notice { id, text, .. } => Some((id.clone(), text.clone())),
        _ => None,
    });
    notices.collect()
}

/// The answers the recording's host wrote, in order.
fn recorded_answers(control: &str) -> Vec<Value> {
    lines(control).into_iter().filter_map(|entry| entry.get("answer").cloned()).collect()
}

/// An Auto session on a disk where no file exists, or every file does.
fn auto_where_files(exist: bool) -> Asks {
    let exists: fn(&Path) -> bool = if exist { |_: &Path| true } else { |_: &Path| false };
    Asks { exists, ..Asks::new(AccessMode::Auto) }
}

#[test]
fn auto_hands_the_recorded_requests_to_the_user_and_writes_the_recorded_answers() {
    let mut asks = auto_where_files(false);
    let (sent, events) = replay(&mut asks, APPROVALS);
    assert!(sent.is_empty(), "nothing is answered before the user: {sent:?}");
    let [write, bash] = asks_in(&events).try_into().expect("two requests");
    assert_eq!((write.id.as_str(), write.step.as_deref()), ("uuid-55", Some("toolu-1")));
    assert_eq!(write.tool, "Write");
    let AskKind::File { path, is_new, hunks } = &write.kind else {
        unreachable!("Write asks for a file, got {:?}", write.kind);
    };
    assert_eq!((path.as_str(), *is_new), ("C:/work/repo\\notes\\g-lantern.txt", true));
    assert_eq!(hunks, &[crate::Hunk::from_new_file("G")]);
    let command = AskKind::Command {
        line: "git tag probe-g && git tag --list probe-g && git rev-parse --short probe-g".into(),
        purpose: "Create tag probe-g and verify it points at HEAD".into(),
        reason: String::new(),
        is_input: false,
    };
    assert_eq!((bash.id.as_str(), &bash.kind), ("uuid-84", &command));
    assert_eq!(asks.open_count(), 2);

    let answers = recorded_answers(APPROVALS_CONTROL);
    assert_eq!(asks.answer("uuid-55", &AskAnswer::Allow), [answers[0].clone()]);
    assert_eq!(asks.answer("uuid-84", &AskAnswer::Deny("Not now.".into())), [answers[1].clone()]);
    assert_eq!(asks.open_count(), 0);
    assert!(asks.answer("uuid-84", &AskAnswer::Allow).is_empty(), "answered once");
}

/// A Write to a file that is already there replaces it rather than creating it.
#[test]
fn a_write_over_an_existing_file_is_no_new_file() {
    let mut asks = auto_where_files(true);
    let (_, events) = replay(&mut asks, APPROVALS);
    let write = asks_in(&events).into_iter().next().expect("the Write request");
    assert!(matches!(write.kind, AskKind::File { is_new: false, .. }), "{write:?}");
}

/// "Allow for this conversation" would write the CLI's suggestion into a settings file or switch
/// the mode, so it is never offered, whatever the request suggests.
#[test]
fn the_cli_s_suggestions_never_offer_allow_for_the_conversation() {
    let mut asks = Asks::new(AccessMode::Auto);
    let (_, events) = replay(&mut asks, APPROVALS);
    let requests = asks_in(&events);
    assert_eq!(requests.len(), 2);
    for ask in requests {
        assert!(!ask.can_allow_for_session && ask.can_allow && ask.takes_reason, "{ask:?}");
    }
}

#[test]
fn a_question_to_the_user_becomes_a_question_and_takes_the_picked_labels() {
    let mut asks = Asks::new(AccessMode::Auto);
    let (_, events) = replay(&mut asks, QUESTION);
    let [ask] = asks_in(&events).try_into().expect("one request");
    let text = "Welche Option möchtest du wählen?";
    let option = |label: &str| AskOption {
        label: label.to_owned(),
        description: format!("Die Option {label}"),
    };
    let question = AskQuestion {
        id: text.to_owned(),
        header: "Farbe".to_owned(),
        text: text.to_owned(),
        options: vec![option("Red"), option("Blue")],
        is_multi: false,
    };
    assert_eq!(ask.kind, AskKind::Question { questions: vec![question] });
    let picked = AskAnswer::Answers(vec![(text.to_owned(), vec!["Red".to_owned()])]);
    assert_eq!(asks.answer(&ask.id, &picked), recorded_answers(QUESTION_CONTROL));
}

#[test]
fn a_refusal_without_words_says_who_declined() {
    let mut asks = Asks::new(AccessMode::Auto);
    replay(&mut asks, APPROVALS);
    let sent = asks.answer("uuid-55", &AskAnswer::Deny(String::new()));
    let message = sent.first().map(|line| &line["response"]["response"]["message"]);
    assert_eq!(message, Some(&json!("The reviewer declined this in Code View.")));
}

#[test]
fn a_question_without_options_is_shown_raw() {
    let mut asks = Asks::new(AccessMode::Auto);
    let input = json!({"questions": [{"question": "Which?"}]});
    let request = json!({"type": "control_request", "request_id": "q1", "request": {"subtype": "can_use_tool", "tool_name": "AskUserQuestion", "input": input}});
    let Seen::Request(reaction) = asks.read(&request) else { unreachable!("a request") };
    let [ask] = asks_in(&reaction.events).try_into().expect("one request");
    let detail = serde_json::to_string_pretty(&input).expect("JSON");
    assert_eq!(ask.kind, AskKind::Other { title: "AskUserQuestion".into(), detail });
}

#[test]
fn a_withdrawn_request_ends_its_card() {
    let mut asks = Asks::new(AccessMode::Auto);
    let (sent, events) = replay(&mut asks, CANCEL);
    assert!(sent.is_empty(), "a withdrawal takes no answer: {sent:?}");
    assert_eq!(events.last(), Some(&AgentEvent::AskEnded { id: "req-cancel-1".into() }));
    assert_eq!(asks.open_count(), 0);
    let (_, again) = replay(&mut asks, CANCEL.lines().nth(1).expect("the cancel"));
    assert!(again.is_empty(), "a request not open ends nothing: {again:?}");
}

/// The interrupt refuses the open requests before it stops the turn.
#[test]
fn an_interrupt_refuses_the_open_requests_first() {
    let mut protocol = ClaudeProtocol::new("C:/work/repo", AccessMode::Auto);
    protocol.prompt("Write and tag.");
    for line in APPROVALS.lines().take_while(|line| !line.contains("\"type\":\"user\"")) {
        protocol.read(line);
    }
    assert_eq!(protocol.open_asks(), 1, "the Write request");
    let sent = protocol.interrupt();
    let deny = json!({"type": "control_response", "response": {"subtype": "success", "request_id": "uuid-55", "response": {"behavior": "deny", "message": "The reviewer stopped the answer."}}});
    assert_eq!(sent.first(), Some(&deny));
    assert_eq!(sent.get(1).map(|line| &line["request"]["subtype"]), Some(&json!("interrupt")));
    assert_eq!(protocol.open_asks(), 0);

    let mut protocol = ClaudeProtocol::new("C:/work/repo", AccessMode::Auto);
    replay_into(&mut protocol, CANCEL.lines().next().expect("a request"));
    assert_eq!(protocol.take_open_asks(), ["req-cancel-1"]);
    assert_eq!(protocol.open_asks(), 0);
}

fn replay_into(protocol: &mut ClaudeProtocol, fixture: &str) {
    for line in fixture.lines() {
        protocol.read(line);
    }
}

#[test]
fn read_only_refuses_a_permission_request_without_an_event() {
    let mut asks = Asks::new(AccessMode::ReadOnly);
    let (sent, events) = replay(&mut asks, APPROVALS);
    assert!(events.is_empty(), "{events:?}");
    let deny = |id: &str| json!({"type": "control_response", "response": {"subtype": "success", "request_id": id, "response": {"behavior": "deny", "message": "Code View runs this conversation in Read only."}}});
    assert_eq!(sent, [deny("uuid-55"), deny("uuid-84")]);
    assert_eq!(asks.open_count(), 0);
}

#[test]
fn another_request_gets_the_error_reply_and_only_auto_tells_the_user() {
    let error = json!({"type": "control_response", "response": {"subtype": "error", "request_id": "req-hook-1", "error": "CodeView does not support hook_callback"}});
    let mut read_only = Asks::new(AccessMode::ReadOnly);
    assert_eq!(replay(&mut read_only, OTHER), (vec![error.clone()], Vec::new()));

    let mut auto = Asks::new(AccessMode::Auto);
    let (sent, events) = replay(&mut auto, OTHER);
    assert_eq!(sent, [error]);
    let text = "Claude Code asked hook_callback; Code View cannot answer it.";
    assert_eq!(notices(&events), [("req-hook-1".to_owned(), text.to_owned())]);
    assert_eq!(auto.open_count(), 0);
}

#[test]
fn an_auto_session_in_another_mode_is_told_once() {
    let init = |mode: &str| json!({"type": "system", "subtype": "init", "permissionMode": mode});
    let mut auto = Asks::new(AccessMode::Auto);
    let (_, events) = replay(&mut auto, APPROVALS);
    let text = "Claude Code runs with default instead of Auto.";
    assert_eq!(notices(&events), [(MODE_NOTICE.to_owned(), text.to_owned())], "recording I");
    let Seen::Line(again) = auto.read(&init("default")) else { unreachable!("not a request") };
    assert!(again.is_empty(), "once per session");

    let mut in_auto = Asks::new(AccessMode::Auto);
    let Seen::Line(none) = in_auto.read(&init("auto")) else { unreachable!("not a request") };
    assert!(none.is_empty(), "the asked mode: {none:?}");
    let mut read_only = Asks::new(AccessMode::ReadOnly);
    let Seen::Line(none) = read_only.read(&init("dontAsk")) else { unreachable!("not a request") };
    assert!(none.is_empty(), "Read only checks no mode: {none:?}");
}

#[test]
fn a_line_that_is_no_request_is_left_to_the_stream() {
    let mut asks = Asks::new(AccessMode::Auto);
    let text = json!({"type": "assistant", "message": {"id": "m1", "content": []}});
    assert!(matches!(asks.read(&text), Seen::Line(events) if events.is_empty()));
}
