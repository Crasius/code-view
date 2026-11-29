//! Reads Claude Code's stream-json output (`claude -p --output-format stream-json --verbose
//! --include-partial-messages`) into [`AgentEvent`]s. Pure: one parsed line in, events out. The
//! CLI's requests to the host (`control_request`) never reach it: `super::asks` answers them.
//!
//! Text arrives twice: as `stream_event` deltas while the model writes, then once more inside the
//! complete `assistant` message. The deltas are what the chat shows; a message's own text counts
//! only when no delta of that message came (an API error message is never streamed). Tool calls
//! come from the complete message, because only it carries the whole input; a tool's end is its
//! `tool_result` in the next `user` message, `is_error` when it failed (observed). Each call's
//! whole input comes from `calls`, what it gave back (an [`AgentEvent::Output`] before its
//! [`AgentEvent::ToolDone`]) from `results`.
//!
//! A sub-agent's lines carry the tool id of its `Agent` call as `parent_tool_use_id` (observed with
//! Claude Code 2.1.332): its tool calls become steps under that call, its text and thinking are not
//! the answer, and its failures are not the turn's. Its `SubagentHandback` call, which hands its
//! report back, is no step of its own: the report is the `Agent` call's output.
//!
//! A call Claude Code refuses by its own rules comes as `system/permission_denied` with the call's
//! id and the reason (`message`), then the call's `is_error` result (observed with 2.1.332; the
//! 2.1.304 line carries no `message`, so there the reason is the result's text). A result whose
//! permission decision is a `reject` without that line is refused too; the user's own no to a
//! request (`source` `user_reject`) is no refusal.
//!
//! Thinking streams as its own content block: `content_block_start` with a `thinking` (or
//! `redacted_thinking`) block, `thinking_delta`s with its text, `content_block_stop` with the same
//! index (the Messages API's streaming format; the probe recordings kept only the block's stop and
//! the `thinking_tokens` count). A model whose thinking is not shown sends the block without text.
//!
//! Observed with Claude Code 2.1.304: `system/init` arrives with the answer to each question (not
//! at start), so the session id is known from the first answer on; an interrupted turn ends with
//! a `result` whose `is_error` is true; a missing sign-in is an `assistant` message with
//! `error: "authentication_failed"` and a `result` with `is_error`.
//!
//! A failed turn's kind comes from the `error` value of its last `assistant` message (`rate_limit`,
//! `model_not_found`, `billing_error`, ...) and the `result`'s `terminal_reason`; a rejected
//! `rate_limit_event` says when the limit resets. Retries come as `system/api_retry`. These shapes
//! are the Agent SDK's documented ones (`https://code.claude.com/docs/en/agent-sdk/typescript`,
//! `.../agent-sdk/python`, `.../headless#handle-api-retries`), not recorded; the wire casing of
//! `resets_at` is not documented, so `resetsAt` counts too. An `error` value this version does not
//! know keeps the CLI's own words.

#![warn(clippy::string_slice, clippy::indexing_slicing)]

mod calls;
mod results;
#[cfg(test)]
pub(super) mod tests;

use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde_json::Value;

use crate::driver::AnswerText;
use crate::{AgentError, AgentEvent, AgentKind, StepKind, StepOutcome, ToolStep, Usage};

/// The tool a sub-agent hands its report back with (observed with Claude Code 2.1.332).
const HAND_BACK: &str = "SubagentHandback";

#[derive(Debug, Default)]
pub(crate) struct ClaudeStream {
    /// The checkout's path, cut from the front of tool paths.
    workdir: String,
    started: bool,
    /// The message the deltas belong to.
    current_message: Option<String>,
    /// Messages whose text already came as deltas.
    streamed: HashSet<String>,
    /// The content block index of the thinking block that is open.
    thinking_block: Option<u64>,
    text: AnswerText,
    /// The `error` value of the turn's last `assistant` message.
    last_error: Option<String>,
    /// When the usage limit resets (Unix seconds), from a rejected `rate_limit_event`.
    limit_resets_at: Option<u64>,
    interrupting: bool,
    /// Calls `system/permission_denied` refused, by id: whether their `Refused` was sent (`false`
    /// while the reason waits for the call's result).
    denied: HashMap<String, bool>,
    /// The ids of sub-agents' hand-back calls, whose results are no step's.
    hand_backs: HashSet<String>,
}

