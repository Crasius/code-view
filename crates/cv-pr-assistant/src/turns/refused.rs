//! The calm line under a finished turn whose calls the CLI refused, with its way on. In Read
//! only: "Read only refused 2 steps." with "Switch to Auto and ask again" (on the last turn) and
//! "Switch to Auto". In Auto, where the CLI refused for its own reasons: "Claude Code refused 2
//! steps." with "Copy details", the refused calls and their reasons. Notices are no steps, and a
//! call the reviewer answered (denied, or ended by Stop) is the reviewer's, not a refusal of the
//! mode.

use cv_base::theme::{icons, style};
use cv_widgets::numbers::counted;
use cv_widgets::states::{self, Action as StateAction};
use egui::Ui;
use review_agent::AccessMode;
use review_store::{ChatStep, ChatTurn};

use crate::Action;

pub(crate) const ASK_AGAIN_IN_AUTO: &str = "Switch to Auto and ask again";
pub(crate) const SWITCH_TO_AUTO: &str = "Switch to Auto";
pub(crate) const COPY_DETAILS: &str = "Copy details";

/// The steps of `turn` the CLI refused.
fn refused(turn: &ChatTurn) -> impl Iterator<Item = &ChatStep> {
    turn.steps
        .iter()
        .filter(|step| step.refused.is_some() && !step.is_notice && step.asked.is_none())
}

/// "Read only refused 3 steps." in Read only, "Claude Code refused 1 step." in Auto, with
/// `agent` the CLI's name.
pub(super) fn text(count: usize, access: AccessMode, agent: &str) -> String {
    let steps = counted(count, "step", "steps");
    match access {
        AccessMode::ReadOnly => format!("{} refused {steps}.", access.label()),
        AccessMode::Auto => format!("{agent} refused {steps}."),
    }
}

/// One line per refused call, "Bash git push: Code View runs this conversation in Read only.",
/// as "Copy details" copies them.
fn details(turn: &ChatTurn) -> String {
    refused(turn)
        .map(|step| {
            let reason = step.refused.as_deref().unwrap_or_default();
            format!("{} {}: {reason}", step.tool, step.detail)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The line under turn `turn_index`, `turn`, when the CLI refused any of its calls; the
/// conversation runs in `access`, `is_last` says whether the turn can be asked again.
pub(super) fn line(
    ui: &mut Ui,
    turn_index: usize,
    turn: &ChatTurn,
    access: AccessMode,
    agent: &str,
    is_last: bool,
) -> Option<Action> {
    let count = refused(turn).count();
    if count == 0 {
        return None;
    }
    let text = text(count, access, agent);
    ui.add_space(style::SPACE_XS);
    match access {
        AccessMode::ReadOnly => {
            let mut picks = Vec::new();
            if is_last {
                let again = StateAction::primary(icons::ARROW_CLOCKWISE, ASK_AGAIN_IN_AUTO);
                picks.push((again, Action::AskAgainInAuto(turn_index)));
            }
            let switch = if is_last {
                StateAction::secondary(icons::SHIELD_CHECK, SWITCH_TO_AUTO)
            } else {
                StateAction::primary(icons::SHIELD_CHECK, SWITCH_TO_AUTO)
            };
            picks.push((switch, Action::Access(AccessMode::Auto)));
            let actions: Vec<StateAction<'_>> = picks.iter().map(|(action, _)| *action).collect();
            let index = states::warning_with_actions(ui, &text, &actions)?;
            picks.into_iter().nth(index).map(|(_, picked)| picked)
        }
        AccessMode::Auto => {
            let copy = [StateAction::secondary(icons::COPY, COPY_DETAILS)];
            if states::warning_with_actions(ui, &text, &copy).is_some() {
                ui.ctx().copy_text(details(turn));
            }
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use review_agent::AccessMode;
    use review_store::{AskOutcome, ChatStep, ChatTurn};

    use super::{details, refused, text};

    #[test]
    fn the_line_counts_the_steps_and_names_who_refused_them() {
        let read_only = AccessMode::ReadOnly;
        assert_eq!(text(1, read_only, "Claude Code"), "Read only refused 1 step.");
        assert_eq!(text(3, read_only, "Claude Code"), "Read only refused 3 steps.");
        assert_eq!(text(1, AccessMode::Auto, "Codex"), "Codex refused 1 step.");
        assert_eq!(text(3, AccessMode::Auto, "Claude Code"), "Claude Code refused 3 steps.");
    }

    /// A notice and a call the reviewer answered are no refusals of the mode.
    #[test]
    fn notices_and_answered_calls_are_not_counted() {
        let step = |tool: &str, detail: &str, reason: Option<&str>| ChatStep {
            tool: tool.into(),
            detail: detail.into(),
            refused: reason.map(str::to_owned),
            ..ChatStep::default()
        };
        let reason = "Code View runs this conversation in Read only.";
        let turn = ChatTurn {
            steps: vec![
                step("Bash", "git push", Some(reason)),
                step("Read", "src/a.rs", None),
                ChatStep { is_notice: true, ..step("", "Claude Code asked x.", Some(reason)) },
                ChatStep {
                    asked: Some(AskOutcome::Denied("Not now.".into())),
                    ..step("Bash", "rm -r target", Some("Denied"))
                },
                step("Edit", "src/b.rs", Some(reason)),
            ],
            ..ChatTurn::default()
        };
        assert_eq!(refused(&turn).count(), 2);
        assert_eq!(
            details(&turn),
            format!("Bash git push: {reason}\nEdit src/b.rs: {reason}"),
            "Copy details names each refused call with its reason"
        );
    }
}
