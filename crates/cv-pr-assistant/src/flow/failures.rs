//! What a failure of the start, the session or the turn does to the conversation: a failure with
//! a fix of its own blocks ([`Block`], [`block_for`]) and keeps the question waiting for it; a
//! resumed start that lost its conversation starts once more fresh ([`super::resume`]); anything
//! else ends the question with the CLI's message.

use std::time::Duration;

use review_agent::{AgentError, AgentKind};
use review_store::TurnEnd;

use crate::{Assistant, transcript};

/// Why the conversation cannot go on, each with its own fix in the card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Block {
    /// The install guide, and "Check again".
    NotInstalled(AgentKind),
    /// A terminal to sign in, and "Check again".
    NotSignedIn(AgentKind),
    /// Git's message, and "Retry".
    Checkout(String),
    /// The agent's process ended: why, and "Restart".
    Stopped(String),
    /// The account's usage limit: when it resets (Unix seconds, when the CLI said), the other
    /// agent, and "Try again".
    Limit { kind: AgentKind, resets_at: Option<u64>, message: String },
    /// The chosen model is not available: the CLI's default model, and "Try again".
    Model { kind: AgentKind, message: String },
    /// The account cannot be used: a terminal to sign in, and "Try again".
    Account { kind: AgentKind, message: String },
    /// The conversation no longer fits the model: a new conversation, and "Try again".
    Full { kind: AgentKind },
    /// The CLI is older than the assistant needs: a terminal to update it, and "Check again".
    Outdated { kind: AgentKind, found: String, needed: String },
    /// The CLI loaded `file` from the pull request's checkout, so the session stopped before the
    /// first question: the other agent, and "Copy details".
    CheckoutConfig { kind: AgentKind, file: String },
    /// The CLI did not say which instruction and configuration files it loaded, which Auto needs:
    /// "Switch to Read only", the other agent, and "Copy details".
    ConfigNotReported { kind: AgentKind },
    /// The checkout holds the agent's changes and would have to move ([`changed_text`]): copy
    /// them as a patch, open the folder, discard them and move, or keep the checkout where it is.
    CheckoutChanged { files: Vec<String>, more: usize, commits: u32 },
    /// The checkout lost its repository copy and is marked as holding the agent's work: open the
    /// folder, or discard it and start over.
    CheckoutOrphaned,
}

impl Block {
    /// The CLI's own words, where the block carries them.
    pub(crate) fn message(&self) -> Option<&str> {
        match self {
            Block::Limit { message, .. }
            | Block::Model { message, .. }
            | Block::Account { message, .. } => Some(message),
            Block::NotInstalled(_)
            | Block::NotSignedIn(_)
            | Block::Checkout(_)
            | Block::Stopped(_)
            | Block::Full { .. }
            | Block::Outdated { .. }
            | Block::CheckoutConfig { .. }
            | Block::ConfigNotReported { .. }
            | Block::CheckoutChanged { .. }
            | Block::CheckoutOrphaned => None,
        }
    }
}

/// What the block about a changed checkout says: how many commits and files, up to three of the
/// files by name, and what moving does to them.
pub(crate) fn changed_text(files: &[String], more: usize, commits: u32) -> String {
    const NAMED: usize = 3;
    let count = files.len() + more;
    let made = match commits {
        0 => String::new(),
        1 => "made 1 commit".to_owned(),
        commits => format!("made {commits} commits"),
    };
    let changed = match count {
        0 => String::new(),
        1 => "changed 1 file".to_owned(),
        count => format!("changed {count} files"),
    };
    let did = match (made.is_empty(), changed.is_empty()) {
        (false, false) => format!("{made} and {changed}"),
        (true, _) => changed,
        (false, true) => made,
    };
    let named: Vec<&str> = files.iter().take(NAMED).map(String::as_str).collect();
    let rest = count.saturating_sub(named.len());
    let list = match (named.split_last(), rest) {
        (None, _) => String::new(),
        (Some((last, [])), 0) => format!(": {last}"),
        (Some((last, first)), 0) => format!(": {} and {last}", first.join(", ")),
        (Some(_), rest) => format!(": {} and {rest} more", named.join(", ")),
    };
    format!(
        "The agent {did} in this checkout{list}. Moving it to the new head discards these changes."
    )
}