impl ClaudeStream {
    pub(crate) fn new(workdir: &str) -> Self {
        Self { workdir: workdir.to_owned(), ..Self::default() }
    }

    /// The host asked to stop the turn: its failing `result` is the end of the turn, not an error.
    pub(crate) fn interrupt_requested(&mut self) {
        self.interrupting = true;
    }

    /// Events for one stdout line, parsed. Lines not for this reader (hook and status notices)
    /// give nothing; a rate-limit update gives nothing either, but a rejected one keeps its reset
    /// time for the turn's failure.
    pub(crate) fn read(&mut self, message: &Value) -> Vec<AgentEvent> {
        // Messages of a sub-agent carry their parent's tool id; only the main thread answers.
        if let Some(parent) = message.get("parent_tool_use_id").and_then(Value::as_str) {
            return self.child_line(parent, message);
        }
        let mut events = Vec::new();
        match message.get("type").and_then(Value::as_str) {
            Some("system") => self.system(message, &mut events),
            Some("stream_event") => self.stream_event(message, &mut events),
            Some("assistant") => self.assistant(message, &mut events),
            Some("user") => self.tool_results(message, &mut events),
            Some("result") => self.result(message, &mut events),
            Some("rate_limit_event") => self.rate_limit(message),
            _ => {}
        }
        events
    }

    /// A line of the sub-agent whose `Agent` call is `parent`: its tool calls as steps under that
    /// call, their results; nothing else. It touches none of the turn's own state (the error, the
    /// text, the usage), so nothing the sub-agent does fails the turn.
    fn child_line(&mut self, parent: &str, message: &Value) -> Vec<AgentEvent> {
        let mut events = Vec::new();
        match message.get("type").and_then(Value::as_str) {
            Some("assistant") => {
                let blocks = message.pointer("/message/content").and_then(Value::as_array);
                let calls = blocks
                    .into_iter()
                    .flatten()
                    .filter(|block| block.get("type").and_then(Value::as_str) == Some("tool_use"));
                for call in calls {
                    if call.get("name").and_then(Value::as_str) == Some(HAND_BACK) {
                        self.hand_backs.insert(text_field(call, "id"));
                    } else {
                        events.push(AgentEvent::Tool(self.tool_step(call).under(parent)));
                    }
                }
            }
            Some("user") => self.tool_results(message, &mut events),
            _ => {}
        }
        events
    }

    fn system(&mut self, message: &Value, events: &mut Vec<AgentEvent>) {
        match message.get("subtype").and_then(Value::as_str) {
            Some("init") if !self.started => {
                self.started = true;
                events.push(AgentEvent::Started {
                    session_id: text_field(message, "session_id"),
                    model: text_field(message, "model"),
                });
            }
            Some("api_retry") => events.push(retrying(message)),
            Some("permission_denied") => {
                let id = text_field(message, "tool_use_id");
                let reason = ["message", "decision_reason"]
                    .iter()
                    .find_map(|key| message.get(key).and_then(Value::as_str));
                self.denied.insert(id.clone(), reason.is_some());
                if let Some(reason) = reason {
                    events.push(AgentEvent::Refused { id, reason: reason.to_owned() });
                }
            }
            _ => {}
        }
    }

