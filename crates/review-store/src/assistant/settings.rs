//! The pull request assistant's defaults: whether it is shown at all, which coding agent CLI
//! answers and with which model and reasoning effort. The chat can switch agent, model and
//! effort per conversation; these are what a new conversation starts with. The height of the
//! card's conversation is kept here too, and whether a followed citation keeps the answer beside
//! the code in a mini chat, in which corner of the Files tab. The access mode a session runs in
//! and the instructions a new conversation starts with are kept here as well.

use review_core::{AccessMode, AgentKind, ModelChoice};
use serde::{Deserialize, Serialize};

/// The instructions a new conversation starts with until the user edits them; the last sentence is
/// guidance the user can delete, not a lock.
pub const DEFAULT_INSTRUCTIONS: &str = "You help a reviewer understand this pull request and judge whether it is ready to merge.
Answer in Markdown. Be concrete: name the files and lines a claim rests on, and say what you could not determine instead of guessing.
Change nothing outside the checkout and post nothing to the pull request's host unless the reviewer asks for it.";

/// The longest instructions kept, in characters: our own budget, so the settings file and the
/// prompt stay small.
pub const MAX_INSTRUCTIONS_CHARS: usize = 16_000;

/// Where the instructions a conversation started with came from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstructionsKind {
    /// [`DEFAULT_INSTRUCTIONS`], unchanged.
    #[default]
    Default,
    /// A text the user wrote.
    Edited,
    /// The user removed every instruction.
    Empty,
}

/// The assistant's defaults, per agent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AssistantSettings {
    /// Off, the app shows no assistant anywhere and starts no agent CLI; kept conversations stay.
    pub enabled: bool,
    /// The agent a new conversation starts with. An agent this version does not know (one a newer
    /// version added) falls back to the default and keeps the rest of the block; so do the models.
    #[serde(deserialize_with = "crate::settings::or_default")]
    pub agent: AgentKind,
    #[serde(deserialize_with = "crate::settings::or_default")]
    pub claude_model: ModelChoice,
    #[serde(deserialize_with = "crate::settings::or_default")]
    pub codex_model: ModelChoice,
    /// The reasoning effort a new conversation with Claude Code starts with, as the CLI names it;
    /// `None` leaves it to the model (for "Fastest" the low effort it picks). Left out of the file
    /// while `None`.
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::settings::or_default"
    )]
    pub claude_effort: Option<String>,
    /// The same for Codex.
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::settings::or_default"
    )]
    pub codex_effort: Option<String>,
    /// Height of the conversation in the Overview's assistant card, in points, once the user set
    /// one; `None` fills the room the side column shows.
    pub card_height: Option<f32>,
    /// On, a citation followed from an answer opens the Files tab with a mini chat floating in a
    /// corner of it: the answer, its references and a follow-up. Off, a citation only opens the
    /// file. On by default. Stored under its own key: files written while the default was off carry
    /// `mini_chat: false`, a value nobody chose, and that old key is ignored.
    #[serde(rename = "mini_chat_beside_code")]
    pub mini_chat: bool,
    /// The corner of the Files tab's content the mini chat sits in.
    pub mini_chat_corner: MiniChatCorner,
    /// What a session may do: Read only unless the user chose Auto. A mode this version does not
    /// know reads as Read only.
    #[serde(deserialize_with = "crate::settings::or_default")]
    pub access: AccessMode,
    /// The instructions a new conversation starts with, once the user edited them; `None` is
    /// [`DEFAULT_INSTRUCTIONS`] and is left out of the file. `Some("")` is no instructions.
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::settings::or_default"
    )]
    pub instructions: Option<String>,
}

/// A corner of the Files tab's content; bottom right unless the user dragged the mini chat away.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MiniChatCorner {
    pub left: bool,
    pub top: bool,
}

impl Default for AssistantSettings {
    /// Shown: files written before the switch existed load with the assistant on.
    fn default() -> Self {
        Self {
            enabled: true,
            agent: AgentKind::default(),
            claude_model: ModelChoice::default(),
            codex_model: ModelChoice::default(),
            claude_effort: None,
            codex_effort: None,
            card_height: None,
            mini_chat: true,
            mini_chat_corner: MiniChatCorner::default(),
            access: AccessMode::default(),
            instructions: None,
        }
    }
}

impl AssistantSettings {
    /// The default model choice for `agent`.
    pub fn model(&self, agent: AgentKind) -> &ModelChoice {
        match agent {
            AgentKind::Claude => &self.claude_model,
            AgentKind::Codex => &self.codex_model,
        }
    }

    pub fn model_mut(&mut self, agent: AgentKind) -> &mut ModelChoice {
        match agent {
            AgentKind::Claude => &mut self.claude_model,
            AgentKind::Codex => &mut self.codex_model,
        }
    }

    /// The default effort for `agent`; `None` is the model's own.
    pub fn effort(&self, agent: AgentKind) -> Option<&str> {
        match agent {
            AgentKind::Claude => self.claude_effort.as_deref(),
            AgentKind::Codex => self.codex_effort.as_deref(),
        }
    }

    pub fn effort_mut(&mut self, agent: AgentKind) -> &mut Option<String> {
        match agent {
            AgentKind::Claude => &mut self.claude_effort,
            AgentKind::Codex => &mut self.codex_effort,
        }
    }

    /// The instructions a new conversation starts with: the stored text or the default.
    pub fn instructions(&self) -> &str {
        self.instructions.as_deref().unwrap_or(DEFAULT_INSTRUCTIONS)
    }

    /// Stores `text` as the instructions, cut at [`MAX_INSTRUCTIONS_CHARS`] on a char boundary. A
    /// text equal to the default (trailing whitespace ignored) stores `None`; `""` stays `Some("")`.
    pub fn set_instructions(&mut self, text: &str) {
        let kept = text
            .char_indices()
            .nth(MAX_INSTRUCTIONS_CHARS)
            .map_or(text, |(end, _)| text.get(..end).unwrap_or(text));
        self.instructions = (kept.trim_end() != DEFAULT_INSTRUCTIONS).then(|| kept.to_owned());
    }

    /// Whether the instructions are the default, edited or empty.
    pub fn instructions_kind(&self) -> InstructionsKind {
        match self.instructions.as_deref() {
            None => InstructionsKind::Default,
            Some(text) if text.trim().is_empty() => InstructionsKind::Empty,
            Some(_) => InstructionsKind::Edited,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::AssistantSettings;

    /// Files without a choice load with the mini chat on, in the bottom-right corner; the old
    /// `mini_chat: false` was a default, not a choice, so it does not turn it off.
    #[test]
    fn a_settings_file_without_the_mini_chat_choice_loads_with_it_on() {
        for json in [r#"{"enabled":true}"#, r#"{"mini_chat":false}"#] {
            let settings: AssistantSettings = serde_json::from_str(json).expect("loads");
            assert!(settings.mini_chat, "{json}");
            let corner = settings.mini_chat_corner;
            assert!(!corner.left && !corner.top, "bottom right");
        }
    }
}
