//! What a Claude Code tool call was given, from its `tool_use` input: a command, a read, a search,
//! a written or edited file, a sub-agent's task. The field names are the documented ones of each
//! built-in tool (Bash, Read, Write, Glob and Agent recorded with Claude Code 2.1.332; Edit's
//! `old_string` and `new_string` from the documentation only). A tool this version does not know,
//! or a known one whose field is missing or renamed, keeps its raw input ([`ToolInput::other`]), so
//! a changed CLI shows less structure, never less of the call.

#![warn(clippy::string_slice, clippy::indexing_slicing)]

use std::path::Path;

use serde_json::Value;

use crate::{Bounded, Hunk, INPUT_MAX, ToolInput};

/// The sub-agent Claude Code starts when a call names none (observed: the `Agent` result of such a
/// call reports `agentType` `general-purpose`).
const DEFAULT_AGENT: &str = "general-purpose";

/// The input of the call of `tool`, with paths inside `workdir` shown relative to it.
pub(super) fn input_of(tool: &str, input: &Value, workdir: &Path) -> ToolInput {
    known(tool, input, workdir).unwrap_or_else(|| ToolInput::other(input))
}

/// The structured input of a built-in tool; `None` for any other tool or a missing field.
fn known(tool: &str, input: &Value, workdir: &Path) -> Option<ToolInput> {
    let text = |key: &str| input.get(key).and_then(Value::as_str);
    let path = |key: &str| text(key).map(|path| relative(path, workdir));
    let number = |key: &str| input.get(key).and_then(Value::as_u64).and_then(|n| n.try_into().ok());
    let input = match tool {
        "Bash" => ToolInput::command(text("command")?, text("description").unwrap_or("")),
        "Read" => ToolInput::Read {
            path: path("file_path")?,
            start: number("offset"),
            count: number("limit"),
        },
        "Grep" | "Glob" => {
            // The checkout itself is the default folder, shown as none; a glob filter is kept
            // beside the folder.
            let folder = text("path")
                .filter(|folder| !is_checkout(folder, workdir))
                .map(|folder| relative(folder, workdir));
            let parts = [folder, text("glob").map(str::to_owned)];
            let scope = parts.into_iter().flatten().filter(|part| !part.is_empty());
            let scope = scope.collect::<Vec<String>>().join(", ");
            ToolInput::Search { pattern: text("pattern")?.to_owned(), scope }
        }
        "Write" => ToolInput::Write {
            path: path("file_path")?,
            content: Bounded::of(text("content")?, INPUT_MAX, 0),
        },
        "Edit" => ToolInput::Edit {
            path: path("file_path")?,
            hunks: vec![Hunk::from_edit(text("old_string")?, text("new_string")?)],
        },
        "Agent" | "Task" => ToolInput::Agent {
            agent: text("subagent_type").unwrap_or(DEFAULT_AGENT).to_owned(),
            description: text("description")?.to_owned(),
            prompt: Bounded::of(text("prompt")?, INPUT_MAX, 0),
        },
        _ => return None,
    };
    Some(input)
}

/// Whether `folder` is the checkout `workdir` itself.
fn is_checkout(folder: &str, workdir: &Path) -> bool {
    let folder = folder.replace('\\', "/");
    let root = workdir.to_string_lossy().replace('\\', "/");
    folder.trim_end_matches('/') == root.trim_end_matches('/')
}

/// `path` without the checkout's folder `workdir` in front.
pub(super) fn relative(path: &str, workdir: &Path) -> String {
    let normalized = path.replace('\\', "/");
    let root = workdir.to_string_lossy().replace('\\', "/");
    let inside = normalized
        .strip_prefix(root.trim_end_matches('/'))
        .filter(|rest| rest.starts_with('/'))
        .map(|rest| rest.trim_start_matches('/'));
    match inside {
        Some("") => ".".to_owned(),
        Some(rest) => rest.to_owned(),
        None => path.to_owned(),
    }
}