    /// The end of each tool call a `user` message reports, from its `tool_result` blocks: the
    /// refusal its permission decision shows, what it gave back, then its end.
    fn tool_results(&mut self, message: &Value, events: &mut Vec<AgentEvent>) {
        for block in results::blocks(message) {
            let id = text_field(block, "tool_use_id");
            if self.hand_backs.remove(&id) {
                continue;
            }
            let refused = match self.denied.remove(&id) {
                Some(sent) => !sent,
                None => results::is_refused(message, &id),
            };
            if refused {
                let reason = results::content_text(block);
                events.push(AgentEvent::Refused { id: id.clone(), reason });
            }
            let output = results::output_of(message, block);
            events.push(AgentEvent::Output { id: id.clone(), output });
            let outcome =
                if results::is_error(block) { StepOutcome::Failed } else { StepOutcome::Ok };
            events.push(AgentEvent::ToolDone { id, outcome });
        }
    }

    /// Keeps the reset time of a rejected limit; any other status keeps nothing.
    fn rate_limit(&mut self, message: &Value) {
        let Some(info) = message.get("rate_limit_info") else { return };
        if info.get("status").and_then(Value::as_str) != Some("rejected") {
            return;
        }
        let resets_at = info.get("resets_at").or_else(|| info.get("resetsAt"));
        if let Some(resets_at) = resets_at.and_then(Value::as_u64) {
            self.limit_resets_at = Some(resets_at);
        }
    }

    fn stream_event(&mut self, message: &Value, events: &mut Vec<AgentEvent>) {
        let Some(event) = message.get("event") else { return };
        match event.get("type").and_then(Value::as_str) {
            Some("message_start") => {
                self.current_message =
                    event.pointer("/message/id").and_then(Value::as_str).map(str::to_owned);
            }
            Some("content_block_start") => {
                match event.pointer("/content_block/type").and_then(Value::as_str) {
                    Some("text") => self.text.new_block(),
                    Some("thinking" | "redacted_thinking") => {
                        self.thinking_block = event.get("index").and_then(Value::as_u64);
                        events.push(AgentEvent::Thinking(String::new()));
                    }
                    _ => {}
                }
            }
            Some("content_block_delta") => {
                match event.pointer("/delta/type").and_then(Value::as_str) {
                    Some("text_delta") => {
                        let text =
                            event.pointer("/delta/text").and_then(Value::as_str).unwrap_or("");
                        if text.is_empty() {
                            return;
                        }
                        if let Some(id) = &self.current_message {
                            self.streamed.insert(id.clone());
                        }
                        self.text.push(text, events);
                    }
                    Some("thinking_delta") => {
                        let text = event.pointer("/delta/thinking").and_then(Value::as_str);
                        if let Some(text) = text.filter(|text| !text.is_empty()) {
                            events.push(AgentEvent::Thinking(text.to_owned()));
                        }
                    }
                    _ => {}
                }
            }
            Some("content_block_stop") => {
                let index = event.get("index").and_then(Value::as_u64);
                if index.is_some() && index == self.thinking_block {
                    self.thinking_block = None;
                    events.push(AgentEvent::ThinkingDone);
                }
            }
            _ => {}
        }
    }

    fn assistant(&mut self, message: &Value, events: &mut Vec<AgentEvent>) {
        self.last_error = message.get("error").and_then(Value::as_str).map(str::to_owned);
        if self.last_error.is_some() {
            return;
        }
        let id = message.pointer("/message/id").and_then(Value::as_str).unwrap_or("");
        let was_streamed = self.streamed.contains(id);
        let blocks = message.pointer("/message/content").and_then(Value::as_array);
        for block in blocks.into_iter().flatten() {
            match block.get("type").and_then(Value::as_str) {
                Some("tool_use") => events.push(AgentEvent::Tool(self.tool_step(block))),
                Some("text") if !was_streamed => {
                    let text = block.get("text").and_then(Value::as_str).unwrap_or("");
                    self.text.new_block();
                    self.text.push(text, events);
                }
                _ => {}
            }
        }
    }

    fn result(&mut self, message: &Value, events: &mut Vec<AgentEvent>) {
        let failed = message.get("is_error").and_then(Value::as_bool).unwrap_or(false);
        if failed && !self.interrupting {
            events.push(AgentEvent::Failed(self.turn_error(message)));
        }
        events.push(AgentEvent::TurnDone(usage(message)));
        let started = self.started;
        *self = Self { workdir: std::mem::take(&mut self.workdir), started, ..Self::default() };
    }

