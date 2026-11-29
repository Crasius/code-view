//! Codex's requests to the client in an Auto session: JSON-RPC requests from the server, each
//! answered with a result that carries the request's own `id`, a number or a string as sent. Open
//! requests are keyed by that id as text, never by the item's id: several approvals can belong to
//! one item. Read only never comes here; it declines every request at once (`protocol::decline`).
//!
//! | Request | Becomes | Answer |
//! |---|---|---|
//! | `item/commandExecution/requestApproval` | [`AskKind::Command`]; `kind` `writeStdin` is input for a running command | `{"decision": "accept" \| "acceptForSession" \| "decline"}` |
//! | `item/fileChange/requestApproval` | [`AskKind::File`] of the started item's one change, else [`AskKind::Other`] | the same |
//! | `item/tool/requestUserInput` | [`AskKind::Question`] | `{"answers": {"<question id>": {"answers": [..]}}}` |
//! | `item/permissions/requestApproval` | [`AskKind::Other`] "more permissions" | the requested profile with `"scope": "turn"`, or `{"permissions": {}}` |
//! | `mcpServer/elicitation/request` | [`AskKind::Other`] that cannot be allowed | `{"action": "decline"}` |
//!
//! "Allow for this conversation" is offered when the request lists `acceptForSession` among its
//! `availableDecisions` or lists none. Codex's decisions carry no words, so no card takes a reason.
//! `serverRequest/resolved` ends a request; a stopped turn cancels its open command and file
//! requests and refuses the others. A skipped question is answered with an empty `answers` map,
//! which the response type allows; what Codex does with it is NOT-VERIFIED.
//!
//! All shapes are read from the protocol source (`v2/item.rs`, `v2/permissions.rs`, `v2/mcp.rs`,
//! `common.rs`) and NOT-VERIFIED live.

#![warn(clippy::string_slice, clippy::indexing_slicing)]

use serde_json::{Map, Value, json};

use super::items::FileChanges;
use super::protocol::{AUTO_APPROVAL, AUTO_SANDBOX};
use crate::{AgentEvent, Ask, AskAnswer, AskKind, AskOption, AskQuestion};

/// The notice id of a thread that runs with another sandbox or approval policy than Auto's.
pub(super) const MODE_NOTICE: &str = "access-mode";
/// [`AUTO_SANDBOX`] as a thread response reports it: the type of its tagged `SandboxPolicy`.
const AUTO_SANDBOX_TYPE: &str = "workspaceWrite";

/// The kind of request, by its method.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Method {
    Command,
    File,
    UserInput,
    Permissions,
    Elicitation,
}

impl Method {
    fn of(method: &str) -> Option<Self> {
        let method = match method {
            "item/commandExecution/requestApproval" => Self::Command,
            "item/fileChange/requestApproval" => Self::File,
            "item/tool/requestUserInput" => Self::UserInput,
            "item/permissions/requestApproval" => Self::Permissions,
            "mcpServer/elicitation/request" => Self::Elicitation,
            _ => return None,
        };
        Some(method)
    }
}

/// A request that waits for the user.
#[derive(Debug)]
struct Open {
    /// The JSON-RPC id as text, the [`Ask::id`].
    id: String,
    /// The JSON-RPC id as sent, which the answer carries back.
    raw_id: Value,
    method: Method,
    /// The permission profile a permissions request asks for, which an allow grants.
    requested: Value,
}

/// The session's open requests from Codex.
#[derive(Debug, Default)]
pub(super) struct Asks {
    open: Vec<Open>,
}

impl Asks {
    /// The card for the server request `message`, which is then open; `None` for a method this
    /// version cannot answer. `changes` are the running items' file changes.
    pub(super) fn request(
        &mut self,
        message: &Value,
        changes: Option<&FileChanges>,
    ) -> Option<Ask> {
        let method = Method::of(message.get("method")?.as_str()?)?;
        let raw_id = message.get("id").cloned().unwrap_or(Value::Null);
        let params = message.get("params").unwrap_or(&Value::Null);
        let id = id_text(&raw_id);
        let ask = ask_of(&id, method, params, changes);
        let requested = match method {
            Method::Permissions => params.get("permissions").cloned().unwrap_or_else(|| json!({})),
            _ => Value::Null,
        };
        self.open.push(Open { id, raw_id, method, requested });
        Some(ask)
    }

    /// The line that gives `answer` to the open request `id`; none for a request not open.
    pub(super) fn answer(&mut self, id: &str, answer: &AskAnswer) -> Vec<Value> {
        let Some(index) = self.open.iter().position(|open| open.id == id) else {
            return Vec::new();
        };
        let open = self.open.remove(index);
        vec![reply(&open, &result_of(&open, answer))]
    }

