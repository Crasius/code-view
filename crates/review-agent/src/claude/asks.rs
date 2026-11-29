//! Claude Code's requests to the host: `control_request` lines on its stdout, each answered by a
//! `control_response` with the request's own `request_id`. Claude Code asks only when it would
//! prompt (`can_use_tool`); a Read only session answers no to every such request, since its tools
//! and its permission mode already refuse what is not allowed. Any other request this version does
//! not support gets an error reply.

#![warn(clippy::string_slice, clippy::indexing_slicing)]

use serde_json::{Value, json};

use crate::driver::Reaction;

/// The session's requests from Claude Code.
#[derive(Debug, Default)]
pub(super) struct Asks;

impl Asks {
    /// The answer to `line` when it is a request of the CLI; `None` for every other line, which
    /// the stream reader takes.
    #[expect(
        clippy::unused_self,
        reason = "a Read only session answers every request at once and keeps none open"
    )]
    pub(super) fn read(&mut self, line: &Value) -> Option<Reaction> {
        if line.get("type").and_then(Value::as_str) != Some("control_request") {
            return None;
        }
        Some(Reaction { send: vec![refuse(line)], ..Reaction::default() })
    }
}

/// Claude Code asks the host only when it would prompt (`can_use_tool`); the session is
/// read-only, so the answer is no. Any other request is not supported here.
fn refuse(request: &Value) -> Value {
    let request_id = request.get("request_id").cloned().unwrap_or(Value::Null);
    let subtype = request.pointer("/request/subtype").and_then(Value::as_str).unwrap_or("");
    let response = if subtype == "can_use_tool" {
        json!({
            "subtype": "success",
            "request_id": request_id,
            "response": {"behavior": "deny", "message": "The pull request assistant is read-only."},
        })
    } else {
        json!({
            "subtype": "error",
            "request_id": request_id,
            "error": format!("CodeView does not support {subtype}"),
        })
    };
    json!({"type": "control_response", "response": response})
}

#[cfg(test)]
mod tests;
