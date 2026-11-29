//! What Codex's tool items show: the step an `item/started` begins (its one-line detail and the
//! whole call, [`ToolInput`]) and the events an `item/completed` ends it with.
//!
//! - `commandExecution`: the call is the command line as Codex reports it (shell included); its
//!   end gives an [`AgentEvent::Output`] with `aggregatedOutput` and `exitCode` (observed in
//!   `turn-tools.jsonl`).
//! - `fileChange`: `changes[]` of `{path, kind: {type: add | delete | update}, diff}` (protocol
//!   source, `FileUpdateChange`); the call is an edit of the first path with the hunks of every
//!   change. An `update`'s `diff` is a unified diff (protocol source); that an `add` or a `delete`
//!   carries the file's content instead is inferred from the core's `FileChange` (untested), so
//!   such a diff without a hunk header counts as the whole file added or removed.
//! - An item whose status is `declined` was refused (by the user, or by Code View in Read only):
//!   an [`AgentEvent::Refused`] comes before its failed end. A sandboxed command that failed is a
//!   failed step, not a refusal.
//!
//! The changes of a started `fileChange` stay known until it completes, since Codex's approval of
//! a file change names only the item (`FileChanges`).

#![warn(clippy::string_slice, clippy::indexing_slicing)]

use std::collections::HashMap;

use serde_json::Value;

use crate::tool_call::{Bounded, Hunk, OUTPUT_HEAD, OUTPUT_TAIL, PATCH_MAX, StepOutput, ToolInput};
use crate::{AgentEvent, AskKind, StepKind, StepOutcome, ToolStep};

/// The reason of a call Codex reports as declined.
pub(super) const DECLINED: &str = "Codex declined this call.";

/// The item types that are tool calls.
const TOOLS: [&str; 6] =
    ["commandExecution", "fileChange", "mcpToolCall", "dynamicToolCall", "webSearch", "imageView"];

