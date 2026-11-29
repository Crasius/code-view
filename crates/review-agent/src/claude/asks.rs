//! Claude Code's requests to the host: `control_request` lines on its stdout, each answered by a
//! `control_response` with the request's own `request_id`. What a request leads to follows the
//! session's access:
//!
//! - Read only: Claude Code asks only when it would prompt (`can_use_tool`), and the answer is no
//!   at once, since the session's tools and its permission mode already refuse what the allow
//!   list does not cover. The user sees nothing of it.
//! - Auto: the CLI's own auto mode decides most calls; what it still asks (`can_use_tool`, which
//!   includes `AskUserQuestion`) becomes an [`Ask`] that waits for the user's [`AskAnswer`]. The
//!   CLI may withdraw a request (`control_cancel_request`), which ends it. The `system/init` line
//!   must report the `auto` permission mode; any other mode becomes one notice per session, since
//!   the CLI then asks or refuses by other rules than the user chose.
//!
//! A request of any other subtype gets an error reply in both modes; in Auto the user also sees a
//! notice, so nothing the CLI asks is declined unseen.

#![warn(clippy::string_slice, clippy::indexing_slicing)]

use std::path::Path;

use serde_json::{Map, Value, json};

use crate::driver::Reaction;
use crate::tool_call::{Hunk, PATCH_MAX};
use crate::{AccessMode, AgentEvent, Ask, AskAnswer, AskKind, AskOption, AskQuestion};

/// The answer to every request of a Read only session.
pub(super) const READ_ONLY_DENIAL: &str = "Code View runs this conversation in Read only.";
/// The refusal when the user gave no words with it.
pub(super) const DECLINED: &str = "The reviewer declined this in Code View.";
/// The refusal of every request still open when the user stops the turn.
pub(super) const STOPPED: &str = "The reviewer stopped the answer.";
/// The notice id of a CLI that runs in another permission mode than Auto.
pub(super) const MODE_NOTICE: &str = "access-mode";

/// What a stdout line is to the requests.
#[derive(Debug)]
pub(super) enum Seen {
    /// A request of the CLI or its withdrawal; the stream reader does not see it.
    Request(Reaction),
    /// Any other line, which goes on to the stream reader; `events` are what it gave here.
    Line(Vec<AgentEvent>),
}

/// The session's requests from Claude Code.
#[derive(Debug)]
pub(super) struct Asks {
    access: AccessMode,
    /// The requests that wait for the user, in arrival order.
    open: Vec<Open>,
    /// The `system/init` line's permission mode was checked.
    is_mode_checked: bool,
    /// Whether a file exists, which tells a Write that creates from one that replaces.
    exists: fn(&Path) -> bool,
}

/// A request that waits for the user, with the tool input an allow sends back.
#[derive(Debug)]
struct Open {
    request_id: String,
    input: Value,
}

impl Asks {
    pub(super) fn new(access: AccessMode) -> Self {
        Self { access, open: Vec::new(), is_mode_checked: false, exists: Path::exists }
    }

    pub(super) fn read(&mut self, line: &Value) -> Seen {
        match line.get("type").and_then(Value::as_str) {
            Some("control_request") => Seen::Request(self.request(line)),
            Some("control_cancel_request") => Seen::Request(self.cancel(line)),
            Some("system") if line.get("subtype").and_then(Value::as_str) == Some("init") => {
                Seen::Line(self.check_mode(line))
            }
            _ => Seen::Line(Vec::new()),
        }
    }