    /// The request `request_id` was resolved (answered, or ended with its turn): its id, when it
    /// was open.
    pub(super) fn resolved(&mut self, request_id: &Value) -> Option<String> {
        let id = id_text(request_id);
        let index = self.open.iter().position(|open| open.id == id)?;
        Some(self.open.remove(index).id)
    }

    /// The answers that end every open request when the user stops the turn, sent before the
    /// turn's interrupt: a cancel for commands and file changes, a refusal for the rest.
    pub(super) fn on_interrupt(&mut self) -> Vec<Value> {
        let open = std::mem::take(&mut self.open);
        let stopped = |open: &Open| match open.method {
            Method::Command | Method::File => json!({"decision": "cancel"}),
            _ => result_of(open, &AskAnswer::Deny(String::new())),
        };
        open.iter().map(|open| reply(open, &stopped(open))).collect()
    }

    pub(super) fn open_count(&self) -> usize {
        self.open.len()
    }

    /// The ids of the open requests, which are then no longer open.
    pub(super) fn take_open(&mut self) -> Vec<String> {
        std::mem::take(&mut self.open).into_iter().map(|open| open.id).collect()
    }
}

/// The result that gives `answer` to `open`.
fn result_of(open: &Open, answer: &AskAnswer) -> Value {
    match (open.method, answer) {
        (Method::Command | Method::File, AskAnswer::Allow) => json!({"decision": "accept"}),
        (Method::Command | Method::File, AskAnswer::AllowForSession) => {
            json!({"decision": "acceptForSession"})
        }
        (Method::Command | Method::File, AskAnswer::Deny(_) | AskAnswer::Answers(_)) => {
            json!({"decision": "decline"})
        }
        (Method::UserInput, AskAnswer::Answers(answers)) => {
            let answers: Map<String, Value> = answers
                .iter()
                .map(|(question, labels)| (question.clone(), json!({"answers": labels})))
                .collect();
            json!({"answers": answers})
        }
        (Method::UserInput, _) => json!({"answers": {}}),
        (Method::Permissions, AskAnswer::Allow) => {
            json!({"permissions": open.requested, "scope": "turn"})
        }
        (Method::Permissions, AskAnswer::AllowForSession) => {
            json!({"permissions": open.requested, "scope": "session"})
        }
        (Method::Permissions, _) => json!({"permissions": {}}),
        (Method::Elicitation, _) => json!({"action": "decline"}),
    }
}

/// The JSON-RPC result `result` for `open`, with its id as sent.
fn reply(open: &Open, result: &Value) -> Value {
    json!({"id": open.raw_id, "result": result})
}

/// The card for a request of `method` with `params`.
fn ask_of(id: &str, method: Method, params: &Value, changes: Option<&FileChanges>) -> Ask {
    let text = |key: &str| params.get(key).and_then(Value::as_str).unwrap_or("");
    let item = params.get("itemId").and_then(Value::as_str);
    let (tool, kind) = match method {
        Method::Command => {
            let line = text("command").to_owned();
            let reason = text("reason").to_owned();
            let is_input = text("kind") == "writeStdin";
            (
                "commandExecution",
                AskKind::Command { line, purpose: String::new(), reason, is_input },
            )
        }
        Method::File => {
            let file = item.zip(changes).and_then(|(item, changes)| changes.ask_kind(item));
            ("fileChange", file.unwrap_or_else(|| file_changes(params, item, changes)))
        }
        Method::UserInput => {
            let asked = questions(params).map(|questions| AskKind::Question { questions });
            ("requestUserInput", asked.unwrap_or_else(|| other("a question", params)))
        }
        Method::Permissions => {
            let requested = params.get("permissions").unwrap_or(&Value::Null);
            ("permissions", other("more permissions", requested))
        }
        Method::Elicitation => {
            let title = format!("input for the MCP server {}", text("serverName"));
            ("mcpServer/elicitation", other(&title, params))
        }
    };
    Ask {
        id: id.to_owned(),
        step: item.map(str::to_owned),
        tool: tool.to_owned(),
        kind,
        can_allow: method != Method::Elicitation,
        can_allow_for_session: matches!(method, Method::Command | Method::File)
            && offers_session(params),
        takes_reason: false,
    }
}

/// True when a command request offers `acceptForSession`: it lists no decisions, or that one.
fn offers_session(params: &Value) -> bool {
    params.get("availableDecisions").and_then(Value::as_array).is_none_or(|decisions| {
        decisions.iter().any(|decision| decision.as_str() == Some("acceptForSession"))
    })
}

/// A file request that is not one known file: the item's paths, else the raw request.
fn file_changes(params: &Value, item: Option<&str>, changes: Option<&FileChanges>) -> AskKind {
    let paths = item.zip(changes).map(|(item, changes)| changes.paths(item)).unwrap_or_default();
    if paths.is_empty() {
        other("file changes", params)
    } else {
        AskKind::Other { title: "file changes".to_owned(), detail: paths }
    }
}

