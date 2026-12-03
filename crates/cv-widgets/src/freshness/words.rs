//! What the chip says for each state: its mark, its words, its action words, its tooltip and the
//! words a card header's name ends with. The texts are those of plan section 3.

use std::time::Duration;

use cv_base::theme::icons;

use super::{ChipAction, Freshness, Next, SEPARATOR};
use crate::time_text;

/// The busy mark, an icon, or nothing, left of the label.
#[derive(Clone, Copy)]
pub(super) enum Mark {
    None,
    Icon(&'static str),
    Spinner,
}

/// What an action word does: an action for the caller, or the list of failed sources.
#[derive(Clone, Copy)]
pub(super) enum Press {
    Act(ChipAction),
    OpenSources,
}

/// An action word after the label: "Retry", "Fix".
pub(super) struct Word {
    pub(super) text: &'static str,
    pub(super) press: Press,
}

/// A state taken apart for drawing.
pub(super) struct Parts {
    pub(super) mark: Mark,
    pub(super) is_warning: bool,
    /// The chip's words without its action: "Not updated", "Checked 2 min ago".
    pub(super) label: String,
    pub(super) words: &'static [Word],
    /// The action of a click on the label itself, for states without an action word.
    pub(super) implicit: Option<ChipAction>,
}

/// The action words a chip and a card's note share: the same way out keeps its name wherever it
/// is offered.
pub mod action {
    pub const FIX: &str = "Fix";
    pub const AUTHORIZE: &str = "Authorize";
    pub const RETRY: &str = "Retry";
    pub const REMOVE_STAR: &str = "Remove star";
    pub const OPEN_REPOSITORIES: &str = "Open repositories";
    pub const CHOOSE_REPOSITORY: &str = "Choose repository";
    pub const OPEN_IN_BROWSER: &str = "Open in browser";
}

const FIX: &[Word] = &[Word { text: action::FIX, press: Press::Act(ChipAction::Fix) }];
const AUTHORIZE: &[Word] =
    &[Word { text: action::AUTHORIZE, press: Press::Act(ChipAction::Authorize) }];
const RETRY: &[Word] = &[Word { text: action::RETRY, press: Press::Act(ChipAction::Retry) }];
const SHOW: &[Word] = &[Word { text: "Show", press: Press::OpenSources }];
const OPEN_REPOSITORIES: Word =
    Word { text: action::OPEN_REPOSITORIES, press: Press::Act(ChipAction::OpenRepositories) };
const REMOVE_STAR: &[Word] = &[
    Word { text: action::REMOVE_STAR, press: Press::Act(ChipAction::RemoveStar) },
    OPEN_REPOSITORIES,
];
const ON_REPOSITORY_PAGE: &[Word] = &[OPEN_REPOSITORIES];

pub(super) fn parts(freshness: &Freshness<'_>) -> Parts {
    let warning = |icon, label: String, words| Parts {
        mark: Mark::Icon(icon),
        is_warning: true,
        label,
        words,
        implicit: None,
    };
    let quiet = |mark, label: String, implicit| Parts {
        mark,
        is_warning: false,
        label,
        words: &[],
        implicit,
    };
    match *freshness {
        Freshness::SignInNeeded { .. } => warning(icons::KEY, "Sign-in needed".into(), FIX),
        Freshness::NeedsSso { org, .. } => {
            warning(icons::KEY, format!("Needs SSO for {org}"), AUTHORIZE)
        }
        Freshness::NotFound { on_repository_page, .. } => {
            let words = if on_repository_page { ON_REPOSITORY_PAGE } else { REMOVE_STAR };
            warning(icons::WARNING, "Repository not found".into(), words)
        }
        Freshness::Failed { has_rows: true, .. } => {
            warning(icons::WARNING, "Not updated".into(), RETRY)
        }
        Freshness::Failed { has_rows: false, .. } => {
            warning(icons::WARNING, "Not loaded".into(), RETRY)
        }
        Freshness::PartlyFailed { failed, of, .. } => {
            warning(icons::WARNING, format!("{failed} of {of} not updated"), SHOW)
        }
        Freshness::Waiting { host, until, .. } => {
            let label = format!("Waiting for {host}{SEPARATOR}{}", time_text::countdown(until));
            quiet(Mark::Icon(icons::CLOCK), label, Some(ChipAction::RetryNow))
        }
        Freshness::Loading { done, of, .. } if of > 1 => {
            quiet(Mark::None, format!("Loading {done} of {of}"), None)
        }
        Freshness::Loading { .. } => quiet(Mark::None, "Loading…".into(), None),
        Freshness::Checking { .. } => quiet(Mark::Spinner, "Checking…".into(), None),
        Freshness::Saved { age, .. } => {
            quiet(Mark::None, format!("Saved {}", time_text::age(age)), Some(ChipAction::Refresh))
        }
        Freshness::Slowed { age, .. } => {
            let label = format!("Checked {}{SEPARATOR}slowed", time_text::age(age));
            quiet(Mark::None, label, Some(ChipAction::Refresh))
        }
        Freshness::Checked { age, .. } => {
            let label = format!("Checked {}", time_text::age(age));
            quiet(Mark::None, label, Some(ChipAction::Refresh))
        }
    }
}

/// The words of a click on the label itself, for its button's name.
pub(super) fn implicit_words(action: ChipAction) -> &'static str {
    match action {
        ChipAction::RetryNow => "Retry now",
        _ => "Refresh",
    }
}

