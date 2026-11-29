//! Claude Code in its SDK mode: `claude -p` with stream-json on stdin and stdout, one process per
//! session, questions as `user` messages and the interrupt as a `control_request`.
//!
//! The session's access ([`AccessMode`]) sets the command line and the environment:
//!
//! - Read only is isolated: `--restricted` ignores the user's, the project's and the local
//!   settings files (so no hooks and no permission rules from a pull request run) and keeps the
//!   sign-in; `--strict-mcp-config` loads no MCP server; `--tools` leaves Read, Grep, Glob and
//!   Bash, and `--permission-mode dontAsk` refuses without a prompt every call Claude Code's own
//!   read-only check does not pass. That check alone decides Bash: no `--allowedTools` rule
//!   goes along. Observed on Claude Code 2.1.332: the check runs plain `git log`, `diff`, `show`,
//!   `blame`, `grep`, `status`, `cat`, `ls` and the like without any rule, and refuses writes,
//!   the network, `$(...)` and `git -C`. A rule on a git subcommand (`Bash(git log:*)`) let every
//!   option of that command through, its write and program options too: with the five rules this
//!   module once passed, `git log --output=<file>` and `git diff --output=<file>` wrote files into
//!   the checkout and `git grep --open-files-in-pager=<program>` started a program, all in Read
//!   only; without them all three were refused. So no rule comes back without a live probe of
//!   what it lets through. The price, also observed: `git diff -w`, `-U<n>`, `--color=...`,
//!   `git log -L` and `git ls-tree` are refused; the brief's access guide says so. The CLI
//!   starts without the hosts' access tokens, and the few requests it still sends are refused
//!   (`asks`).
//! - Auto is the CLI's own auto mode (`--permission-mode auto`) with the user's own settings, MCP
//!   servers, hooks and environment, host tokens included: no lock against the host. What the
//!   mode still asks comes to the host (`--permission-prompt-tool stdio`) and the user answers it.
//!
//! In both modes the settings of the pull request's checkout never load: Read only loads no
//! settings file, and Auto's `--setting-sources user` loads only the user's. The brief goes in a
//! file because a Windows command line holds at most 32,767 characters.
//!
//! Each stdout line is parsed once: the CLI's requests to the host go to `asks`, every other line
//! to the stream reader (`stream`).

mod asks;
mod stream;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::process::Command as ProcessCommand;

use crate::driver::{Launch, Protocol, Reaction};
use crate::process::{self, AgentProcess, Env};
use crate::{AccessMode, AgentCli, AgentError, AgentEvent, AskAnswer, ModelInfo, SessionConfig};
use asks::{Asks, Seen};
use stream::ClaudeStream;

/// SDK mode: one stream-json message per line on stdin and stdout.
const MACHINE_MODE: [&str; 6] =
    ["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose"];
/// Read only's isolation from the module doc: no settings files and no MCP servers. The model
/// list runs with it too.
const ISOLATED: [&str; 2] = ["--restricted", "--strict-mcp-config"];
/// The tools a Read only session gets: reading files and the commands Claude Code's own
/// read-only check passes.
const TOOLS: &str = "Read,Grep,Glob,Bash";
/// Auto from the module doc: the CLI's auto mode with only the user's settings, asking the host.
const AUTO: [&str; 6] =
    ["--setting-sources", "user", "--permission-mode", "auto", "--permission-prompt-tool", "stdio"];
/// How long the CLI may take to answer `initialize` with its models.
const MODELS_TIMEOUT: Duration = Duration::from_secs(30);
/// The documented `--model` aliases, for a CLI whose `initialize` lists no models.
const ALIASES: [(&str, &str); 4] =
    [("haiku", "Haiku"), ("sonnet", "Sonnet"), ("opus", "Opus"), ("fable", "Fable")];

/// Makes each session's brief file name unique within this process.
static BRIEF_COUNTER: AtomicU64 = AtomicU64::new(0);

