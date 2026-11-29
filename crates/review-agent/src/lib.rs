//! The pull request assistant's engine. It starts the user's own, unmodified `claude` or `codex`
//! CLI in its official machine mode (`claude -p` with stream-json in and out, `codex app-server`
//! over JSON-RPC) and turns either stream into one [`AgentEvent`] stream. Sessions, prompt caching,
//! sign-in and model routing stay with the CLI; this crate only starts it, talks to it and reads
//! its answers.
//!
//! The agent works in a detached checkout of the pull request's head commit, in one of two access
//! modes ([`AccessMode`]). In Read only it works read-only, without the repository's own hooks,
//! settings or MCP servers (a pull request can change those files), and without the hosts' access
//! tokens in its environment, so it cannot post, vote or merge. In Auto it is the CLI's own auto
//! mode with the user's own setup and environment: it can write in the checkout and reach the host.
//! Neither mode loads the checkout's own settings or instructions.
//!
//! Layout: `locate` finds the CLI and `version` says whether it is new enough, `auth` asks whether
//! it is signed in, `process` runs it, `driver` runs one session over a `driver::Protocol`, which
//! `claude` and `codex` implement on top of their pure stream readers; `models` picks the model,
//! `steps` says what kind of work a tool call is, `tool_call` holds a call's whole input and
//! output, and `ask` a request the CLI puts to the user. `platform` holds the only FFI (the Windows
//! registry's `PATH`).

mod ask;
mod auth;
mod claude;
mod codex;
mod driver;
mod error;
mod locate;
mod models;
mod platform;
mod process;
mod session;
mod steps;
mod tool_call;
mod version;

pub use ask::{Ask, AskAnswer, AskKind, AskOption, AskQuestion};
pub use auth::{SignIn, sign_in};
pub use error::AgentError;
pub use locate::find_program;
pub use review_core::{AccessMode, AgentKind, ModelChoice};
#[cfg(feature = "test-support")]
pub use session::FakeAgent;
pub use session::{AgentEvent, Session, SessionConfig, ToolStep, Usage};
pub use steps::{StepKind, StepOutcome};
pub use tool_call::{
    Bounded, FileLines, Hunk, HunkLine, INPUT_MAX, OUTPUT_HEAD, OUTPUT_TAIL, PATCH_MAX, StepOutput,
    ToolInput,
};

use std::path::PathBuf;

/// An installed agent CLI, found on `PATH`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentCli {
    pub kind: AgentKind,
    pub program: PathBuf,
    /// The CLI's own version line, for Settings.
    pub version: String,
}

/// A model the CLI offers, as the CLI names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelInfo {
    /// What the CLI accepts as `--model` (Claude) or `model` (Codex).
    pub id: String,
    pub display_name: String,
    pub description: String,
    /// The CLI's own default.
    pub is_default: bool,
    /// The reasoning efforts the model takes ("low", "medium", ...), as the CLI names them;
    /// empty when the CLI does not say.
    pub efforts: Vec<String>,
}

/// Finds the CLI on `PATH` (on Windows through `PATHEXT`, never a `.ps1`) and reads its version.
/// [`AgentError::NotInstalled`] when it is missing, [`AgentError::Outdated`] when its version is
/// older than the assistant needs.
pub async fn detect(kind: AgentKind) -> Result<AgentCli, AgentError> {
    locate::detect(kind).await
}

/// The models the CLI offers, asked from the CLI itself, in the CLI's order. Starts the CLI in
/// its machine mode for a moment; no model is called.
pub async fn list_models(cli: &AgentCli) -> Result<Vec<ModelInfo>, AgentError> {
    match cli.kind {
        AgentKind::Claude => claude::list_models(cli).await,
        AgentKind::Codex => codex::list_models(cli).await,
    }
}

/// What a session asks the CLI for; `None` leaves that choice to the CLI.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModelPick {
    pub model: Option<String>,
    /// The reasoning effort ("low", "medium", ...), as the CLI names it.
    pub effort: Option<String>,
}

/// The model and effort to start a session with, from the user's choice and the CLI's models
/// ([`list_models`]; an empty list works too).
pub fn resolve_model(kind: AgentKind, choice: &ModelChoice, models: &[ModelInfo]) -> ModelPick {
    models::resolve(kind, choice, models)
}

/// The reasoning efforts the model `choice` resolves to lists, in the CLI's order; empty when the
/// model or its efforts are unknown, which offers no effort choice.
pub fn model_efforts<'a>(
    kind: AgentKind,
    choice: &ModelChoice,
    models: &'a [ModelInfo],
) -> &'a [String] {
    models::efforts(kind, choice, models)
}

impl ModelPick {
    /// The pick with `effort` when the picked model lists it: the model with the pick's id, or the
    /// CLI's default model when the pick names none. An effort the model does not list, or no
    /// effort, leaves the pick as it is (a fast pick keeps its own low effort).
    #[must_use]
    pub fn with_effort(self, effort: Option<&str>, models: &[ModelInfo]) -> Self {
        let Some(effort) = effort else {
            return self;
        };
        let lists = models::picked(self.model.as_deref(), models)
            .is_some_and(|model| model.efforts.iter().any(|listed| listed == effort));
        if lists { Self { effort: Some(effort.to_owned()), ..self } } else { self }
    }
}

