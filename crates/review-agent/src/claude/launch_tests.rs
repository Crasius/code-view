//! Claude Code's command line for a session: the machine mode, the isolation, the tools and the
//! permission mode of a Read only session, and the brief in a file.

use std::path::{Path, PathBuf};

use super::{ALLOWED_COMMANDS, args};
use crate::{AccessMode, AgentCli, AgentKind, ModelPick, SessionConfig};

const SESSION: &str = "359d5d55-e977-442a-86e3-a94c827a4672";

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
    let allowed = args.iter().position(|arg| arg == "--allowedTools").expect("--allowedTools");
    assert_eq!(
        args.get(allowed + 1..allowed + 1 + ALLOWED_COMMANDS.len()),
        Some(&ALLOWED_COMMANDS.map(str::to_owned)[..])
    );
}
