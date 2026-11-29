//! Claude Code's command line for a session: the machine mode, then per access either Read only's
//! isolation, tools and permission mode or Auto's mode with the user's settings, and the brief in
//! a file; the environment per access; and the model list, isolated whatever the access.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use tokio::process::Command;

use super::{ISOLATED, args, env_of, models_args, session_command};
use crate::process::{self, Env};
use crate::{AccessMode, AgentCli, AgentKind, ModelPick, SessionConfig};

const SESSION: &str = "359d5d55-e977-442a-86e3-a94c827a4672";

fn config(access: AccessMode) -> SessionConfig {
    SessionConfig {
        cli: AgentCli {
            kind: AgentKind::Claude,
            program: PathBuf::from("claude"),
            version: String::new(),
        },
        pick: ModelPick { model: Some("haiku".to_owned()), effort: Some("low".to_owned()) },
        workdir: PathBuf::from("C:\\work\\pr-1"),
        brief: "brief".to_owned(),
        resume: Some(SESSION.to_owned()),
        access,
    }
}

fn texts(args: &[OsString]) -> Vec<String> {
    args.iter().map(|arg| arg.to_string_lossy().into_owned()).collect()
}

/// The variables `command` sets (`Some`) or removes (`None`) from what it inherits.
fn env_changes(command: &Command) -> Vec<(OsString, Option<OsString>)> {
    let changes = command.as_std().get_envs();
    changes.map(|(name, value)| (name.to_owned(), value.map(OsStr::to_owned))).collect()
}

/// What a command started with `env` from this test's own environment changes in it.
fn changes_of(env: Env) -> Vec<(OsString, Option<OsString>)> {
    env_changes(&process::command(Path::new("claude"), Vec::<OsString>::new(), Path::new("."), env))
}

#[test]
fn the_session_runs_restricted_with_read_tools_and_the_brief_in_a_file() {
    let config = SessionConfig {
        cli: AgentCli {
            kind: AgentKind::Claude,
            program: PathBuf::from("claude"),
            version: String::new(),
        },
        pick: ModelPick { model: Some("haiku".to_owned()), effort: Some("low".to_owned()) },
        workdir: PathBuf::from("C:\\work\\pr-1"),
        brief: "brief".to_owned(),
        resume: Some(SESSION.to_owned()),
        access: AccessMode::ReadOnly,
    };
    let args: Vec<String> = args(&config, Path::new("brief.md"))
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let pairs: Vec<(&str, &str)> =
        args.windows(2).map(|pair| (pair[0].as_str(), pair[1].as_str())).collect();
    for pair in [
        ("--model", "haiku"),
        ("--effort", "low"),
        ("--resume", SESSION),
        ("--tools", "Read,Grep,Glob,Bash"),
        ("--permission-mode", "dontAsk"),
        ("--append-system-prompt-file", "brief.md"),
        ("--input-format", "stream-json"),
        ("--output-format", "stream-json"),
    ] {
        assert!(pairs.contains(&pair), "{pair:?} in {args:?}");
    }
    for flag in
        ["-p", "--verbose", "--include-partial-messages", "--restricted", "--strict-mcp-config"]
    {
        assert!(args.iter().any(|arg| arg == flag), "{flag} in {args:?}");
    }
}

/// Regression: five `--allowedTools` rules on git subcommands let those commands' write and
/// program options through (`git log --output=<file>` wrote a file, `git grep
/// --open-files-in-pager=<program>` started one, Claude Code 2.1.332), so Read only passes no
/// rule and Claude Code's own read-only check alone decides each Bash call.
#[test]
fn read_only_passes_no_allow_rule_that_would_let_git_write_files_or_start_programs() {
    let args = texts(&args(&config(AccessMode::ReadOnly), Path::new("brief.md")));
    assert!(!args.iter().any(|arg| arg == "--allowedTools"), "{args:?}");
    assert!(!args.iter().any(|arg| arg.contains("Bash(")), "{args:?}");
}

/// Read only's whole command line, in order.
#[test]
fn read_only_keeps_its_command_line_and_drops_the_host_tokens() {
    let config = config(AccessMode::ReadOnly);
    let expected = [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--model",
        "haiku",
        "--effort",
        "low",
        "--resume",
        SESSION,
        "--restricted",
        "--strict-mcp-config",
        "--tools",
        "Read,Grep,Glob,Bash",
        "--permission-mode",
        "dontAsk",
        "--append-system-prompt-file",
        "brief.md",
    ];
    assert_eq!(texts(&args(&config, Path::new("brief.md"))), expected);
    assert_eq!(env_of(AccessMode::ReadOnly), Env::WithoutHostTokens);
    let command = session_command(&config, Path::new("brief.md"));
    let built: Vec<OsString> = command.as_std().get_args().map(OsString::from).collect();
    assert_eq!(texts(&built), expected, "the command carries the same arguments");
    assert_eq!(env_changes(&command), changes_of(Env::WithoutHostTokens), "the host tokens go");
    assert!(env_changes(&command).iter().all(|(_, value)| value.is_none()), "only removals");
}

#[test]
fn auto_runs_the_cli_s_auto_mode_with_the_user_s_settings_and_environment() {
    let config = config(AccessMode::Auto);
    let args = texts(&args(&config, Path::new("brief.md")));
    let pairs: Vec<(&str, &str)> =
        args.windows(2).map(|pair| (pair[0].as_str(), pair[1].as_str())).collect();
    for pair in [
        ("--setting-sources", "user"),
        ("--permission-mode", "auto"),
        ("--permission-prompt-tool", "stdio"),
        ("--model", "haiku"),
        ("--resume", SESSION),
        ("--append-system-prompt-file", "brief.md"),
    ] {
        assert!(pairs.contains(&pair), "{pair:?} in {args:?}");
    }
    for flag in ["--restricted", "--strict-mcp-config", "--tools", "--allowedTools", "dontAsk"] {
        assert!(!args.iter().any(|arg| arg == flag), "no {flag} in {args:?}");
    }
    assert!(!args.iter().any(|arg| arg.contains("project") || arg.contains("local")), "{args:?}");
    assert_eq!(env_of(AccessMode::Auto), Env::AsIs);
    let command = session_command(&config, Path::new("brief.md"));
    let built: Vec<OsString> = command.as_std().get_args().map(OsString::from).collect();
    assert_eq!(texts(&built), args);
    assert!(env_changes(&command).is_empty(), "the user's environment as it is");
}

#[test]
fn the_model_list_stays_isolated() {
    let args = models_args();
    for flag in ISOLATED {
        assert!(args.contains(&flag), "{flag} in {args:?}");
    }
}
