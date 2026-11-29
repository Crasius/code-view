//! The pure half of the Codex app-server protocol: the parameters this crate sends and what the
//! server's notifications, requests and model pages mean. The shapes follow the schema that
//! `codex app-server generate-json-schema` writes (codex-cli 0.163.0).
//!
//! Text streams as `item/agentMessage/delta`; an agent message whose deltas never came counts
//! once it completes. One turn can hold several agent messages (a short "I'll look at ..." first,
//! the answer last), so each further message starts a new paragraph. Token counts arrive as
//! running thread totals (`thread/tokenUsage/updated`); a turn's usage is the difference between
//! the totals at its start and at its end.
//!
//! A tool item starts with `item/started` and ends with `item/completed`, whose `status` says
//! `failed` (a command that exited non-zero, observed) or `declined`; what each item shows is in
//! `items.rs`. A command Codex could not
//! start at all (its sandbox failed) fails the same way; the turn then ends with a
//! [`AgentEvent::Failed`] that says what to do, since its other commands fail alike. Reasoning is a `reasoning`
//! item: its summary streams as `item/reasoning/summaryTextDelta`, raw reasoning (where the model
//! shares it) as `item/reasoning/textDelta` (the schema; no recording has one yet).
//!
//! While Codex retries a request it sends `error` notifications with `willRetry: true` and its
//! words ("Reconnecting... 2/5", observed); each is an [`AgentEvent::Retrying`]. What a failed
//! turn means is in `failure.rs`.

#![warn(clippy::string_slice, clippy::indexing_slicing)]

use std::collections::HashSet;

use serde_json::{Map, Value, json};

use super::failure::{not_started_error, not_started_reason, turn_error};
use super::items::{self, FileChanges};
use crate::driver::AnswerText;
use crate::{AccessMode, AgentEvent, ModelInfo, Usage};

/// What a session's thread starts with.
#[derive(Debug, Clone)]
pub(crate) struct ThreadSetup {
    pub(crate) workdir: String,
    pub(crate) model: Option<String>,
    pub(crate) brief: String,
    /// The thread to continue instead of starting one.
    pub(crate) resume: Option<String>,
    pub(crate) access: AccessMode,
}

/// The sandbox an Auto thread asks for: Codex's own Auto preset, writes in the workspace (the
/// documentation's preset; the value from the protocol source's `SandboxMode`).
pub(crate) const AUTO_SANDBOX: &str = "workspace-write";
/// The approval policy an Auto thread asks for: the model asks when it needs more than the
/// sandbox gives (the protocol source's `AskForApproval`).
pub(crate) const AUTO_APPROVAL: &str = "on-request";

/// `thread/start` (or `thread/resume` with [`ThreadSetup::resume`]) parameters, per access, with
/// the brief as developer instructions. A resume sends the same sandbox and approval policy:
/// without them Codex restores the thread's stored ones, and a switched mode would not take
/// (protocol source, `thread_processor.rs`). Neither mode sends `approvalsReviewer`: the user's
/// config or Codex's default decides who answers.
///
/// - Read only: a read-only sandbox, no approvals, and the config overrides that switch off every
///   MCP server in `mcp_servers` (the effective config's names), the apps and plugins (which bring
///   their own MCP servers) and hooks, the user's and the repository's.
/// - Auto: [`AUTO_SANDBOX`] and [`AUTO_APPROVAL`], with the user's own MCP servers, apps, plugins
///   and hooks; what Codex asks becomes a request for the user (`asks.rs`).
///
/// Both set `project_doc_max_bytes` to 0, which makes Codex load no project instructions, so the
/// checkout's AGENTS.md stays out (protocol source, `agents_md.rs`; NOT-VERIFIED live).
///
/// On Windows both also prefer the MXC sandbox (`features.prefer_mxc`). The elevated sandbox, the
/// usual `windows.sandbox` choice, runs a setup refresh before every command that re-grants read
/// access on Codex's runtime files under `%LOCALAPPDATA%\OpenAI\Codex`; one file it cannot change
/// fails every command of the session with `setup refresh had errors` (observed, read-only). MXC
/// needs no setup and still denies writes to the checkout, the user's profile and their temp
/// folder, and network access; a command writes only to the temp folder of its own app container
/// (observed, read-only). Where MXC is unavailable Codex keeps the configured sandbox. Whether
/// workspace-write needs it is not verified; Auto keeps it so the observed failure cannot return.
pub(crate) fn thread_params(setup: &ThreadSetup, mcp_servers: &[String]) -> Value {
    let mut overrides = Map::new();
    overrides.insert("project_doc_max_bytes".to_owned(), json!(0));
    if cfg!(windows) {
        overrides.insert("features.prefer_mxc".to_owned(), Value::Bool(true));
    }
    let (sandbox, approval) = match setup.access {
        AccessMode::ReadOnly => {
            for feature in ["apps", "plugins", "hooks"] {
                overrides.insert(format!("features.{feature}"), Value::Bool(false));
            }
            for name in mcp_servers {
                overrides.insert(format!("mcp_servers.{name}.enabled"), Value::Bool(false));
            }
            ("read-only", "never")
        }
        AccessMode::Auto => (AUTO_SANDBOX, AUTO_APPROVAL),
    };
    let mut params = Map::new();
    params.insert("cwd".to_owned(), json!(setup.workdir));
    params.insert("sandbox".to_owned(), json!(sandbox));
    params.insert("approvalPolicy".to_owned(), json!(approval));
    params.insert("developerInstructions".to_owned(), json!(setup.brief));
    params.insert("config".to_owned(), Value::Object(overrides));
    with_optional(
        &mut params,
        &[("model", setup.model.as_deref()), ("threadId", setup.resume.as_deref())],
    );
    Value::Object(params)
}

