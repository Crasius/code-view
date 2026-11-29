//! What a failed Codex turn means for the chat: a turn's `TurnError` and a command Codex could
//! not start at all.
//!
//! The kind of a turn's failure is the name in its `codexErrorInfo`: a string for a unit value
//! (`"usageLimitExceeded"`), an object with one key for a value with data
//! (`{"httpConnectionFailed": {"httpStatusCode": 401}}`). The names are those of the
//! `CodexErrorInfo` enum of the app-server protocol, camelCase
//! (`codex-rs/app-server-protocol/src/protocol/v2/shared.rs`, read on 2026-11-28); which CLI
//! version first sent each value is NOT-VERIFIED. A name this version does not know keeps the
//! CLI's own words.

use serde_json::Value;

use crate::{AgentError, AgentKind};

/// The `codexErrorInfo` values with data that carry the HTTP status of a failed request.
const WITH_HTTP_STATUS: [&str; 4] = [
    "httpConnectionFailed",
    "responseStreamConnectionFailed",
    "responseStreamDisconnected",
    "responseTooManyFailedAttempts",
];

/// How the output of a command Codex could not start at all begins, as in `Failed to create
/// unified exec process: helper_unknown_error: setup refresh had errors` (observed on Windows,
/// where the sandbox's setup failed).
const NOT_STARTED: &str = "Failed to create unified exec process: ";

/// A turn's error (`TurnError`) as the chat's next step: a missing or rejected sign-in, a usage
/// limit, a full context, a model the account cannot use, an overloaded service, or the CLI's own
/// words.
pub(crate) fn turn_error(error: &Value) -> AgentError {
    let info = error.get("codexErrorInfo").unwrap_or(&Value::Null);
    let status = WITH_HTTP_STATUS
        .iter()
        .find_map(|key| info.pointer(&format!("/{key}/httpStatusCode")).and_then(Value::as_u64));
    let name = info_name(info);
    if name == Some("unauthorized") || status == Some(401) {
        return AgentError::NotSignedIn(AgentKind::Codex);
    }
    let kind = AgentKind::Codex;
    let message =
        error.get("message").and_then(Value::as_str).unwrap_or("the turn failed").to_owned();
    match name {
        Some("usageLimitExceeded") => AgentError::UsageLimit { kind, resets_at: None, message },
        Some("contextWindowExceeded") => AgentError::ContextFull { kind, message },
        Some("modelNotFound") => AgentError::ModelUnavailable { kind, message },
        Some("serverOverloaded") => AgentError::Overloaded { kind, message },
        _ => AgentError::Turn(message),
    }
}

/// The name of a `codexErrorInfo`: the string of a unit value, the single key of a value with
/// data; `None` for anything else.
fn info_name(info: &Value) -> Option<&str> {
    if let Some(name) = info.as_str() {
        return Some(name);
    }
    let object = info.as_object().filter(|object| object.len() == 1)?;
    object.keys().next().map(String::as_str)
}

/// Why Codex could not start the command `item` at all; `None` for any other item, also for a
/// command that started and failed.
pub(crate) fn not_started_reason(item: &Value) -> Option<&str> {
    if item.get("type").and_then(Value::as_str) != Some("commandExecution") {
        return None;
    }
    let output = item.get("aggregatedOutput").and_then(Value::as_str)?;
    output.strip_prefix(NOT_STARTED).map(str::trim)
}

/// The chat's next step after Codex could not start a command, with the CLI's `reason`.
pub(crate) fn not_started_error(reason: &str) -> AgentError {
    AgentError::Turn(format!(
        "Codex could not start a command in its sandbox ({reason}). Run `codex doctor` in a \
         terminal: its sandbox section names what failed and how to repair it. Then ask again."
    ))
}