/// The block `error` stands for, or `None` for a failure that ends the question.
pub(crate) fn block_for(error: &AgentError) -> Option<Block> {
    let block = match error {
        AgentError::NotInstalled(kind) => Block::NotInstalled(*kind),
        AgentError::NotSignedIn(kind) => Block::NotSignedIn(*kind),
        AgentError::UsageLimit { kind, resets_at, message } => {
            Block::Limit { kind: *kind, resets_at: *resets_at, message: message.clone() }
        }
        AgentError::ModelUnavailable { kind, message } => {
            Block::Model { kind: *kind, message: message.clone() }
        }
        AgentError::Account { kind, message } => {
            Block::Account { kind: *kind, message: message.clone() }
        }
        AgentError::ContextFull { kind, .. } => Block::Full { kind: *kind },
        AgentError::Outdated { kind, found, needed } => {
            Block::Outdated { kind: *kind, found: found.clone(), needed: needed.clone() }
        }
        AgentError::CheckoutConfig { kind, file } => {
            Block::CheckoutConfig { kind: *kind, file: file.clone() }
        }
        AgentError::ConfigNotReported { kind } => Block::ConfigNotReported { kind: *kind },
        AgentError::Overloaded { .. }
        | AgentError::Spawn(_)
        | AgentError::Protocol(_)
        | AgentError::Turn(_)
        | AgentError::Exited { .. }
        | AgentError::Timeout(_) => return None,
    };
    Some(block)
}

/// "Resets in 2 h 10 min" for a limit that resets at `resets_at`, seen at `now` (both Unix
/// seconds); `None` once that time has passed. Started minutes count as whole ones.
pub(crate) fn resets_in(resets_at: u64, now: u64) -> Option<String> {
    let left = resets_at.checked_sub(now).filter(|seconds| *seconds > 0)?;
    let minutes = left.div_ceil(60);
    let (hours, minutes) = (minutes / 60, minutes % 60);
    Some(match (hours, minutes) {
        (0, minutes) => format!("Resets in {minutes} min"),
        (hours, 0) => format!("Resets in {hours} h"),
        (hours, minutes) => format!("Resets in {hours} h {minutes} min"),
    })
}

/// How long until the text of [`resets_in`] changes (its count of minutes, or the reset itself):
/// the view draws it again then, since nothing else may wake an idle screen. `None` once the time
/// has passed.
pub(crate) fn resets_in_changes(resets_at: u64, now: u64) -> Option<Duration> {
    let left = resets_at.checked_sub(now).filter(|seconds| *seconds > 0)?;
    Some(Duration::from_secs((left - 1) % 60 + 1))
}

/// A failure of the start, the session or the turn. A lost resume starts the question once more
/// without it; a failure with a block keeps the question to ask again once fixed; anything else
/// ends the question with its message.
pub(crate) fn fail(assistant: &mut Assistant, error: &AgentError) {
    assistant.stop_settled();
    if assistant.resume.is_lost(error) && start_fresh(assistant) {
        return;
    }
    assistant.resume.end_start();
    if let Some(block) = block_for(error) {
        assistant.runner.end();
        assistant.block = Some(block);
        if let Some(turn) = assistant.chat.turns.last_mut()
            && matches!(turn.end, TurnEnd::Running | TurnEnd::Failed(_))
        {
            // No event of the ended session comes to end a stall of the waiting question.
            turn.stall = None;
            if assistant.pending.is_none() {
                turn.end = TurnEnd::Running;
                turn.answer.clear();
                assistant.pending = Some(turn.prompt.clone());
            }
        }
        return;
    }
    assistant.pending = None;
    match transcript::running(&mut assistant.chat) {
        Some(turn) => {
            turn.stall = None;
            turn.end = TurnEnd::Failed(error.to_string());
        }
        None if !assistant.runner.has_session() => {
            assistant.block = Some(Block::Stopped(error.to_string()));
        }
        None => {}
    }
}

/// The resumed start lost its conversation: the process ends, and the last question waits again
/// with its prompt for the fresh start. Returns whether there was a question to ask again.
fn start_fresh(assistant: &mut Assistant) -> bool {
    let Some(turn) = assistant.chat.turns.last_mut() else {
        return false;
    };
    assistant.runner.end();
    turn.end = TurnEnd::Running;
    turn.answer.clear();
    turn.steps.clear();
    turn.usage = None;
    turn.stall = None;
    assistant.pending = Some(turn.prompt.clone());
    assistant.resume.lose();
    true
}

#[cfg(test)]
mod tests {
    use review_agent::{AgentError, AgentKind};