/// `turn/start` parameters for one question.
pub(crate) fn turn_params(thread_id: &str, text: &str, effort: Option<&str>) -> Value {
    let mut params = Map::new();
    params.insert("threadId".to_owned(), json!(thread_id));
    params.insert("input".to_owned(), json!([{"type": "text", "text": text}]));
    with_optional(&mut params, &[("effort", effort)]);
    Value::Object(params)
}

/// Adds the present values of `fields` to `params`.
fn with_optional(params: &mut Map<String, Value>, fields: &[(&str, Option<&str>)]) {
    for (key, value) in fields {
        if let Some(value) = value {
            params.insert((*key).to_owned(), Value::String((*value).to_owned()));
        }
    }
}

/// The MCP server names in a `config/read` result.
pub(crate) fn mcp_server_names(config_read: &Value) -> Vec<String> {
    config_read
        .pointer("/config/mcp_servers")
        .and_then(Value::as_object)
        .map(|servers| servers.keys().cloned().collect())
        .unwrap_or_default()
}

/// True when an `account/read` result says the CLI needs a sign-in it does not have.
pub(crate) fn needs_sign_in(account_read: &Value) -> bool {
    let has_account = account_read.get("account").is_some_and(|account| !account.is_null());
    let requires = account_read.get("requiresOpenaiAuth").and_then(Value::as_bool).unwrap_or(false);
    requires && !has_account
}

/// The visible models of one `model/list` page and the cursor of the next page.
pub(crate) fn model_page(result: &Value) -> (Vec<ModelInfo>, Option<String>) {
    let models = result
        .get("data")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|model| !model.get("hidden").and_then(Value::as_bool).unwrap_or(false))
        .map(|model| {
            let field = |key: &str| model.get(key).and_then(Value::as_str).unwrap_or("").to_owned();
            let efforts = model.get("supportedReasoningEfforts").and_then(Value::as_array);
            ModelInfo {
                id: field("model"),
                display_name: field("displayName"),
                description: field("description"),
                is_default: model.get("isDefault").and_then(Value::as_bool).unwrap_or(false),
                efforts: efforts
                    .into_iter()
                    .flatten()
                    .filter_map(|effort| effort.get("reasoningEffort").and_then(Value::as_str))
                    .map(str::to_owned)
                    .collect(),
            }
        })
        .filter(|model| !model.id.is_empty())
        .collect();
    let cursor = result.get("nextCursor").and_then(Value::as_str).map(str::to_owned);
    (models, cursor)
}

/// The answer to a server request: every approval is declined, a question gets no answer, and
/// anything else is not supported. `None` for a request this crate does not know.
pub(crate) fn decline(method: &str) -> Option<Value> {
    let result = match method {
        "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
            json!({"decision": "decline"})
        }
        "execCommandApproval" | "applyPatchApproval" => json!({"decision": "denied"}),
        "item/permissions/requestApproval" => json!({"permissions": {}}),
        "mcpServer/elicitation/request" => json!({"action": "decline"}),
        "item/tool/requestUserInput" => json!({"answers": {}}),
        _ => return None,
    };
    Some(result)
}

/// Reads one thread's notifications into events, turn by turn.
#[derive(Debug, Default)]
pub(crate) struct TurnReader {
    thread_id: String,
    /// The thread's token totals now and when the running turn started.
    total: Usage,
    at_turn_start: Usage,
    /// Agent messages whose text already came as deltas.
    streamed: HashSet<String>,
    text: AnswerText,
    /// Why Codex could not start a command of the running turn, the first time it could not.
    not_started: Option<String>,
    /// The file changes started and not completed, for the approvals that name them.
    changes: FileChanges,
}