/// The type of a tool item; `None` for items that are not tool calls.
fn tool_type(item: &Value) -> Option<&str> {
    item.get("type").and_then(Value::as_str).filter(|item_type| TOOLS.contains(item_type))
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

/// The step of a tool item; `None` for items that are not tool calls.
pub(super) fn step(item: &Value) -> Option<ToolStep> {
    let item_type = tool_type(item)?;
    let kind = if item_type == "commandExecution" {
        StepKind::of_command(first_action(item).and_then(|action| action.get("type")?.as_str()))
    } else {
        StepKind::of_tool(item_type)
    };
    let (detail, input) = match item_type {
        "commandExecution" => (command_detail(item), ToolInput::command(text(item, "command"), "")),
        "fileChange" => file_change(item),
        "mcpToolCall" => {
            (format!("{}/{}", text(item, "server"), text(item, "tool")), ToolInput::None)
        }
        "dynamicToolCall" => (text(item, "tool").to_owned(), ToolInput::None),
        "webSearch" => (text(item, "query").to_owned(), ToolInput::None),
        _ => (text(item, "path").to_owned(), ToolInput::None),
    };
    let step = ToolStep::new(text(item, "id").to_owned(), item_type.to_owned(), kind, &detail);
    Some(step.with_input(input))
}

/// The end of a tool item: its output, its refusal, then how it went; none for items that are
/// not tool calls.
pub(super) fn done(item: &Value) -> Vec<AgentEvent> {
    let Some(item_type) = tool_type(item) else { return Vec::new() };
    let id = text(item, "id");
    let status = item.get("status").and_then(Value::as_str);
    let mut events = Vec::new();
    if item_type == "commandExecution"
        && let Some(output) = command_output(item)
    {
        events.push(AgentEvent::Output { id: id.to_owned(), output });
    }
    if status == Some("declined") {
        events.push(AgentEvent::Refused { id: id.to_owned(), reason: DECLINED.to_owned() });
    }
    let succeeded = item.get("success").and_then(Value::as_bool);
    let failed = matches!(status, Some("failed" | "declined")) || succeeded == Some(false);
    let outcome = if failed { StepOutcome::Failed } else { StepOutcome::Ok };
    events.push(AgentEvent::ToolDone { id: id.to_owned(), outcome });
    events
}

/// A command's output and exit code; `None` when the item has neither.
fn command_output(item: &Value) -> Option<StepOutput> {
    let output = item.get("aggregatedOutput").and_then(Value::as_str);
    let exit_code =
        item.get("exitCode").and_then(Value::as_i64).and_then(|code| i32::try_from(code).ok());
    if output.is_none() && exit_code.is_none() {
        return None;
    }
    let text = Bounded::of(output.unwrap_or(""), OUTPUT_HEAD, OUTPUT_TAIL);
    Some(StepOutput { text, exit_code, ..StepOutput::default() })
}

/// The detail and the call of a `fileChange`: every path, and an edit of the first one with the
/// hunks of all.
fn file_change(item: &Value) -> (String, ToolInput) {
    let changes = changes_of(item);
    let paths: Vec<&str> = changes.iter().map(|change| text(change, "path")).collect();
    let input = match paths.first() {
        Some(path) => {
            let hunks = changes.iter().flat_map(change_hunks).collect();
            ToolInput::Edit { path: (*path).to_owned(), hunks: Hunk::within(hunks, PATCH_MAX) }
        }
        None => ToolInput::None,
    };
    (paths.join(", "), input)
}

fn changes_of(holder: &Value) -> &[Value] {
    holder.get("changes").and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

fn change_type(change: &Value) -> &str {
    change.get("kind").map_or("", |kind| text(kind, "type"))
}

/// The hunks of one change: its unified diff, else (an `add` or a `delete` whose `diff` holds the
/// file) the whole file added or removed.
fn change_hunks(change: &Value) -> Vec<Hunk> {
    let diff = text(change, "diff");
    let hunks = Hunk::parse_unified(diff);
    match change_type(change) {
        "add" if hunks.is_empty() => vec![Hunk::from_new_file(diff)],
        "delete" if hunks.is_empty() => vec![Hunk::from_edit(diff, "")],
        _ => hunks,
    }
}

/// The first action Codex parsed out of a command.
fn first_action(item: &Value) -> Option<&Value> {
    item.get("commandActions").and_then(Value::as_array).and_then(|actions| actions.first())
}

/// What a command does: the path or pattern Codex parsed out of it, else the command as Codex
/// parsed it, else the command line without the shell that runs it.
fn command_detail(item: &Value) -> String {
    let action = first_action(item);
    let action_field = |key: &str| {
        action
            .and_then(|action| action.get(key))
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
    };
    let parsed = match action.and_then(|action| action.get("type")).and_then(Value::as_str) {
        Some("read" | "listFiles") => action_field("path"),
        Some("search") => action_field("query").or_else(|| action_field("path")),
        _ => action_field("command"),
    };
    parsed.map_or_else(|| without_shell(text(item, "command")).to_owned(), str::to_owned)
}

/// `"...\pwsh.exe" -Command 'git log -1'` or `bash -lc 'git log -1'` → `git log -1`.
fn without_shell(command: &str) -> &str {
    let script = [" -Command ", " -lc ", " -c "]
        .iter()
        .find_map(|flag| command.split_once(flag).map(|(_, script)| script))
        .unwrap_or(command)
        .trim();
    ['\'', '"']
        .iter()
        .find_map(|quote| script.strip_prefix(*quote).and_then(|inner| inner.strip_suffix(*quote)))
        .unwrap_or(script)
}

/// The changes of the `fileChange` items that started and did not complete, by item id.
#[derive(Debug, Default)]
pub(crate) struct FileChanges {
    by_item: HashMap<String, Vec<Value>>,
}

impl FileChanges {
    /// Remembers the changes of a started `fileChange` item.
    pub(super) fn started(&mut self, item: &Value) {
        if text(item, "type") == "fileChange" {
            // Owned: the item's line is gone once its approval arrives.
            self.by_item.insert(text(item, "id").to_owned(), changes_of(item).to_vec());
        }
    }

    /// Takes a `item/fileChange/patchUpdated`'s changes in for a known item.
    pub(super) fn updated(&mut self, params: &Value) {
        if let Some(changes) = self.by_item.get_mut(text(params, "itemId")) {
            *changes = changes_of(params).to_vec();
        }
    }

    pub(super) fn completed(&mut self, item: &Value) {
        self.by_item.remove(text(item, "id"));
    }

    /// The request to change the one file of the item `item_id`; `None` for an unknown item or
    /// one that changes several files.
    pub(super) fn ask_kind(&self, item_id: &str) -> Option<AskKind> {
        let [change] = self.by_item.get(item_id)?.as_slice() else { return None };
        Some(AskKind::File {
            path: text(change, "path").to_owned(),
            is_new: change_type(change) == "add",
            hunks: Hunk::within(change_hunks(change), PATCH_MAX),
        })
    }

    /// The paths of the item `item_id`, one per line; empty for an unknown item.
    pub(super) fn paths(&self, item_id: &str) -> String {
        let changes = self.by_item.get(item_id).map_or(&[][..], Vec::as_slice);
        changes.iter().map(|change| text(change, "path")).collect::<Vec<_>>().join("\n")
    }
}
