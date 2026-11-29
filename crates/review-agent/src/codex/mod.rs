//! Codex in its app-server mode: `codex app-server`, JSON-RPC over stdio, one process per session.
//!
//! A session sets itself up before the first question: `initialize` and `initialized`, then
//! `account/read` (a missing sign-in ends the session at once instead of a turn that retries for
//! seconds against a 401), `config/read` with its layers (the MCP server names to switch off, and
//! the checkout check), and `thread/start` or `thread/resume`. Each question is a `turn/start`;
//! `turn/interrupt` stops one.
//!
//! The session follows its access ([`crate::AccessMode`]; the thread's parameters per mode are in
//! `protocol.rs`):
//!
//! - Read only: a read-only sandbox without approvals, without the user's MCP servers, apps,
//!   plugins and hooks, and without the hosts' access tokens in the environment. Every request the
//!   server makes is declined at once; the user sees none of them.
//! - Auto: Codex's workspace-write sandbox, which asks when it needs more, with the user's own
//!   setup and environment. What it asks becomes a request for the user (`asks.rs`); a request this
//!   version cannot answer gets an error reply and a notice, so nothing is declined unseen.
//!
//! Neither mode loads the checkout's own AGENTS.md (`project_doc_max_bytes` 0) or `.codex` folder,
//! and the session stops before it reports itself started when Codex says it loaded either
//! (`checkout_check.rs`). All of it follows the protocol source; NOT-VERIFIED live.

mod asks;
mod checkout_check;
mod failure;
mod items;
mod protocol;

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::driver::{Launch, Protocol, Reaction};
use crate::process::{self, AgentProcess, Env};
use crate::{
    AccessMode, AgentCli, AgentError, AgentEvent, AgentKind, AskAnswer, ModelInfo, SessionConfig,
};
use asks::Asks;
use protocol::{ThreadSetup, TurnReader};

/// How long the server may take to list its models.
const MODELS_TIMEOUT: Duration = Duration::from_secs(30);
/// Not a JSON-RPC method the server knows how to be answered for.
const METHOD_NOT_FOUND: i64 = -32601;

pub(crate) fn launch(config: &SessionConfig) -> Launch {
    let command = process::command(
        &config.cli.program,
        ["app-server"],
        &config.workdir,
        env_of(config.access),
    );
    Launch { command, protocol: Box::new(CodexProtocol::new(config)), temporary_file: None }
}

/// The session's environment: the user's own in Auto, without the hosts' tokens in Read only.
fn env_of(access: AccessMode) -> Env {
    match access {
        AccessMode::ReadOnly => Env::WithoutHostTokens,
        AccessMode::Auto => Env::AsIs,
    }
}

fn initialize_params() -> Value {
    let version = env!("CARGO_PKG_VERSION");
    json!({"clientInfo": {"name": "codeview", "title": "CodeView", "version": version}})
}

fn interrupt_params(thread_id: &str, turn_id: &str) -> Value {
    json!({"threadId": thread_id, "turnId": turn_id})
}

/// What an answer with this id belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Request {
    Initialize,
    Account,
    Config,
    Thread,
    Turn,
    Interrupt,
}

#[derive(Debug, PartialEq, Eq)]
enum Turn {
    Idle,
    /// `turn/start` is out; the turn's id comes with its answer.
    Starting {
        interrupt_due: bool,
    },
    Running {
        id: String,
    },
}

struct CodexProtocol {
    setup: ThreadSetup,
    effort: Option<String>,
    next_id: u64,
    waiting: HashMap<u64, Request>,
    /// The thread's reader, once `thread/start` answered.
    thread: Option<TurnReader>,
    turn: Turn,
    /// The requests that wait for the user (Auto only).
    asks: Asks,
    /// The checkout's spellings, which no loaded file may lie under.
    checkout: Vec<PathBuf>,
}

impl CodexProtocol {
    fn new(config: &SessionConfig) -> Self {
        let setup = ThreadSetup {
            workdir: config.workdir.to_string_lossy().into_owned(),
            model: config.pick.model.clone(),
            brief: config.brief.clone(),
            resume: config.resume.clone(),
            access: config.access,
        };
        Self {
            setup,
            effort: config.pick.effort.clone(),
            next_id: 0,
            waiting: HashMap::new(),
            thread: None,
            turn: Turn::Idle,
            asks: Asks::default(),
            checkout: checkout_check::roots(&config.workdir),
        }
    }

    fn request(&mut self, kind: Request, method: &str, params: Value) -> Value {
        self.next_id += 1;
        self.waiting.insert(self.next_id, kind);
        let message: Map<String, Value> = [
            ("id".to_owned(), json!(self.next_id)),
            ("method".to_owned(), json!(method)),
            ("params".to_owned(), params),
        ]
        .into_iter()
        .collect();
        Value::Object(message)
    }

