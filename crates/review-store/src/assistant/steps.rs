//! The steps of a stored turn: each tool call, stretch of thinking or notice of the agent's work,
//! as a chat file keeps it. Every field added after 0.1.5 defaults, is left out of the file while
//! empty and reads a value of the wrong type as its default, so files of earlier and later
//! versions load. The whole input and output of a call stay in memory only; a step keeps the start
//! of its input, and only the first [`MAX_DETAILED_STEPS`] of a turn keep even that.

use serde::{Deserialize, Serialize};

use crate::settings::or_default;

/// The steps of a turn that keep their input and purpose in the file; the later ones keep only
/// their tool, detail, kind and outcome. Our own bound, so a long turn does not grow the file
/// without end.
pub const MAX_DETAILED_STEPS: usize = 200;

/// One step of the agent's work on a turn: a tool call, a stretch of thinking or a notice. Fields
/// added later default, so chats saved before them load (their steps count as done, without
/// durations). Only the time of thinking is kept, not its text: it would make the files large.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ChatStep {
    /// The tool's name as the CLI reports it; empty for thinking and for a notice.
    pub tool: String,
    pub detail: String,
    /// `None` in chats saved before kinds, and for a kind this version does not know.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "or_default")]
    pub kind: Option<ChatStepKind>,
    /// The CLI's id of the call, which its end names; only while the turn runs.
    #[serde(skip)]
    pub id: String,
    /// When the step started, in Unix milliseconds; only while the turn runs.
    #[serde(skip)]
    pub started_ms: Option<u64>,
    /// How long the step took; none while it runs and when its end never came.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// The CLI reported the call as failed.
    #[serde(skip_serializing_if = "is_false")]
    pub is_failed: bool,
    /// What the model wrote while thinking; only while the turn runs.
    #[serde(skip)]
    pub thinking: String,
    /// The start of the call's input (a command, a path and its lines), at most 200 chars.
    #[serde(skip_serializing_if = "String::is_empty", deserialize_with = "or_default")]
    pub input: String,
    /// Why the agent made the call, in its own words, at most 200 chars.
    #[serde(skip_serializing_if = "String::is_empty", deserialize_with = "or_default")]
    pub purpose: String,
    /// The exit code of a command.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "or_default")]
    pub exit_code: Option<i32>,
    /// The lines an edit added.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "or_default")]
    pub added: Option<u32>,
    /// The lines an edit removed.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "or_default")]
    pub removed: Option<u32>,
    /// The index in the turn's steps of the sub-agent's step this call ran under.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "or_default")]
    pub parent: Option<u32>,
    /// Why the call was refused, at most 300 chars.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "or_default")]
    pub refused: Option<String>,
    /// How the reviewer answered the agent's request for this call.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "or_default")]
    pub asked: Option<AskOutcome>,
    /// A note about the session (a request Code View cannot answer, a mode the CLI did not take)
    /// rather than a call.
    #[serde(skip_serializing_if = "is_false", deserialize_with = "or_default")]
    pub is_notice: bool,
    /// The agent waits for the reviewer's answer to a request for this call; only while it waits.
    #[serde(skip)]
    pub is_waiting: bool,
    /// The title of the request the step waits on; only while it waits.
    #[serde(skip)]
    pub waiting_title: Option<String>,
}

/// What a step was, under the names the chat files store.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatStepKind {
    Thinking,
    Read,
    Search,
    Run,
    Edit,
    Other,
    /// A sub-agent's work; 0.1.5 reads it as no kind.
    Agent,
}

/// How the reviewer answered an agent's request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AskOutcome {
    Allowed,
    AllowedForSession,
    /// Declined, with the reason the agent was given.
    Denied(String),
    /// The chosen answers, joined by ", ".
    Answered(String),
    /// The request ended before the reviewer answered it.
    Unanswered,
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde's skip_serializing_if passes a reference"
)]
fn is_false(value: &bool) -> bool {
    !value
}