pub(crate) async fn launch(config: &SessionConfig) -> Result<Launch, AgentError> {
    let brief_file = write_brief(&config.brief).await?;
    let command = session_command(config, &brief_file);
    let protocol = ClaudeProtocol::new(&config.workdir.to_string_lossy(), config.access);
    Ok(Launch { command, protocol: Box::new(protocol), temporary_file: Some(brief_file) })
}

/// The session's process, not started: its command line and its environment.
fn session_command(config: &SessionConfig, brief_file: &Path) -> ProcessCommand {
    let args = args(config, brief_file);
    process::command(&config.cli.program, args, &config.workdir, env_of(config.access))
}

/// Read only keeps the hosts' access tokens from the CLI; Auto runs with the user's environment.
fn env_of(access: AccessMode) -> Env {
    match access {
        AccessMode::ReadOnly => Env::WithoutHostTokens,
        AccessMode::Auto => Env::AsIs,
    }
}

/// The command line of a session; the brief is in `brief_file`.
pub(crate) fn args(config: &SessionConfig, brief_file: &Path) -> Vec<OsString> {
    let mut args: Vec<OsString> = MACHINE_MODE.map(OsString::from).to_vec();
    args.push(OsString::from("--include-partial-messages"));
    let choices = [
        ("--model", config.pick.model.as_deref()),
        ("--effort", config.pick.effort.as_deref()),
        ("--resume", config.resume.as_deref()),
    ];
    for (flag, value) in choices {
        if let Some(value) = value {
            args.extend([OsString::from(flag), OsString::from(value)]);
        }
    }
    match config.access {
        AccessMode::ReadOnly => {
            args.extend(ISOLATED.map(OsString::from));
            args.extend(["--tools", TOOLS, "--permission-mode", "dontAsk"].map(OsString::from));
        }
        AccessMode::Auto => args.extend(AUTO.map(OsString::from)),
    }
    args.push(OsString::from("--append-system-prompt-file"));
    args.push(brief_file.as_os_str().to_owned());
    args
}

/// The model list's command line: the machine mode, Read only's isolation, no session file.
fn models_args() -> Vec<&'static str> {
    MACHINE_MODE.into_iter().chain(ISOLATED).chain(["--no-session-persistence"]).collect()
}

/// Writes the brief to a file of its own in the temp folder; the session removes it at the end.
async fn write_brief(brief: &str) -> Result<PathBuf, AgentError> {
    let dir = std::env::temp_dir().join("codeview-assistant");
    let number = BRIEF_COUNTER.fetch_add(1, Ordering::Relaxed);
    let file = dir.join(format!("brief-{}-{number}.md", std::process::id()));
    let written = async {
        tokio::fs::create_dir_all(&dir).await?;
        tokio::fs::write(&file, brief).await
    };
    written
        .await
        .map_err(|error| AgentError::Spawn(format!("could not write the brief: {error}")))?;
    Ok(file)
}

struct ClaudeProtocol {
    stream: ClaudeStream,
    asks: Asks,
    turn_running: bool,
    interrupts: u64,
}

impl ClaudeProtocol {
    fn new(workdir: &str, access: AccessMode) -> Self {
        Self {
            stream: ClaudeStream::new(workdir),
            asks: Asks::new(access),
            turn_running: false,
            interrupts: 0,
        }
    }
}

impl Protocol for ClaudeProtocol {
    fn opening(&mut self) -> Vec<Value> {
        Vec::new()
    }

    fn is_ready(&self) -> bool {
        !self.turn_running
    }

    fn prompt(&mut self, text: &str) -> Vec<Value> {
        self.turn_running = true;
        vec![json!({"type": "user", "message": {"role": "user", "content": text}})]
    }

    /// Refuses every open request first, so the CLI is not left waiting on one.
    fn interrupt(&mut self) -> Vec<Value> {
        if !self.turn_running {
            return Vec::new();
        }
        self.interrupts += 1;
        self.stream.interrupt_requested();
        let request_id = format!("interrupt-{}", self.interrupts);
        let mut lines = self.asks.on_interrupt();
        lines.push(
            json!({"type": "control_request", "request_id": request_id, "request": {"subtype": "interrupt"}}),
        );
        lines
    }