    fn request(&mut self, line: &Value) -> Reaction {
        let raw_id = line.get("request_id").cloned().unwrap_or(Value::Null);
        let request = line.get("request").unwrap_or(&Value::Null);
        let subtype = request.get("subtype").and_then(Value::as_str).unwrap_or("");
        match (subtype, self.access) {
            ("can_use_tool", AccessMode::ReadOnly) => Reaction {
                send: vec![decision(&raw_id, &deny(READ_ONLY_DENIAL))],
                ..Reaction::default()
            },
            ("can_use_tool", AccessMode::Auto) => {
                let request_id = id_text(&raw_id);
                let ask = ask_of(&request_id, request, self.exists);
                let input = request.get("input").cloned().unwrap_or(Value::Null);
                self.open.push(Open { request_id, input });
                Reaction { events: vec![AgentEvent::Asks(ask)], ..Reaction::default() }
            }
            (_, access) => {
                let notice = AgentEvent::Notice {
                    id: id_text(&raw_id),
                    text: format!("Claude Code asked {subtype}; Code View cannot answer it."),
                    detail: pretty(line),
                };
                let events = if access == AccessMode::Auto { vec![notice] } else { Vec::new() };
                Reaction { events, send: vec![unsupported(&raw_id, subtype)], close: false }
            }
        }
    }

    /// The CLI withdrew a request: it is no longer open.
    fn cancel(&mut self, line: &Value) -> Reaction {
        let id = id_text(line.get("request_id").unwrap_or(&Value::Null));
        let before = self.open.len();
        self.open.retain(|open| open.request_id != id);
        let events =
            if self.open.len() < before { vec![AgentEvent::AskEnded { id }] } else { Vec::new() };
        Reaction { events, ..Reaction::default() }
    }

    /// A notice when an Auto session's CLI reports another permission mode; checked once, since
    /// the CLI repeats the init line with every turn.
    fn check_mode(&mut self, line: &Value) -> Vec<AgentEvent> {
        if self.access != AccessMode::Auto || self.is_mode_checked {
            return Vec::new();
        }
        self.is_mode_checked = true;
        let mode = line.get("permissionMode").and_then(Value::as_str).unwrap_or("no mode");
        if mode == "auto" {
            return Vec::new();
        }
        vec![AgentEvent::Notice {
            id: MODE_NOTICE.to_owned(),
            text: format!("Claude Code runs with {mode} instead of Auto."),
            detail: mode.to_owned(),
        }]
    }

    /// The line that gives `answer` to the open request `id`; none for a request not open.
    /// "Allow for this conversation" is never offered, so it is a plain allow.
    pub(super) fn answer(&mut self, id: &str, answer: &AskAnswer) -> Vec<Value> {
        let Some(index) = self.open.iter().position(|open| open.request_id == id) else {
            return Vec::new();
        };
        let open = self.open.remove(index);
        let behavior = match answer {
            AskAnswer::Allow | AskAnswer::AllowForSession => allow(&open.input),
            AskAnswer::Deny(words) if words.is_empty() => deny(DECLINED),
            AskAnswer::Deny(words) => deny(words),
            AskAnswer::Answers(answers) => allow(&answered(&open.input, answers)),
        };
        vec![decision(&Value::String(open.request_id), &behavior)]
    }

    /// A refusal for every open request, sent before the turn's interrupt.
    pub(super) fn on_interrupt(&mut self) -> Vec<Value> {
        let open = std::mem::take(&mut self.open);
        open.into_iter()
            .map(|open| decision(&Value::String(open.request_id), &deny(STOPPED)))
            .collect()
    }

    pub(super) fn open_count(&self) -> usize {
        self.open.len()
    }

    /// The ids of the open requests, which are then no longer open.
    pub(super) fn take_open(&mut self) -> Vec<String> {
        std::mem::take(&mut self.open).into_iter().map(|open| open.request_id).collect()
    }
}

/// The card for a `can_use_tool` request; `exists` tells whether a file is already there.
fn ask_of(request_id: &str, request: &Value, exists: fn(&Path) -> bool) -> Ask {
    let text = |key: &str| request.get(key).and_then(Value::as_str).unwrap_or("");
    let tool = text("tool_name");
    let input = request.get("input").unwrap_or(&Value::Null);
    let parsed = match tool {
        "Bash" => command_kind(input, text("description")),
        "Write" => write_kind(input, exists),
        "Edit" => edit_kind(input),
        "AskUserQuestion" => questions(input).map(|questions| AskKind::Question { questions }),
        _ => None,
    };
    let kind = parsed.unwrap_or_else(|| {
        let title = match text("display_name") {
            "" => tool,
            name => name,
        };
        AskKind::Other { title: title.to_owned(), detail: pretty(input) }
    });
    Ask {
        id: request_id.to_owned(),
        step: request.get("tool_use_id").and_then(Value::as_str).map(str::to_owned),
        tool: tool.to_owned(),
        kind,
        can_allow: true,
        can_allow_for_session: false,
        takes_reason: true,
    }
}