    /// The failed turn's next step: by the last `assistant` error value, then by the `result`'s
    /// `terminal_reason`; anything this version does not know keeps the CLI's own words.
    fn turn_error(&self, message: &Value) -> AgentError {
        let result = message.get("result").and_then(Value::as_str).unwrap_or("").trim();
        let error = self.last_error.as_deref();
        if error == Some("authentication_failed") || result.contains("/login") {
            return AgentError::NotSignedIn(AgentKind::Claude);
        }
        let kind = AgentKind::Claude;
        let message_words = failure_words(message, result);
        let terminal_reason = message.get("terminal_reason").and_then(Value::as_str);
        let resets_at = self.limit_resets_at;
        match (error, terminal_reason) {
            (Some("rate_limit"), _) => {
                AgentError::UsageLimit { kind, resets_at, message: message_words }
            }
            (Some("model_not_found"), _) => {
                AgentError::ModelUnavailable { kind, message: message_words }
            }
            (Some("billing_error" | "account_on_hold" | "oauth_org_not_allowed"), _) => {
                AgentError::Account { kind, message: message_words }
            }
            (Some("overloaded"), _) => AgentError::Overloaded { kind, message: message_words },
            (_, Some("prompt_too_long")) => {
                AgentError::ContextFull { kind, message: message_words }
            }
            _ => AgentError::Turn(message_words),
        }
    }

    fn tool_step(&self, block: &Value) -> ToolStep {
        let tool = text_field(block, "name");
        let kind = StepKind::of_tool(&tool);
        let input = block.get("input").unwrap_or(&Value::Null);
        let workdir = Path::new(&self.workdir);
        let field = |key: &str| input.get(key).and_then(Value::as_str);
        let detail = match tool.as_str() {
            "Grep" => match (field("pattern"), field("path")) {
                (Some(pattern), Some(path)) => {
                    format!("{pattern} in {}", calls::relative(path, workdir))
                }
                (pattern, _) => pattern.unwrap_or("").to_owned(),
            },
            _ => ["command", "file_path", "path", "pattern", "url", "query"]
                .iter()
                .find_map(|key| field(key))
                .map(|value| calls::relative(value, workdir))
                .unwrap_or_default(),
        };
        let input = calls::input_of(&tool, input, workdir);
        ToolStep::new(text_field(block, "id"), tool, kind, &detail).with_input(input)
    }
}

/// A failed `result`'s own words: its text (`result`, trimmed), else its joined `errors`, else its
/// subtype.
fn failure_words(message: &Value, result: &str) -> String {
    let errors: Vec<&str> = message
        .get("errors")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if !result.is_empty() {
        result.to_owned()
    } else if !errors.is_empty() {
        errors.join("; ")
    } else {
        text_field(message, "subtype")
    }
}

/// A `system/api_retry` message: numbers that are missing or not numbers stay unknown.
fn retrying(message: &Value) -> AgentEvent {
    let number = |key: &str| message.get(key).and_then(Value::as_u64);
    let small = |key: &str| number(key).and_then(|value| u32::try_from(value).ok());
    AgentEvent::Retrying {
        attempt: small("attempt"),
        of: small("max_retries"),
        delay_ms: number("retry_delay_ms"),
        reason: text_field(message, "error"),
    }
}

fn usage(result: &Value) -> Usage {
    let count = |key: &str| result.pointer(&format!("/usage/{key}")).and_then(Value::as_u64);
    Usage {
        input: count("input_tokens").unwrap_or(0),
        output: count("output_tokens").unwrap_or(0),
        cache_read: count("cache_read_input_tokens").unwrap_or(0),
        cache_write: count("cache_creation_input_tokens").unwrap_or(0),
    }
}

fn text_field(value: &Value, key: &str) -> String {
    value.get(key).and_then(Value::as_str).unwrap_or("").to_owned()
}