    /// The next step after the answer to `kind`.
    fn answer(&mut self, kind: Request, message: &Value) -> Reaction {
        let error = message.get("error").map(|error| {
            let words = error.get("message").and_then(Value::as_str).unwrap_or("request failed");
            words.to_owned()
        });
        let result = message.get("result").unwrap_or(&Value::Null);
        let mut reaction = Reaction::default();
        match (kind, error) {
            (Request::Interrupt, _) => {}
            (Request::Turn, Some(words)) => {
                self.turn = Turn::Idle;
                reaction.events = vec![
                    AgentEvent::Failed(AgentError::Turn(words)),
                    AgentEvent::TurnDone(crate::Usage::default()),
                ];
            }
            (Request::Turn, None) => {
                let id =
                    result.pointer("/turn/id").and_then(Value::as_str).unwrap_or("").to_owned();
                if self.turn == (Turn::Starting { interrupt_due: true })
                    && let Some(reader) = &self.thread
                {
                    let params = interrupt_params(reader.thread_id(), &id);
                    reaction.send.push(self.request(Request::Interrupt, "turn/interrupt", params));
                }
                self.turn = Turn::Running { id };
            }
            // A config that cannot be read reports no layers: Read only goes on without (only the
            // user's MCP servers stay on), Auto stops.
            (Request::Config, _) => {
                let access = self.setup.access;
                if let Err(error) = checkout_check::config_layers(result, &self.checkout, access) {
                    reaction.events.push(AgentEvent::Failed(error));
                    reaction.close = true;
                    return reaction;
                }
                let params =
                    protocol::thread_params(&self.setup, &protocol::mcp_server_names(result));
                let method =
                    if self.setup.resume.is_some() { "thread/resume" } else { "thread/start" };
                reaction.send.push(self.request(Request::Thread, method, params));
            }
            (Request::Initialize | Request::Account | Request::Thread, Some(words)) => {
                reaction.events.push(AgentEvent::Failed(AgentError::Turn(words)));
                reaction.close = true;
            }
            (Request::Initialize, None) => {
                reaction.send.push(json!({"method": "initialized"}));
                reaction.send.push(self.request(Request::Account, "account/read", json!({})));
            }
            (Request::Account, None) if protocol::needs_sign_in(result) => {
                reaction.events.push(AgentEvent::Failed(AgentError::NotSignedIn(AgentKind::Codex)));
                reaction.close = true;
            }
            (Request::Account, None) => {
                let params = json!({"cwd": self.setup.workdir, "includeLayers": true});
                reaction.send.push(self.request(Request::Config, "config/read", params));
            }
            (Request::Thread, None) => {
                let access = self.setup.access;
                let checked = checkout_check::instruction_sources(result, &self.checkout, access);
                if let Err(error) = checked {
                    reaction.events.push(AgentEvent::Failed(error));
                    reaction.close = true;
                    return reaction;
                }
                let thread_id = result.pointer("/thread/id").and_then(Value::as_str).unwrap_or("");
                let model = result.get("model").and_then(Value::as_str).unwrap_or("");
                reaction.events.push(AgentEvent::Started {
                    session_id: thread_id.to_owned(),
                    model: model.to_owned(),
                });
                if access == AccessMode::Auto {
                    reaction.events.extend(asks::access_notice(result));
                }
                self.thread = Some(TurnReader::new(thread_id));
            }
        }
        reaction
    }

    /// A request of the server `message` with `method` and `id`. Read only declines it at once;
    /// Auto shows it to the user, or, for a method this version cannot show, gives the decline (a
    /// legacy approval) or the error reply and tells the user which of the two went out.
    fn server_request(&mut self, message: &Value, method: &str, id: &Value) -> Reaction {
        if self.setup.access == AccessMode::Auto {
            let changes = self.thread.as_ref().map(TurnReader::changes);
            if let Some(ask) = self.asks.request(message, changes) {
                return Reaction { events: vec![AgentEvent::Asks(ask)], ..Reaction::default() };
            }
        }
        let (reply, notice): (Value, fn(&Value, &str) -> AgentEvent) = match protocol::decline(
            method,
        ) {
            Some(result) => (json!({"id": id, "result": result}), asks::declined),
            None => (
                json!({"id": id, "error": {"code": METHOD_NOT_FOUND, "message": format!("CodeView does not support {method}")}}),
                asks::unanswerable,
            ),
        };
        let events = match self.setup.access {
            AccessMode::ReadOnly => Vec::new(),
            AccessMode::Auto => vec![notice(message, method)],
        };
        Reaction { events, send: vec![reply], close: false }
    }
}

impl Protocol for CodexProtocol {
    fn opening(&mut self) -> Vec<Value> {
        vec![self.request(Request::Initialize, "initialize", initialize_params())]
    }