/// The chip's words for a sentence: "checked 2 min ago", "waiting for GitHub".
pub(super) fn compact_text(freshness: &Freshness<'_>) -> String {
    match *freshness {
        Freshness::SignInNeeded { .. } => "sign-in needed".into(),
        Freshness::NeedsSso { org, .. } => format!("needs SSO for {org}"),
        Freshness::NotFound { .. } => "repository not found".into(),
        Freshness::Failed { has_rows: true, .. } => "not updated".into(),
        Freshness::Failed { has_rows: false, .. } => "not loaded".into(),
        Freshness::PartlyFailed { failed, of, .. } => format!("{failed} of {of} not updated"),
        Freshness::Waiting { host, .. } => format!("waiting for {host}"),
        Freshness::Loading { .. } => "loading".into(),
        Freshness::Checking { .. } => "checking".into(),
        Freshness::Saved { age, .. } => format!("saved {}", time_text::age(age)),
        Freshness::Slowed { age, .. } => format!("checked {}, slowed", time_text::age(age)),
        Freshness::Checked { age, .. } => format!("checked {}", time_text::age(age)),
    }
}

/// The chip's tooltip; `None` where the chip has none.
pub(super) fn tooltip(freshness: &Freshness<'_>) -> Option<String> {
    let checked = |prefix: &str, age: Option<Duration>| {
        age.map(|age| format!(" {prefix} checked {}.", time_text::age(age))).unwrap_or_default()
    };
    let text = match *freshness {
        Freshness::SignInNeeded { host, message, age } => {
            format!("{host} refused this connection: {message}.{}", checked("Rows were", age))
        }
        Freshness::NeedsSso { host, org, age } => format!(
            "{host} hides {org}'s pull requests until this token is authorized for single \
             sign-on.{}",
            checked("The other rows were", age)
        ),
        Freshness::NotFound { repository, host, .. } => {
            format!("{repository} no longer exists on {host}, or this token cannot see it.")
        }
        Freshness::Failed { has_rows: false, message, .. } => message.to_owned(),
        Freshness::Failed { has_rows: true, message, age, next_try } => {
            let next = next_try
                .map(|next| format!(" Next try in {}.", time_text::countdown(next)))
                .unwrap_or_default();
            format!("The last refresh failed: {message}.{}{next}", checked("Rows were", age))
        }
        Freshness::PartlyFailed { .. } | Freshness::Loading { pending: [], .. } => return None,
        Freshness::Waiting { host, at, age, .. } => format!(
            "{host} is rate-limiting this connection.{} The list refreshes on its own at {at}.",
            checked("Rows were", age)
        ),
        Freshness::Loading { pending, .. } => pending.join(", "),
        Freshness::Checking { host } => format!("Asking {host} for this list"),
        Freshness::Saved { exact, next, .. } => {
            format!("From this computer's copy of {exact}. {}", next.sentence())
        }
        Freshness::Slowed { host, until, .. } => {
            format!("{} Click to check now.", Next::Slowed { host, until }.sentence())
        }
        Freshness::Checked { exact, .. } => {
            format!("Every source of this list answered. Oldest answer: {exact}.")
        }
    };
    Some(text)
}
