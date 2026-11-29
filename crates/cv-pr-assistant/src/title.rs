//! The title line's buttons of card and panel, right to left: expand or collapse, "Continue in
//! terminal", and a new conversation. A new conversation takes one click and asks nothing: the empty
//! conversation offers Undo until the next question goes out. A running answer is stopped by it;
//! Undo brings that conversation back with the answer as far as it came. The agent and model
//! chip ([`super::chip`]) sits left of them.

use cv_base::platform::shortcut;
use cv_base::theme::icons;
use cv_pr_session::assistant_link::OPEN_SHORTCUT;
use cv_services::Services;
use cv_widgets::buttons;
use egui::{Key, KeyboardShortcut, Modifiers, Response, Ui};
use review_agent::AgentKind;

use super::chip;
use super::{Action, Assistant};

/// Starts a new conversation while the assistant has the keys: the panel is open, or the card is
/// armed (a click or the focus went into it). The conventional "new" key, free elsewhere in the
/// app.
pub(crate) const NEW_SHORTCUT: &str = shortcut!(command "N");
pub(crate) const NEW_KEY: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::N);

/// What a title line shows besides its buttons, read before the card or panel borrows the
/// assistant.
pub struct TitleLine {
    /// Why "Continue in terminal" is disabled ([`Assistant::terminal_block`]).
    terminal_block: Option<&'static str>,
    /// What the terminal of the conversation's agent loads, the button's second hover line.
    terminal_loads: &'static str,
    /// The chip's label.
    chip: String,
}

impl TitleLine {
    pub(super) fn new(assistant: &Assistant, services: &mut Services) -> Self {
        Self {
            terminal_block: assistant.terminal_block(),
            terminal_loads: terminal_loads(assistant.chat.agent),
            chip: chip::label(assistant, services),
        }
    }
}

/// What the agent's CLI loads in the terminal ([`review_agent::terminal_command`]): the user's own
/// settings, none of the checkout's, except what a yes to Codex's trust question lets in.
fn terminal_loads(agent: AgentKind) -> &'static str {
    match agent {
        AgentKind::Claude => concat!(
            "Opens Claude Code in this checkout with your own settings. The pull request's own ",
            "CLAUDE.md and .claude folder stay off."
        ),
        AgentKind::Codex => concat!(
            "Opens Codex in this checkout with your own settings and without the pull request's ",
            "AGENTS.md. If Codex asks whether to trust this folder, a yes loads the pull ",
            "request's .codex settings."
        ),
    }
}

/// What the title line gave this frame: the button clicked, and the chip, whose menu the
/// conversation's head opens.
pub struct TitleOutput {
    pub(super) click: Option<Action>,
    pub(super) chip: Response,
}

/// The card's title-line controls.
pub fn card_action(ui: &mut Ui, line: &TitleLine) -> TitleOutput {
    let tooltip = format!("Expand ({OPEN_SHORTCUT})");
    let expand = buttons::icon(ui, icons::ARROWS_OUT_SIMPLE, &tooltip).clicked();
    let others = terminal_new_and_chip(ui, line);
    if expand { TitleOutput { click: Some(Action::Expand), ..others } } else { others }
}

/// The panel's title-line controls, as the card's with collapse in place of expand.
pub(super) fn panel_action(ui: &mut Ui, line: &TitleLine) -> TitleOutput {
    let collapse = buttons::icon(ui, icons::ARROWS_IN_SIMPLE, "Collapse (Esc)").clicked();
    let others = terminal_new_and_chip(ui, line);
    if collapse { TitleOutput { click: Some(Action::Collapse), ..others } } else { others }
}

/// "Continue in terminal", then "New conversation" left of it, then the chip.
fn terminal_new_and_chip(ui: &mut Ui, line: &TitleLine) -> TitleOutput {
    let terminal = terminal_button(ui, line.terminal_block, line.terminal_loads);
    let tooltip = format!("New conversation ({NEW_SHORTCUT})");
    let new = buttons::icon(ui, icons::PLUS, &tooltip).clicked();
    let chip = chip::in_title(ui, &line.chip);
    let click = if terminal {
        Some(Action::ContinueInTerminal)
    } else {
        new.then_some(Action::NewConversation)
    };
    TitleOutput { click, chip }
}

/// "Continue in terminal": the agent's CLI in the pull request's checkout, resuming this
/// conversation's session once there is one; its hover says what the CLI loads there (`loads`).
/// Disabled with the reason `block` names.
fn terminal_button(ui: &mut Ui, block: Option<&'static str>, loads: &str) -> bool {
    let shown = ui.add_enabled_ui(block.is_none(), |ui| {
        buttons::icon(ui, icons::TERMINAL_WINDOW, "Continue in terminal").on_hover_text(loads)
    });
    match block {
        Some(why) => shown.inner.on_disabled_hover_text(why).clicked(),
        None => shown.inner.clicked(),
    }
}
