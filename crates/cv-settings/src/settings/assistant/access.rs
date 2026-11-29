//! Settings → Assistant → Access: Read only or Auto, what the chosen mode lets the agent do, and
//! the line that holds for both. The chip of a conversation writes the same setting ("Access,
//! from the next question"); nothing here switches the mode by itself.

use cv_base::theme::{self, style};
use cv_services::Services;
use cv_widgets::tabs::{self, Segment};
use egui::{RichText, Ui};
use review_core::AccessMode;

/// What Read only lets the agent do; true for both CLIs as `review-agent` launches them.
const READ_ONLY_TEXT: &str = concat!(
    "The agent reads the pull request's checkout and runs only commands that change nothing. ",
    "Claude Code runs without your settings, hooks, skills, plugins and MCP servers; Codex runs ",
    "with your config.toml, but without its apps, plugins, hooks and MCP servers. The hosts' ",
    "tokens are removed from the agent's environment."
);

/// What Auto lets the agent do: everything the user may, which is why it names the user's
/// accounts and git configuration.
const AUTO_TEXT: &str = concat!(
    "The agent runs in its CLI's own auto mode with your settings, skills, hooks, sub-agents, ",
    "plugins, MCP servers and environment. It runs as you: it can edit files and run commands in ",
    "the checkout and elsewhere on this computer, reach the network and your accounts (for ",
    "example with gh or git push), and change Code View's own copy of the repository and your ",
    "git configuration. When its CLI asks you something, the question shows in the conversation."
);

/// The line under either mode. Its second sentence holds as far as live probes of Claude Code
/// 2.1.332 showed it, whose recordings are not in the repository; for Codex it rests on the
/// protocol's source. One constant, so it changes in one place.
const ALWAYS_TEXT: &str = concat!(
    "Applies from the next question. The pull request's own CLAUDE.md, AGENTS.md, .claude and ",
    ".codex folders and .mcp.json are not loaded; a session that reports one of them is stopped ",
    "before the first question."
);

/// What `mode` lets the agent do, in the words of Settings.
fn mode_text(mode: AccessMode) -> &'static str {
    match mode {
        AccessMode::ReadOnly => READ_ONLY_TEXT,
        AccessMode::Auto => AUTO_TEXT,
    }
}

/// The segments, then the chosen mode's text and the line that always shows; true when the mode
/// changed.
pub(super) fn control(ui: &mut Ui, services: &mut Services) -> bool {
    let palette = theme::palette(ui.ctx());
    let options = AccessMode::ALL.map(|mode| Segment::new(mode, mode.label()));
    let access = &mut services.settings.assistant.access;
    let changed = tabs::segments(ui, access, &options);
    for text in [mode_text(*access), ALWAYS_TEXT] {
        ui.add_space(style::SPACE_S);
        ui.add(egui::Label::new(RichText::new(text).color(palette.text_secondary)).wrap());
    }
    changed
}

#[cfg(test)]
mod tests {
    use review_core::AccessMode;

    use super::{ALWAYS_TEXT, mode_text};

    #[test]
    fn each_mode_says_what_the_agent_may_do() {
        assert_eq!(
            mode_text(AccessMode::ReadOnly),
            "The agent reads the pull request's checkout and runs only commands that change \
             nothing. Claude Code runs without your settings, hooks, skills, plugins and MCP \
             servers; Codex runs with your config.toml, but without its apps, plugins, hooks and \
             MCP servers. The hosts' tokens are removed from the agent's environment."
        );
        assert_eq!(
            mode_text(AccessMode::Auto),
            "The agent runs in its CLI's own auto mode with your settings, skills, hooks, \
             sub-agents, plugins, MCP servers and environment. It runs as you: it can edit files \
             and run commands in the checkout and elsewhere on this computer, reach the network \
             and your accounts (for example with gh or git push), and change Code View's own copy \
             of the repository and your git configuration. When its CLI asks you something, the \
             question shows in the conversation."
        );
    }

    #[test]
    fn auto_names_the_accounts_and_the_git_configuration_it_can_change() {
        let auto = mode_text(AccessMode::Auto);
        assert!(auto.contains("git push") && auto.contains("your git configuration"), "{auto}");
        assert!(!mode_text(AccessMode::ReadOnly).contains("Auto"), "Read only promises no Auto");
    }

    #[test]
    fn the_line_under_both_modes_says_when_it_applies_and_what_is_not_loaded() {
        assert_eq!(
            ALWAYS_TEXT,
            "Applies from the next question. The pull request's own CLAUDE.md, AGENTS.md, .claude \
             and .codex folders and .mcp.json are not loaded; a session that reports one of them \
             is stopped before the first question."
        );
    }
}