    fn is_ready(&self) -> bool {
        self.thread.is_some() && self.turn == Turn::Idle
    }

    fn prompt(&mut self, text: &str) -> Vec<Value> {
        let Some(reader) = &self.thread else { return Vec::new() };
        let params = protocol::turn_params(reader.thread_id(), text, self.effort.as_deref());
        self.turn = Turn::Starting { interrupt_due: false };
        vec![self.request(Request::Turn, "turn/start", params)]
    }

    /// The open requests' answers go first, so the turn is not left waiting on them.
    fn interrupt(&mut self) -> Vec<Value> {
        let mut lines = self.asks.on_interrupt();
        match &self.turn {
            Turn::Idle => {}
            Turn::Starting { .. } => self.turn = Turn::Starting { interrupt_due: true },
            Turn::Running { id } => {
                if let Some(reader) = &self.thread {
                    let params = interrupt_params(reader.thread_id(), id);
                    lines.push(self.request(Request::Interrupt, "turn/interrupt", params));
                }
            }
        }
        lines
    }

    fn read(&mut self, line: &str) -> Reaction {
        let Ok(message) = serde_json::from_str::<Value>(line) else { return Reaction::default() };
        let method = message.get("method").and_then(Value::as_str);
        let id = message.get("id");
        match (method, id) {
            (Some(method), Some(id)) => self.server_request(&message, method, id),
            (Some("serverRequest/resolved"), None) => {
                let request_id = message.pointer("/params/requestId").unwrap_or(&Value::Null);
                let ended = self.asks.resolved(request_id).map(|id| AgentEvent::AskEnded { id });
                Reaction { events: ended.into_iter().collect(), ..Reaction::default() }
            }
            (Some(method), None) => {
                let params = message.get("params").unwrap_or(&Value::Null);
                let events = match &mut self.thread {
                    Some(reader) => reader.notification(method, params),
                    None => Vec::new(),
                };
                if events.iter().any(|event| matches!(event, AgentEvent::TurnDone(_))) {
                    self.turn = Turn::Idle;
                }
                Reaction { events, ..Reaction::default() }
            }
            (None, Some(id)) => {
                let kind = id.as_u64().and_then(|id| self.waiting.remove(&id));
                kind.map(|kind| self.answer(kind, &message)).unwrap_or_default()
            }
            (None, None) => Reaction::default(),
        }
    }

    fn answer_ask(&mut self, id: &str, answer: &AskAnswer) -> Vec<Value> {
        self.asks.answer(id, answer)
    }

    fn open_asks(&self) -> usize {
        self.asks.open_count()
    }

    fn take_open_asks(&mut self) -> Vec<String> {
        self.asks.take_open()
    }
}

/// The visible models from `model/list`, all pages, in the server's order (newest first).
pub(crate) async fn list_models(cli: &AgentCli) -> Result<Vec<ModelInfo>, AgentError> {
    let command = process::command(
        &cli.program,
        ["app-server"],
        &std::env::temp_dir(),
        Env::WithoutHostTokens,
    );
    let agent = AgentProcess::spawn(command)?;
    agent.exchange(MODELS_TIMEOUT, "the model list", all_models).await
}

/// Every model page, as an [`AgentProcess::exchange`].
async fn all_models(agent: &mut AgentProcess) -> Result<Vec<ModelInfo>, Option<AgentError>> {
    let initialize = json!({"id": 0, "method": "initialize", "params": initialize_params()});
    agent.send(&initialize).await.map_err(|_| None)?;
    let mut models = Vec::new();
    let mut page = 0;
    while let Some(line) = agent.next_line().await {
        let Ok(message) = serde_json::from_str::<Value>(&line) else { continue };
        if message.get("method").is_some() {
            continue;
        }
        if let Some(error) = message.get("error") {
            let words = error.get("message").and_then(Value::as_str).unwrap_or("model/list failed");
            return Err(Some(AgentError::Protocol(words.to_owned())));
        }
        let result = message.get("result").unwrap_or(&Value::Null);
        let cursor = if message.get("id").and_then(Value::as_u64) == Some(0) {
            agent.send(&json!({"method": "initialized"})).await.map_err(|_| None)?;
            None
        } else {
            let (listed, cursor) = protocol::model_page(result);
            models.extend(listed);
            match cursor {
                Some(cursor) => Some(cursor),
                None => return Ok(models),
            }
        };
        page += 1;
        agent
            .send(&json!({"id": page, "method": "model/list", "params": {"cursor": cursor}}))
            .await
            .map_err(|_| None)?;
    }
    Err(Some(AgentError::Protocol("the CLI ended before it listed its models".to_owned())))
}

#[cfg(test)]
mod tests;
