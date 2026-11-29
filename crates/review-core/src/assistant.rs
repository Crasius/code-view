//! The pull request assistant's shared vocabulary: which coding agent CLI answers, which model it
//! is asked for and how much it may do. The store keeps the defaults, `review-agent` drives the
//! CLI.

use serde::{Deserialize, Serialize};

/// The coding agent CLI the assistant drives. Both run as the unmodified, signed-in CLI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum AgentKind {
    #[default]
    Claude,
    Codex,
}

impl AgentKind {
    pub const ALL: [Self; 2] = [Self::Claude, Self::Codex];

    /// The product name shown in the chat and in Settings.
    pub fn label(self) -> &'static str {
        match self {
            Self::Claude => "Claude",
            Self::Codex => "Codex",
        }
    }
}

/// How much the agent's CLI may do in the pull request's checkout. One setting for every
/// conversation; a switch takes effect from the next question.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessMode {
    /// The CLI reads the checkout and runs only commands that change nothing.
    #[default]
    ReadOnly,
    /// The CLI runs in its own auto mode, with the user's setup and environment.
    Auto,
}

impl AccessMode {
    pub const ALL: [Self; 2] = [Self::ReadOnly, Self::Auto];

    /// The mode's name in Settings and in the chat.
    pub fn label(self) -> &'static str {
        match self {
            Self::ReadOnly => "Read only",
            Self::Auto => "Auto",
        }
    }
}

/// The model a new conversation asks the CLI for.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ModelChoice {
    /// The CLI's fastest, cheapest model, picked from what the CLI offers when the chat starts.
    #[default]
    Fastest,
    /// Whatever the CLI itself is configured to use.
    CliDefault,
    /// A model id exactly as the CLI lists or accepts it.
    Named(String),
}

#[cfg(test)]
mod tests {
    use super::AccessMode;

    /// Settings without the key start in Read only; both modes keep their stored names.
    #[test]
    fn access_starts_read_only_and_keeps_its_stored_names() {
        assert_eq!(AccessMode::default(), AccessMode::ReadOnly);
        for (mode, stored) in
            [(AccessMode::ReadOnly, "\"read_only\""), (AccessMode::Auto, "\"auto\"")]
        {
            assert_eq!(serde_json::to_string(&mode).unwrap(), stored);
            assert_eq!(serde_json::from_str::<AccessMode>(stored).unwrap(), mode);
        }
    }
}