impl TurnReader {
    pub(crate) fn new(thread_id: &str) -> Self {
        Self { thread_id: thread_id.to_owned(), ..Self::default() }
    }

    pub(crate) fn thread_id(&self) -> &str {
        &self.thread_id
    }

    /// The file changes of the running items.
    pub(crate) fn changes(&self) -> &FileChanges {
        &self.changes
    }

    pub(crate) fn notification(&mut self, method: &str, params: &Value) -> Vec<AgentEvent> {
        let other_thread = params
            .get("threadId")
            .and_then(Value::as_str)
            .is_some_and(|thread| thread != self.thread_id);
        if other_thread {
            return Vec::new();
        }
        let mut events = Vec::new();
        let item = params.get("item").unwrap_or(&Value::Null);
        let item_type = item.get("type").and_then(Value::as_str).unwrap_or("");
        match method {
            "turn/started" => self.turn_started(),
            "item/started" if item_type == "agentMessage" => self.text.new_block(),
            "item/started" if item_type == "reasoning" => {
                events.push(AgentEvent::Thinking(String::new()));
            }
            "item/started" => {
                self.changes.started(item);
                events.extend(items::step(item).map(AgentEvent::Tool));
            }
            "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" => {
                let delta = params.get("delta").and_then(Value::as_str).unwrap_or("");
                if !delta.is_empty() {
                    events.push(AgentEvent::Thinking(delta.to_owned()));
                }
            }
            "item/fileChange/patchUpdated" => self.changes.updated(params),
            "item/reasoning/summaryPartAdded" => {
                events.push(AgentEvent::Thinking("\n\n".to_owned()));
            }
            "item/completed" if item_type == "reasoning" => events.push(AgentEvent::ThinkingDone),
            "item/agentMessage/delta" => {
                let delta = params.get("delta").and_then(Value::as_str).unwrap_or("");
                if let Some(id) = params.get("itemId").and_then(Value::as_str) {
                    self.streamed.insert(id.to_owned());
                }
                self.text.push(delta, &mut events);
            }
            "item/completed" if item_type == "agentMessage" => {
                let id = item.get("id").and_then(Value::as_str).unwrap_or("");
                if !self.streamed.contains(id) {
                    let text = item.get("text").and_then(Value::as_str).unwrap_or("");
                    self.text.push(text, &mut events);
                }
            }
            "item/completed" => {
                if self.not_started.is_none() {
                    self.not_started = not_started_reason(item).map(str::to_owned);
                }
                self.changes.completed(item);
                events.extend(items::done(item));
            }
            // A failure Codex gives up on arrives again with `turn/completed`.
            "error" if params.get("willRetry").and_then(Value::as_bool) == Some(true) => {
                let reason = params.pointer("/error/message").and_then(Value::as_str);
                events.push(AgentEvent::Retrying {
                    attempt: None,
                    of: None,
                    delay_ms: None,
                    reason: reason.unwrap_or("").to_owned(),
                });
            }
            "thread/tokenUsage/updated" => {
                if let Some(total) = params.pointer("/tokenUsage/total") {
                    self.total = usage(total);
                }
            }
            "turn/completed" => events.extend(self.turn_completed(params)),
            _ => {}
        }
        events
    }

    fn turn_started(&mut self) {
        self.at_turn_start = self.total;
        self.streamed.clear();
        self.text = AnswerText::default();
        self.not_started = None;
        self.changes = FileChanges::default();
    }

    /// The end of the turn: its failure, if any, then its usage.
    fn turn_completed(&mut self, params: &Value) -> Vec<AgentEvent> {
        let mut events = Vec::new();
        let turn = params.get("turn").unwrap_or(&Value::Null);
        let not_started = self.not_started.take();
        if turn.get("status").and_then(Value::as_str) == Some("failed") {
            let error = turn.get("error").unwrap_or(&Value::Null);
            events.push(AgentEvent::Failed(turn_error(error)));
        } else if let Some(reason) = not_started {
            events.push(AgentEvent::Failed(not_started_error(&reason)));
        }
        events.push(AgentEvent::TurnDone(difference(self.total, self.at_turn_start)));
        events
    }
}

fn usage(breakdown: &Value) -> Usage {
    let count = |key: &str| breakdown.get(key).and_then(Value::as_u64).unwrap_or(0);
    Usage {
        input: count("inputTokens"),
        output: count("outputTokens"),
        cache_read: count("cachedInputTokens"),
        cache_write: count("cacheWriteInputTokens"),
    }
}

fn difference(now: Usage, before: Usage) -> Usage {
    Usage {
        input: now.input.saturating_sub(before.input),
        output: now.output.saturating_sub(before.output),
        cache_read: now.cache_read.saturating_sub(before.cache_read),
        cache_write: now.cache_write.saturating_sub(before.cache_write),
    }
}
