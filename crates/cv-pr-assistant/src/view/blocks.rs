//! The blocking states above the conversation, each naming its fix as a button (the first, the
//! primary one, is the fix; "Try again" or "Check again" asks once more as it is), and the line
//! about a conversation the CLI could not continue. All are the shared inline bars of
//! [`cv_widgets::states`]: a warning for what blocks until the user acts, an error for what
//! failed. What a state needs beyond the block (the other agent, the time) comes in as plain
//! values, so the states draw without asking anything.

use cv_base::theme::icons;
use cv_services::agent_names::{cli_name, install_url};
use cv_widgets::states::{self, Action as StateAction};
use egui::Ui;
use review_agent::AgentKind;

use crate::flow::failures::resets_in;
use crate::{Action, Block};

/// What a blocking state shows besides its block.
pub(super) struct Seen {
    /// The other agent, when a usage limit can offer it: installed.
    pub(super) other: Option<AgentKind>,
    /// The wall clock in Unix seconds, for the time until a limit resets.
    pub(super) now: u64,
}

/// How a state looks: blocked until the user acts, or failed.
#[derive(Clone, Copy)]
enum Tone {
    Warning,
    Error,
}

/// What a state's button does.
enum Pick {
    Act(Action),
    /// Copies the text (the CLI's own words).
    Copy(String),
    /// Opens the page in the browser.
    Open(&'static str),
}

/// One button of a state.
struct Choice {
    icon: &'static str,
    label: String,
    is_primary: bool,
    pick: Pick,
}

impl Choice {
    fn primary(icon: &'static str, label: impl Into<String>, pick: Pick) -> Self {
        Self { icon, label: label.into(), is_primary: true, pick }
    }