fn other(title: &str, detail: &Value) -> AskKind {
    AskKind::Other { title: title.to_owned(), detail: pretty(detail) }
}

/// The questions of a user input request; `None` when there are none or one lacks its id or text.
fn questions(params: &Value) -> Option<Vec<AskQuestion>> {
    let list = params.get("questions")?.as_array().filter(|list| !list.is_empty())?;
    list.iter().map(question).collect()
}

fn question(entry: &Value) -> Option<AskQuestion> {
    let field = |key: &str| entry.get(key).and_then(Value::as_str).unwrap_or("").to_owned();
    let options = entry.get("options").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
    let option = |option: &Value| {
        Some(AskOption {
            label: option.get("label")?.as_str()?.to_owned(),
            description: option.get("description").and_then(Value::as_str).unwrap_or("").to_owned(),
        })
    };
    Some(AskQuestion {
        id: entry.get("id")?.as_str()?.to_owned(),
        header: field("header"),
        text: entry.get("question")?.as_str()?.to_owned(),
        options: options.iter().map(option).collect::<Option<_>>()?,
        is_multi: false,
    })
}

/// The notice for a server request this version cannot answer, which gets an error reply.
pub(super) fn unanswerable(message: &Value, method: &str) -> AgentEvent {
    notice(message, format!("Codex asked {method}; Code View cannot answer it."))
}

/// The notice for a server request this version cannot show but declines, a legacy approval.
pub(super) fn declined(message: &Value, method: &str) -> AgentEvent {
    notice(message, format!("Codex asked {method}, which Code View cannot show; it was declined."))
}

fn notice(message: &Value, text: String) -> AgentEvent {
    let id = id_text(message.get("id").unwrap_or(&Value::Null));
    AgentEvent::Notice { id, text, detail: pretty(message) }
}

/// The notice for an Auto thread whose response reports another sandbox or approval policy than
/// Auto's, in plain words (the wire values are in its detail); `None` when it runs as asked.
pub(super) fn access_notice(response: &Value) -> Option<AgentEvent> {
    let sandbox = response.get("sandbox").unwrap_or(&Value::Null);
    let approval = response.get("approvalPolicy").unwrap_or(&Value::Null);
    let sandbox_name = sandbox.get("type").and_then(Value::as_str).or_else(|| sandbox.as_str());
    let is_auto = matches!(sandbox_name, Some(AUTO_SANDBOX_TYPE | AUTO_SANDBOX))
        && approval.as_str() == Some(AUTO_APPROVAL);
    if is_auto {
        return None;
    }
    let actual = format!("{} and {}", sandbox_words(sandbox_name), approval_words(approval));
    Some(AgentEvent::Notice {
        id: MODE_NOTICE.to_owned(),
        text: format!("Codex runs with {actual} instead of Auto."),
        detail: pretty(&json!({"sandbox": sandbox, "approvalPolicy": approval})),
    })
}

/// A sandbox by the type of its `SandboxPolicy` (protocol source, `v2/permissions.rs`), or by its
/// mode name; an unknown one by its name.
fn sandbox_words(name: Option<&str>) -> String {
    let words = match name {
        None => "no reported sandbox",
        Some("readOnly" | "read-only") => "a read-only sandbox",
        Some(AUTO_SANDBOX_TYPE | AUTO_SANDBOX) => "the workspace sandbox",
        Some("dangerFullAccess" | "danger-full-access") => "no sandbox",
        Some("externalSandbox" | "external-sandbox") => "an outside sandbox",
        Some(other) => return format!("the sandbox {other}"),
    };
    words.to_owned()
}

/// An approval policy by its `AskForApproval` value (protocol source, `v2/shared.rs`); an unknown
/// one by its JSON form.
fn approval_words(policy: &Value) -> String {
    let words = match policy {
        Value::Null => "no reported approval policy",
        Value::String(name) if name == "never" => "no approvals",
        Value::String(name) if name == AUTO_APPROVAL => "approvals on request",
        Value::String(name) if name == "untrusted" => "approvals for untrusted commands",
        Value::Object(map) if map.contains_key("granular") => "approvals by category",
        Value::String(name) => return format!("the approval policy {name}"),
        other => return format!("the approval policy {other}"),
    };
    words.to_owned()
}

/// A JSON-RPC id as text: a string as it is, a number in its JSON form.
fn id_text(id: &Value) -> String {
    id.as_str().map_or_else(|| id.to_string(), str::to_owned)
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
}

#[cfg(test)]
#[path = "asks_tests.rs"]
mod tests;
