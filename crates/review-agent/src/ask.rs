//! A request the agent's CLI puts to the user while a turn runs: a command or a file change it
//! wants to make, a question with options, or anything else its protocol can ask. The chat shows
//! each as a card under the running turn; the user's [`AskAnswer`] goes back through
//! [`crate::Session::answer`].
//!
//! Both CLIs' readers build these shapes, so a card looks the same whichever CLI asks. What a CLI
//! cannot take is said here once: whether it offers "Allow for this conversation", whether it
//! takes the user's words with a refusal, whether the request can be allowed at all.

use crate::tool_call::Hunk;

/// One open request of the CLI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ask {
    /// The CLI's id of the request, as text (Codex: the JSON-RPC id, never the item's id).
    pub id: String,
    /// The tool call it belongs to, when the CLI says.
    pub step: Option<String>,
    /// The tool's name as the CLI reports it.
    pub tool: String,
    pub kind: AskKind,
    /// False: only a refusal is offered (a form Code View cannot fill).
    pub can_allow: bool,
    /// The CLI offers to allow the same request for the rest of the conversation.
    pub can_allow_for_session: bool,
    /// The CLI takes the user's words with a refusal; without, the card hides the field.
    pub takes_reason: bool,
}

/// What the CLI asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AskKind {
    /// To run `line` for `purpose`, for the CLI's `reason`; `is_input` when the text goes to a
    /// running command's input instead.
    Command { line: String, purpose: String, reason: String, is_input: bool },
    /// To create (`is_new`) or change the file at `path`, with the change as hunks.
    File { path: String, is_new: bool, hunks: Vec<Hunk> },
    /// To answer `questions`.
    Question { questions: Vec<AskQuestion> },
    /// Anything else (a plan to approve, more permissions, an unknown request): its title and the
    /// raw request.
    Other { title: String, detail: String },
}

impl Ask {
    /// The card's title, with `agent` the CLI's name: "Claude Code asks to run a command".
    pub fn title(&self, agent: &str) -> String {
        match &self.kind {
            AskKind::Command { is_input: false, .. } => format!("{agent} asks to run a command"),
            AskKind::Command { is_input: true, .. } => {
                format!("{agent} asks to send input to a running command")
            }
            AskKind::File { path, is_new: true, .. } => format!("{agent} asks to create {path}"),
            AskKind::File { path, is_new: false, .. } => format!("{agent} asks to change {path}"),
            AskKind::Question { .. } => format!("{agent} asks a question"),
            AskKind::Other { title, .. } => format!("{agent} asks: {title}"),
        }
    }
}

/// One question of a [`AskKind::Question`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskQuestion {
    pub id: String,
    /// The short heading the CLI gives the question.
    pub header: String,
    pub text: String,
    pub options: Vec<AskOption>,
    /// More than one option may be picked.
    pub is_multi: bool,
}

/// One option of an [`AskQuestion`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskOption {
    pub label: String,
    pub description: String,
}

/// The user's answer to an [`Ask`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AskAnswer {
    Allow,
    AllowForSession,
    /// Refused, with the user's words (empty when they gave none).
    Deny(String),
    /// The picked labels (or the typed text) per question id.
    Answers(Vec<(String, Vec<String>)>),
}

#[cfg(test)]
mod tests {
    use super::{Ask, AskKind};
    use crate::tool_call::Hunk;

    fn ask(kind: AskKind) -> Ask {
        Ask {
            id: "r1".into(),
            step: None,
            tool: "Bash".into(),
            kind,
            can_allow: true,
            can_allow_for_session: false,
            takes_reason: true,
        }
    }

    #[test]
    fn each_kind_of_request_has_its_card_title() {
        let command = |is_input| AskKind::Command {
            line: "cargo test".into(),
            purpose: String::new(),
            reason: String::new(),
            is_input,
        };
        let file = |is_new| AskKind::File {
            path: "src/a.rs".into(),
            is_new,
            hunks: vec![Hunk::from_new_file("a")],
        };
        let other = AskKind::Other { title: "Approve the plan".into(), detail: "{}".into() };
        let titles = [
            (command(false), "Codex asks to run a command"),
            (command(true), "Codex asks to send input to a running command"),
            (file(true), "Codex asks to create src/a.rs"),
            (file(false), "Codex asks to change src/a.rs"),
            (AskKind::Question { questions: Vec::new() }, "Codex asks a question"),
            (other, "Codex asks: Approve the plan"),
        ];
        for (kind, title) in titles {
            assert_eq!(ask(kind).title("Codex"), title);
        }
    }
}