    fn secondary(icon: &'static str, label: impl Into<String>, pick: Pick) -> Self {
        Self { icon, label: label.into(), is_primary: false, pick }
    }
}

/// A state's tone, text and buttons.
struct State {
    tone: Tone,
    text: String,
    choices: Vec<Choice>,
}

/// A blocking state and its fix.
pub(super) fn block_state(ui: &mut Ui, block: &Block, seen: &Seen) -> Option<Action> {
    draw(ui, state(block, seen))
}

/// The line after a resumed conversation was lost and the question started a new one.
pub(super) fn restarted(ui: &mut Ui, kind: AgentKind) -> Option<Action> {
    let text = format!(
        "{} could not continue the earlier conversation, so this question started a new one. It \
         does not know the earlier answers.",
        cli_name(kind)
    );
    let choices = vec![
        Choice::secondary(
            icons::TERMINAL_WINDOW,
            "Open the earlier conversation in a terminal",
            Pick::Act(Action::OpenEarlierConversation),
        ),
        Choice::secondary(icons::X, "Dismiss", Pick::Act(Action::DismissRestarted)),
    ];
    draw(ui, State { tone: Tone::Warning, text, choices })
}

fn try_again() -> Choice {
    Choice::secondary(icons::ARROW_CLOCKWISE, "Try again", Pick::Act(Action::Resume))
}

fn copy_details(message: &str) -> Choice {
    Choice::secondary(icons::COPY, "Copy details", Pick::Copy(message.to_owned()))
}

fn check_again() -> Choice {
    Choice::secondary(icons::ARROW_CLOCKWISE, "Check again", Pick::Act(Action::CheckAgain))
}

fn state(block: &Block, seen: &Seen) -> State {
    let warning = |text: String, choices: Vec<Choice>| State { tone: Tone::Warning, text, choices };
    match block {
        Block::NotInstalled(kind) => {
            let install = Choice::primary(
                icons::ARROW_SQUARE_OUT,
                format!("Install {}", cli_name(*kind)),
                Pick::Open(install_url(*kind)),
            );
            let text = format!("{} is not installed on this computer.", cli_name(*kind));
            warning(text, vec![install, check_again()])
        }
        Block::NotSignedIn(kind) => {
            let sign_in = sign_in();
            let text = format!(
                "{} is installed but not signed in. You sign in in the terminal; Code View never \
                 sees the login.",
                cli_name(*kind)
            );
            warning(text, vec![sign_in, check_again()])
        }
        Block::Checkout(message) => {
            let retry = Choice::primary(icons::ARROW_CLOCKWISE, "Retry", Pick::Act(Action::Resume));
            let text = format!("The checkout for the agent failed: {message}");
            State { tone: Tone::Error, text, choices: vec![retry] }
        }
        Block::Stopped(message) => {
            let restart =
                Choice::primary(icons::ARROW_CLOCKWISE, "Restart", Pick::Act(Action::Resume));
            let text = format!("The agent stopped: {message}");
            State { tone: Tone::Error, text, choices: vec![restart] }
        }
        Block::Limit { kind, resets_at, message } => limit(*kind, *resets_at, message, seen),
        Block::Model { kind, message } => {
            let default = Choice::primary(
                icons::ROBOT,
                "Use the CLI default model",
                Pick::Act(Action::UseCliDefaultModel),
            );
            let text = format!("{} cannot use this model: {message}", cli_name(*kind));
            warning(text, vec![default, try_again()])
        }
        Block::Account { kind, message } => {
            let text =
                format!("{} reported a problem with the account: {message}", cli_name(*kind));
            warning(text, vec![sign_in(), try_again(), copy_details(message)])
        }
        Block::Full { kind } => {
            let fresh = Choice::primary(
                icons::PLUS,
                "Ask in a new conversation",
                Pick::Act(Action::AskInNewConversation),
            );
            let text =
                format!("This conversation is too long for {} to continue.", cli_name(*kind));
            warning(text, vec![fresh, try_again()])
        }
        Block::Outdated { kind, found, needed } => {
            let text = format!(
                "{} {found} is too old. The assistant needs {needed} or newer.",
                cli_name(*kind)
            );
            warning(text, outdated_choices(*kind))
        }
    }
}

fn sign_in() -> Choice {
    Choice::primary(icons::TERMINAL_WINDOW, "Sign in in a terminal", Pick::Act(Action::SignIn))
}

/// The usage limit: when it resets, the other agent when it is installed, "Try again" and the
/// CLI's words to copy.
fn limit(kind: AgentKind, resets_at: Option<u64>, message: &str, seen: &Seen) -> State {
    let reset = resets_at.and_then(|at| resets_in(at, seen.now));
    let mut text = format!("{} reached its usage limit.", cli_name(kind));
    if let Some(reset) = reset {
        text = format!("{text} {reset}.");
    }
    if !message.is_empty() {
        text = format!("{text}\n{message}");
    }
    let mut choices = Vec::with_capacity(3);
    if let Some(other) = seen.other {
        let label = format!("Ask {} instead", cli_name(other));
        choices.push(Choice::primary(icons::ROBOT, label, Pick::Act(Action::AskOtherAgent(other))));
    }
    let mut again = try_again();
    again.is_primary = seen.other.is_none();
    choices.extend([again, copy_details(message)]);
    State { tone: Tone::Warning, text, choices }
}

/// The CLI is too old: its own update in a terminal, or for a CLI without one its install guide;
/// then "Check again".
fn outdated_choices(kind: AgentKind) -> Vec<Choice> {
    let update = if review_agent::update_command(kind).is_some() {
        Choice::primary(
            icons::TERMINAL_WINDOW,
            "Update in a terminal",
            Pick::Act(Action::UpdateCli),
        )
    } else {
        let label = format!("Install {}", cli_name(kind));
        Choice::primary(icons::ARROW_SQUARE_OUT, label, Pick::Open(install_url(kind)))
    };
    vec![update, check_again()]
}

/// Draws `state`; the action of the clicked button, after copying or opening what it names.
fn draw(ui: &mut Ui, state: State) -> Option<Action> {
    let actions: Vec<StateAction<'_>> = state
        .choices
        .iter()
        .map(|choice| {
            if choice.is_primary {
                StateAction::primary(choice.icon, &choice.label)
            } else {
                StateAction::secondary(choice.icon, &choice.label)
            }
        })
        .collect();
    let clicked = match state.tone {
        Tone::Warning => states::warning_with_actions(ui, &state.text, &actions),
        Tone::Error => states::error_with_actions(ui, &state.text, &actions),
    }?;
    match state.choices.into_iter().nth(clicked)?.pick {
        Pick::Act(action) => Some(action),
        Pick::Copy(text) => {
            ui.ctx().copy_text(text);
            None
        }
        Pick::Open(url) => {
            ui.ctx().open_url(egui::OpenUrl::new_tab(url));
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use review_agent::AgentKind;

    use super::{Pick, Seen, state};
    use crate::{Action, Block};

    fn limit(resets_at: Option<u64>) -> Block {
        let message = "You've hit your limit".to_owned();
        Block::Limit { kind: AgentKind::Claude, resets_at, message }
    }

    fn actions(seen: &Seen, block: &Block) -> Vec<Option<Action>> {
        let picks = state(block, seen).choices.into_iter().map(|choice| choice.pick);
        picks.map(|pick| if let Pick::Act(action) = pick { Some(action) } else { None }).collect()
    }

    #[test]
    fn a_usage_limit_offers_the_other_agent_only_when_it_is_installed() {
        let with_codex = Seen { other: Some(AgentKind::Codex), now: 1_000 };
        let shown = state(&limit(Some(1_000 + 7_800)), &with_codex);
        assert_eq!(
            shown.text,
            "Claude Code reached its usage limit. Resets in 2 h 10 min.\nYou've hit your limit"
        );
        let offered = actions(&with_codex, &limit(None));
        assert_eq!(
            offered,
            [Some(Action::AskOtherAgent(AgentKind::Codex)), Some(Action::Resume), None]
        );

        let alone = Seen { other: None, now: 1_000 };
        let shown = state(&limit(Some(900)), &alone);
        assert_eq!(shown.text, "Claude Code reached its usage limit.\nYou've hit your limit");
        assert!(shown.choices[0].is_primary, "Try again is the fix left");
        assert_eq!(actions(&alone, &limit(None)), [Some(Action::Resume), None]);
    }

    #[test]
    fn a_cli_without_its_own_update_links_its_install_guide() {
        let seen = Seen { other: None, now: 0 };
        let outdated = |kind| Block::Outdated { kind, found: "1".into(), needed: "2".into() };
        assert_eq!(
            actions(&seen, &outdated(AgentKind::Claude)),
            [Some(Action::UpdateCli), Some(Action::CheckAgain)]
        );
        assert_eq!(actions(&seen, &outdated(AgentKind::Codex)), [None, Some(Action::CheckAgain)]);
    }
}
