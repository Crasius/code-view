//! The blocking states above the conversation, each naming its fix as a button (the first, the
//! primary one, is the fix; "Try again" or "Check again" asks once more as it is), and the line
//! about a conversation the CLI could not continue. The blocks about a checkout that holds the
//! agent's changes never make a discard the primary button. All are the shared inline bars of
//! [`cv_widgets::states`]: a warning for what blocks until the user acts, an error for what
//! failed. What a state needs beyond the block (the other agent, the time) comes in as plain
//! values, so the states draw without asking anything.

use cv_base::theme::icons;
use cv_services::agent_names::{cli_name, install_url};
use cv_widgets::states::{self, Action as StateAction};
use egui::Ui;
use review_agent::{AccessMode, AgentKind};

use crate::flow::failures::{changed_text, resets_in, resets_in_changes};
use crate::{Action, Block};

/// What a blocking state shows besides its block.
pub(super) struct Seen {
    /// The other agent, when a usage limit or a checkout's configuration can offer it: installed.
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
    if let Block::Limit { resets_at: Some(at), .. } = block
        && let Some(after) = resets_in_changes(*at, seen.now)
    {
        ui.ctx().request_repaint_after(after);
    }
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

/// "Copy details" for the CLI's words; none when it gave none, so no button copies nothing.
fn copy_details(message: &str) -> Option<Choice> {
    let copy = Choice::secondary(icons::COPY, "Copy details", Pick::Copy(message.to_owned()));
    (!message.trim().is_empty()).then_some(copy)
}

/// What the block about a checkout without its repository copy says.
const ORPHANED: &str = "This checkout lost its repository copy and may hold the agent's changes.";

fn open_checkout() -> Choice {
    Choice::secondary(icons::FOLDER_OPEN, "Open folder", Pick::Act(Action::OpenCheckout))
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
            let choices = [Some(sign_in()), Some(try_again()), copy_details(message)];
            warning(text, choices.into_iter().flatten().collect())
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
        Block::CheckoutConfig { kind, file } => checkout_config(*kind, file, seen),
        Block::ConfigNotReported { kind } => config_not_reported(*kind, seen),
        Block::CheckoutChanged { files, more, commits } => checkout_changed(files, *more, *commits),
        Block::CheckoutOrphaned => checkout_orphaned(),
    }
}

/// The checkout holds the agent's changes: the patch to copy (the primary button), the folder,
/// the discard, and "Not now".
fn checkout_changed(files: &[String], more: usize, commits: u32) -> State {
    let copy =
        Choice::primary(icons::COPY, "Copy changes as a patch", Pick::Act(Action::CopyChanges));
    let discard =
        Choice::secondary(icons::TRASH, "Discard and move", Pick::Act(Action::DiscardAndMove));
    let keep = Choice::secondary(icons::X, "Not now", Pick::Act(Action::KeepCheckout));
    let choices = vec![copy, open_checkout(), discard, keep];
    State { tone: Tone::Warning, text: changed_text(files, more, commits), choices }
}

/// The checkout lost its repository copy and may hold the agent's work: the folder (the primary
/// button), and the discard.
fn checkout_orphaned() -> State {
    let mut open = open_checkout();
    open.is_primary = true;
    let label = "Discard and start over";
    let discard = Choice::secondary(icons::TRASH, label, Pick::Act(Action::DiscardOrphan));
    State { tone: Tone::Warning, text: ORPHANED.to_owned(), choices: vec![open, discard] }
}

/// "Ask {other} instead" when the other agent is installed.
fn ask_other(seen: &Seen, is_primary: bool) -> Option<Choice> {
    let other = seen.other?;
    let label = format!("Ask {} instead", cli_name(other));
    let mut ask = Choice::secondary(icons::ROBOT, label, Pick::Act(Action::AskOtherAgent(other)));
    ask.is_primary = is_primary;
    Some(ask)
}

/// The CLI loaded a file of the pull request's checkout: the other agent when installed, and the
/// sentence with the file to copy, the primary button when no other agent is there.
fn checkout_config(kind: AgentKind, file: &str, seen: &Seen) -> State {
    let text = format!(
        "{} read {file} from the pull request's checkout, so Code View stopped this session \
         before the first question.",
        cli_name(kind)
    );
    let mut copy =
        Choice::secondary(icons::COPY, "Copy details", Pick::Copy(format!("{text}\n{file}")));
    copy.is_primary = seen.other.is_none();
    let choices = ask_other(seen, true).into_iter().chain([copy]).collect();
    State { tone: Tone::Warning, text, choices }
}

/// The CLI did not report the files it loaded, which Auto needs: Read only, the other agent when
/// installed, and the sentence to copy.
fn config_not_reported(kind: AgentKind, seen: &Seen) -> State {
    let text = format!(
        "{} did not report which instruction and configuration files it loaded, so Code View \
         cannot run it in Auto.",
        cli_name(kind)
    );
    let read_only = Choice::primary(
        icons::SHIELD_CHECK,
        "Switch to Read only",
        Pick::Act(Action::Access(AccessMode::ReadOnly)),
    );
    let copy = Choice::secondary(icons::COPY, "Copy details", Pick::Copy(text.clone()));
    let choices = [Some(read_only), ask_other(seen, false), Some(copy)];
    State { tone: Tone::Warning, text, choices: choices.into_iter().flatten().collect() }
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
    let mut choices: Vec<Choice> = ask_other(seen, true).into_iter().collect();
    let mut again = try_again();
    again.is_primary = seen.other.is_none();
    choices.push(again);
    choices.extend(copy_details(message));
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