fn command_kind(input: &Value, description: &str) -> Option<AskKind> {
    let line = input.get("command")?.as_str()?;
    let purpose = input.get("description").and_then(Value::as_str).unwrap_or("");
    let reason = if description == purpose { "" } else { description };
    Some(AskKind::Command {
        line: line.to_owned(),
        purpose: purpose.to_owned(),
        reason: reason.to_owned(),
        is_input: false,
    })
}

fn write_kind(input: &Value, exists: fn(&Path) -> bool) -> Option<AskKind> {
    let path = input.get("file_path")?.as_str()?;
    let content = input.get("content")?.as_str()?;
    Some(AskKind::File {
        path: path.to_owned(),
        is_new: !exists(Path::new(path)),
        hunks: Hunk::within(vec![Hunk::from_new_file(content)], PATCH_MAX),
    })
}

fn edit_kind(input: &Value) -> Option<AskKind> {
    let field = |key: &str| input.get(key).and_then(Value::as_str);
    let (path, old, new) = (field("file_path")?, field("old_string")?, field("new_string")?);
    Some(AskKind::File {
        path: path.to_owned(),
        is_new: false,
        hunks: Hunk::within(vec![Hunk::from_edit(old, new)], PATCH_MAX),
    })
}

/// `AskUserQuestion`'s questions; `None` when one of them lacks its text or its options.
fn questions(input: &Value) -> Option<Vec<AskQuestion>> {
    let list = input.get("questions")?.as_array()?;
    if list.is_empty() {
        return None;
    }
    list.iter().map(question).collect()
}

fn question(entry: &Value) -> Option<AskQuestion> {
    let text = entry.get("question")?.as_str()?;
    let options = entry.get("options")?.as_array()?;
    let option = |option: &Value| {
        Some(AskOption {
            label: option.get("label")?.as_str()?.to_owned(),
            description: option.get("description").and_then(Value::as_str).unwrap_or("").to_owned(),
        })
    };
    Some(AskQuestion {
        id: text.to_owned(),
        header: entry.get("header").and_then(Value::as_str).unwrap_or("").to_owned(),
        text: text.to_owned(),
        options: options.iter().map(option).collect::<Option<_>>()?,
        is_multi: entry.get("multiSelect").and_then(Value::as_bool).unwrap_or(false),
    })
}

/// `AskUserQuestion`'s input with the user's answers: the picked labels per question text.
fn answered(input: &Value, answers: &[(String, Vec<String>)]) -> Value {
    let answers: Map<String, Value> = answers
        .iter()
        .map(|(question, labels)| (question.clone(), Value::String(labels.join(", "))))
        .collect();
    let questions = input.get("questions").cloned().unwrap_or(Value::Null);
    json!({"questions": questions, "answers": answers})
}

fn allow(input: &Value) -> Value {
    json!({"behavior": "allow", "updatedInput": input})
}

fn deny(message: &str) -> Value {
    json!({"behavior": "deny", "message": message})
}

/// The answer `behavior` to the request `request_id`.
fn decision(request_id: &Value, behavior: &Value) -> Value {
    json!({
        "type": "control_response",
        "response": {"subtype": "success", "request_id": request_id, "response": behavior},
    })
}

/// The reply to a request of a subtype this version cannot answer.
fn unsupported(request_id: &Value, subtype: &str) -> Value {
    json!({
        "type": "control_response",
        "response": {
            "subtype": "error",
            "request_id": request_id,
            "error": format!("CodeView does not support {subtype}"),
        },
    })
}

/// A request id as text: the CLI sends strings; anything else in its JSON form.
fn id_text(id: &Value) -> String {
    id.as_str().map_or_else(|| id.to_string(), str::to_owned)
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
}

#[cfg(test)]
mod tests;