    use super::{Block, block_for, changed_text, resets_in, resets_in_changes};

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn the_changed_checkout_names_up_to_three_files_and_the_commits() {
        let moving = "Moving it to the new head discards these changes.";
        assert_eq!(
            changed_text(&names(&["src/lib.rs"]), 0, 0),
            format!("The agent changed 1 file in this checkout: src/lib.rs. {moving}")
        );
        assert_eq!(
            changed_text(&names(&["a.rs", "b.rs", "c.rs"]), 0, 0),
            format!("The agent changed 3 files in this checkout: a.rs, b.rs and c.rs. {moving}")
        );
        let five = names(&["a.rs", "b.rs", "c.rs", "d.rs"]);
        assert_eq!(
            changed_text(&five, 1, 0),
            format!(
                "The agent changed 5 files in this checkout: a.rs, b.rs, c.rs and 2 more. {moving}"
            )
        );
        assert_eq!(
            changed_text(&names(&["a.rs", "b.rs"]), 0, 2),
            format!(
                "{} {moving}",
                "The agent made 2 commits and changed 2 files in this checkout: a.rs and b.rs."
            )
        );
        assert_eq!(
            changed_text(&[], 0, 1),
            format!("The agent made 1 commit in this checkout. {moving}")
        );
    }

    #[test]
    fn each_failure_with_a_fix_blocks_and_the_others_end_the_question() {
        let kind = AgentKind::Claude;
        let message = || "said so".to_owned();
        let blocks = [
            (AgentError::NotInstalled(kind), Some(Block::NotInstalled(kind))),
            (AgentError::NotSignedIn(kind), Some(Block::NotSignedIn(kind))),
            (
                AgentError::UsageLimit { kind, resets_at: Some(9), message: message() },
                Some(Block::Limit { kind, resets_at: Some(9), message: message() }),
            ),
            (
                AgentError::ModelUnavailable { kind, message: message() },
                Some(Block::Model { kind, message: message() }),
            ),
            (
                AgentError::Account { kind, message: message() },
                Some(Block::Account { kind, message: message() }),
            ),
            (AgentError::ContextFull { kind, message: message() }, Some(Block::Full { kind })),
            (
                AgentError::Outdated { kind, found: "2.1.100".into(), needed: "2.1.248".into() },
                Some(Block::Outdated { kind, found: "2.1.100".into(), needed: "2.1.248".into() }),
            ),
            (
                AgentError::CheckoutConfig { kind, file: "AGENTS.md".into() },
                Some(Block::CheckoutConfig { kind, file: "AGENTS.md".into() }),
            ),
            (AgentError::ConfigNotReported { kind }, Some(Block::ConfigNotReported { kind })),
            (AgentError::Overloaded { kind, message: message() }, None),
            (AgentError::Spawn(message()), None),
            (AgentError::Protocol(message()), None),
            (AgentError::Turn(message()), None),
            (AgentError::Exited { code: Some(1), stderr_tail: message() }, None),
            (AgentError::Timeout("the start"), None),
        ];
        for (error, block) in blocks {
            assert_eq!(block_for(&error), block, "{error:?}");
        }
    }

    #[test]
    fn the_reset_reads_in_hours_and_minutes_until_it_passed() {
        assert_eq!(resets_in(1_000 + 7_800, 1_000).as_deref(), Some("Resets in 2 h 10 min"));
        assert_eq!(resets_in(1_000 + 7_200, 1_000).as_deref(), Some("Resets in 2 h"));
        assert_eq!(resets_in(1_000 + 230, 1_000).as_deref(), Some("Resets in 4 min"));
        assert_eq!(resets_in(1_000, 1_000), None);
        assert_eq!(resets_in(900, 1_000), None, "the time has passed");
    }

    #[test]
    fn the_reset_text_is_drawn_again_when_its_minute_changes() {
        let after = |left: u64| resets_in_changes(1_000 + left, 1_000).map(|after| after.as_secs());
        assert_eq!(after(61), Some(1), "2 min turns into 1 min");
        assert_eq!(after(120), Some(60));
        assert_eq!(after(30), Some(30), "the reset itself");
        assert_eq!(after(0), None, "nothing left to count down");
        for left in [61, 120, 7_801] {
            let (now, then) = (1_000, 1_000 + after(left).unwrap());
            assert_ne!(resets_in(1_000 + left, now), resets_in(1_000 + left, then));
            assert_eq!(resets_in(1_000 + left, now), resets_in(1_000 + left, then - 1));
        }
    }
}