    /// Lines that are not JSON give nothing.
    fn read(&mut self, line: &str) -> Reaction {
        let Ok(message) = serde_json::from_str::<Value>(line) else {
            return Reaction::default();
        };
        let notices = match self.asks.read(&message) {
            Seen::Request(reaction) => return reaction,
            Seen::Line(notices) => notices,
        };
        let mut events = self.stream.read(&message);
        if events.iter().any(|event| matches!(event, AgentEvent::TurnDone(_))) {
            self.turn_running = false;
        }
        events.extend(notices);
        Reaction { events, ..Reaction::default() }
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

/// The models from the CLI's answer to the SDK's `initialize` control request; the documented
/// aliases when it lists none.
pub(crate) async fn list_models(cli: &AgentCli) -> Result<Vec<ModelInfo>, AgentError> {
    let command = process::command(
        &cli.program,
        models_args(),
        &std::env::temp_dir(),
        Env::WithoutHostTokens,
    );
    let agent = AgentProcess::spawn(command)?;
    let request = json!({"type": "control_request", "request_id": "models", "request": {"subtype": "initialize"}});
    let response = agent
        .exchange(MODELS_TIMEOUT, "the model list", async |agent| {
            agent.send(&request).await.map_err(|_| None)?;
            initialize_answer(agent).await.map_err(Some)
        })
        .await?;
    Ok(models_from_initialize(&response))
}

async fn initialize_answer(agent: &mut AgentProcess) -> Result<Value, AgentError> {
    while let Some(line) = agent.next_line().await {
        let Ok(mut message) = serde_json::from_str::<Value>(&line) else { continue };
        let is_answer = message.get("type").and_then(Value::as_str) == Some("control_response")
            && message.pointer("/response/request_id").and_then(Value::as_str) == Some("models");
        if !is_answer {
            continue;
        }
        let mut response = message.get_mut("response").map(Value::take).unwrap_or_default();
        if response.get("subtype").and_then(Value::as_str) == Some("error") {
            let words =
                response.get("error").and_then(Value::as_str).unwrap_or("initialize failed");
            return Err(AgentError::Protocol(words.to_owned()));
        }
        return Ok(response.get_mut("response").map(Value::take).unwrap_or_default());
    }
    Err(AgentError::Protocol("the CLI ended before it listed its models".to_owned()))
}

/// `models` of an `initialize` answer, in order, without the "default" entry (the CLI's own
/// choice; the entry with the same resolved model becomes the default instead).
pub(crate) fn models_from_initialize(response: &Value) -> Vec<ModelInfo> {
    let entries: &[Value] =
        response.get("models").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    let field =
        |entry: &Value, key: &str| entry.get(key).and_then(Value::as_str).unwrap_or("").to_owned();
    let default_model = entries
        .iter()
        .find(|entry| entry.get("value").and_then(Value::as_str) == Some("default"))
        .map(|entry| field(entry, "resolvedModel"));
    let mut default_taken = false;
    let mut models = Vec::new();
    for entry in entries {
        let id = field(entry, "value");
        if id.is_empty() || id == "default" {
            continue;
        }
        let is_default = !default_taken
            && default_model.as_deref().is_some_and(|model| field(entry, "resolvedModel") == model);
        default_taken |= is_default;
        let efforts = entry.get("supportedEffortLevels").and_then(Value::as_array);
        models.push(ModelInfo {
            display_name: field(entry, "displayName"),
            description: field(entry, "description"),
            is_default,
            efforts: efforts
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
            id,
        });
    }
    if models.is_empty() {
        return ALIASES
            .iter()
            .map(|(id, name)| ModelInfo {
                id: (*id).to_owned(),
                display_name: (*name).to_owned(),
                description: String::new(),
                is_default: false,
                efforts: Vec::new(),
            })
            .collect();
    }
    models
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod launch_tests;
