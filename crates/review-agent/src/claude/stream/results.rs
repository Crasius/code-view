//! What a Claude Code tool call gave back, from its `tool_result` block and the `user` line's
//! top-level `tool_use_result`. The block holds the text the model saw (a string or text blocks);
//! `tool_use_result` holds the tool's own data where the tool reports it: Bash's `stdout` and
//! `stderr`, Read's `file` with the lines it returned, Glob's `filenames` and a sub-agent's
//! `handbackReport` (observed with Claude Code 2.1.332); an edit's `structuredPatch` and Grep's
//! match lines in `content` outside the `files_with_matches` mode (documentation only). Where that
//! data holds no text, or an empty one, the text the model saw stands instead. A failed call's
//! `tool_use_result` is only its error text, so its exit code comes from the leading `Exit code N`
//! line of the result (observed); a call that does not say has none.
//!
//! A call Claude Code refused carries `tool_result_meta[].permission_decision` with `decision`
//! `reject`; `source` `user_reject` is the user's own no to a request, not a refusal (observed).

#![warn(clippy::string_slice, clippy::indexing_slicing)]

use serde_json::Value;

use crate::{Bounded, FileLines, Hunk, OUTPUT_HEAD, OUTPUT_TAIL, PATCH_MAX, StepOutput};

/// The `tool_result` blocks of a `user` line.
pub(super) fn blocks(line: &Value) -> impl Iterator<Item = &Value> {
    let blocks = line.pointer("/message/content").and_then(Value::as_array);
    blocks
        .into_iter()
        .flatten()
        .filter(|block| block.get("type").and_then(Value::as_str) == Some("tool_result"))
}

/// Whether the result `block` says its call failed.
pub(super) fn is_error(block: &Value) -> bool {
    block.get("is_error").and_then(Value::as_bool).unwrap_or(false)
}

/// The text the model saw: the block's `content` string, or its text blocks joined by lines.
pub(super) fn content_text(block: &Value) -> String {
    match block.get("content") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => {
            let texts = parts.iter().filter_map(|part| {
                (part.get("type").and_then(Value::as_str) == Some("text"))
                    .then(|| part.get("text").and_then(Value::as_str))
                    .flatten()
            });
            texts.collect::<Vec<&str>>().join("\n")
        }
        _ => String::new(),
    }
}

/// Whether Claude Code itself refused the call `id` of `line`: a `reject` decision from any source
/// but the user's own no.
pub(super) fn is_refused(line: &Value, id: &str) -> bool {
    let metas = line.get("tool_result_meta").and_then(Value::as_array);
    metas.into_iter().flatten().any(|meta| {
        let decision = meta.get("permission_decision");
        let field = |key: &str| decision.and_then(|d| d.get(key)).and_then(Value::as_str);
        meta.get("id").and_then(Value::as_str) == Some(id)
            && field("decision") == Some("reject")
            && field("source") != Some("user_reject")
    })
}

/// What the call whose result is `block` (in the `user` line `line`) gave back.
pub(super) fn output_of(line: &Value, block: &Value) -> StepOutput {
    let content = content_text(block);
    let (exit_code, content) = if is_error(block) { exit_code(&content) } else { (None, content) };
    let mut output = StepOutput { exit_code, ..StepOutput::default() };
    let data = line.get("tool_use_result").filter(|data| data.is_object());
    let reported = data.and_then(|data| reported(data, &mut output));
    let text = reported.filter(|text| !text.is_empty()).unwrap_or(content);
    output.text = bounded(&text);
    output
}

/// The text the tool's own data gives, with its stderr, read lines and change put into `output`;
/// `None` when the data holds no text of its own.
fn reported(data: &Value, output: &mut StepOutput) -> Option<String> {
    let text = |value: &Value, key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
    if let Some(patch) = data.get("structuredPatch").and_then(Value::as_array) {
        output.hunks = Hunk::within(Hunk::parse_unified(&unified(patch)), PATCH_MAX);
    }
    if let Some(stdout) = text(data, "stdout") {
        let stderr = text(data, "stderr").unwrap_or_default();
        output.stderr = (!stderr.is_empty()).then(|| bounded(&stderr));
        return Some(stdout);
    }
    if let Some(file) = data.get("file") {
        let number =
            |key: &str| file.get(key).and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok());
        if let (Some(start), Some(count), Some(total)) =
            (number("startLine"), number("numLines"), number("totalLines"))
        {
            output.file_lines = Some(FileLines { start, count, total });
        }
        return text(file, "content");
    }
    let mode = text(data, "mode");
    if mode.is_some_and(|mode| mode != "files_with_matches") {
        return text(data, "content");
    }
    if let Some(names) = data.get("filenames").and_then(Value::as_array) {
        let names: Vec<&str> = names.iter().filter_map(Value::as_str).collect();
        return Some(names.join("\n"));
    }
    data.get("handbackReport").and_then(|report| text(report, "text"))
}

/// The `structuredPatch` hunks (`oldStart`, `oldLines`, `newStart`, `newLines`, `lines` with their
/// markers) as one unified diff.
fn unified(patch: &[Value]) -> String {
    let mut diff = Vec::new();
    for hunk in patch {
        let number = |key: &str| hunk.get(key).and_then(Value::as_u64).unwrap_or(0);
        diff.push(format!(
            "@@ -{},{} +{},{} @@",
            number("oldStart"),
            number("oldLines"),
            number("newStart"),
            number("newLines")
        ));
        let lines = hunk.get("lines").and_then(Value::as_array).into_iter().flatten();
        diff.extend(lines.filter_map(Value::as_str).map(str::to_owned));
    }
    diff.join("\n")
}

/// A failed result's exit code from its leading `Exit code N` line, and the text after that line.
fn exit_code(content: &str) -> (Option<i32>, String) {
    let (first, rest) = content.split_once('\n').unwrap_or((content, ""));
    match first.trim().strip_prefix("Exit code ").and_then(|code| code.trim().parse().ok()) {
        Some(code) => (Some(code), rest.to_owned()),
        None => (None, content.to_owned()),
    }
}

fn bounded(text: &str) -> Bounded {
    Bounded::of(text, OUTPUT_HEAD, OUTPUT_TAIL)
}