/// The command that continues `session_id` in the full, interactive CLI in a terminal, or starts
/// a fresh session without one, run in the session's working directory: program and arguments.
/// It is the user's own interactive CLI and follows no access mode. Claude Code starts with the
/// user's settings only (`--setting-sources user`); Codex starts without the checkout's AGENTS.md
/// (`-c project_doc_max_bytes=0`).
pub fn terminal_command(kind: AgentKind, session_id: Option<&str>) -> (String, Vec<String>) {
    let program = locate::program_name(kind).to_owned();
    let (head, resume) = match kind {
        AgentKind::Claude => (["--setting-sources", "user"], "--resume"),
        AgentKind::Codex => (["-c", "project_doc_max_bytes=0"], "resume"),
    };
    let mut args: Vec<String> = head.map(str::to_owned).to_vec();
    if let Some(session_id) = session_id {
        args.extend([resume.to_owned(), session_id.to_owned()]);
    }
    (program, args)
}

/// The command that signs the agent's CLI in, run in a terminal: program and arguments
/// (`claude auth login`, `codex login`).
pub fn sign_in_command(kind: AgentKind) -> (String, Vec<String>) {
    let program = locate::program_name(kind).to_owned();
    match kind {
        AgentKind::Claude => (program, vec!["auth".to_owned(), "login".to_owned()]),
        AgentKind::Codex => (program, vec!["login".to_owned()]),
    }
}

/// The command that updates the agent's CLI, run in a terminal: program and arguments; `None`
/// for a CLI without its own update command.
pub fn update_command(kind: AgentKind) -> Option<(String, Vec<String>)> {
    match kind {
        AgentKind::Claude => {
            Some((locate::program_name(kind).to_owned(), vec!["update".to_owned()]))
        }
        AgentKind::Codex => None,
    }
}

/// A command as one line of text, as a hover text names it and a toast hands it over to copy:
/// the program and its arguments, separated by spaces.
pub fn command_text(program: &str, args: &[String]) -> String {
    std::iter::once(program).chain(args.iter().map(String::as_str)).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_in_starts_each_cli_in_its_login() {
        let commands = AgentKind::ALL.map(sign_in_command);
        assert_eq!(
            commands,
            [
                ("claude".to_owned(), vec!["auth".to_owned(), "login".to_owned()]),
                ("codex".to_owned(), vec!["login".to_owned()])
            ]
        );
    }

    fn owned(args: &[&str]) -> Vec<String> {
        args.iter().map(|arg| (*arg).to_owned()).collect()
    }

    #[test]
    fn the_terminal_starts_claude_with_the_user_settings_only() {
        let resumed = terminal_command(AgentKind::Claude, Some("s-1"));
        let expected = owned(&["--setting-sources", "user", "--resume", "s-1"]);
        assert_eq!(resumed, ("claude".to_owned(), expected));
        let fresh = terminal_command(AgentKind::Claude, None);
        assert_eq!(fresh, ("claude".to_owned(), owned(&["--setting-sources", "user"])));
    }

    #[test]
    fn the_terminal_starts_codex_without_the_checkout_instructions() {
        let resumed = terminal_command(AgentKind::Codex, Some("t-1"));
        let expected = owned(&["-c", "project_doc_max_bytes=0", "resume", "t-1"]);
        assert_eq!(resumed, ("codex".to_owned(), expected));
        let fresh = terminal_command(AgentKind::Codex, None);
        assert_eq!(fresh, ("codex".to_owned(), owned(&["-c", "project_doc_max_bytes=0"])));
    }

    #[test]
    fn only_claude_updates_itself() {
        let commands = AgentKind::ALL.map(update_command);
        assert_eq!(commands, [Some(("claude".to_owned(), vec!["update".to_owned()])), None]);
    }

    fn model(id: &str, is_default: bool, efforts: &[&str]) -> ModelInfo {
        ModelInfo {
            id: id.to_owned(),
            display_name: id.to_owned(),
            description: String::new(),
            is_default,
            efforts: efforts.iter().map(|effort| (*effort).to_owned()).collect(),
        }
    }

    fn pick(model: Option<&str>, effort: Option<&str>) -> ModelPick {
        ModelPick { model: model.map(str::to_owned), effort: effort.map(str::to_owned) }
    }

    #[test]
    fn an_effort_the_picked_model_lists_joins_the_pick() {
        let models =
            [model("opus", true, &["low", "high", "max"]), model("haiku", false, &["low"])];
        let named = pick(Some("opus"), None).with_effort(Some("high"), &models);
        assert_eq!(named, pick(Some("opus"), Some("high")), "a named model");
        let default = ModelPick::default().with_effort(Some("max"), &models);
        assert_eq!(default, pick(None, Some("max")), "the CLI default, through its default model");
        let fast = pick(Some("haiku"), Some("low"));
        let over = pick(Some("opus"), Some("low")).with_effort(Some("max"), &models);
        assert_eq!(over, pick(Some("opus"), Some("max")), "over the fast pick's own");

        assert_eq!(fast.clone().with_effort(Some("high"), &models), fast, "not listed");
        assert_eq!(fast.clone().with_effort(None, &models), fast, "no effort");
        let unknown = pick(Some("typed-in"), None);
        assert_eq!(unknown.clone().with_effort(Some("high"), &models), unknown, "model not listed");
        assert_eq!(
            pick(Some("opus"), None).with_effort(Some("high"), &[]),
            pick(Some("opus"), None)
        );
    }

    #[test]
    fn a_command_reads_as_one_line() {
        let (program, args) = sign_in_command(AgentKind::Claude);
        assert_eq!(command_text(&program, &args), "claude auth login");
        assert_eq!(command_text("claude", &[]), "claude", "a program alone");
    }
}
