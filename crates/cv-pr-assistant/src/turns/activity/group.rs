//! A turn's steps as the rows show them: each call a sub-agent made sits under the sub-agent's
//! own row ([`groups`]), one level in; a call whose sub-agent is not among the turn's steps shows
//! at the top level. A long turn draws only its last [`WINDOW`] top-level rows, with "Show {n}
//! earlier steps" above them (the rows that never fold away, above the window, are still drawn
//! above the link); the choice to show them all is view state of the turn in egui's memory,
//! never stored with the chat.

use cv_base::theme::style;
use cv_widgets::buttons;
use cv_widgets::numbers::counted;
use egui::{Id, Ui};
use review_store::{ChatStep, ChatStepKind};

/// The top-level rows a turn draws before "Show {n} earlier steps": our own bound.
pub(super) const WINDOW: usize = 60;

/// A top-level step and, in order, the indices of the calls made under it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Group {
    pub(super) index: usize,
    pub(super) children: Vec<usize>,
}

/// The tool steps of a turn (thinking is left out), each call with a `parent` under the
/// top-level step it names.
pub(super) fn groups(steps: &[ChatStep]) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();
    // The group of each top-level step, by its index in `steps`.
    let mut group_of: Vec<Option<usize>> = vec![None; steps.len()];
    for (index, step) in steps.iter().enumerate() {
        if step.kind == Some(ChatStepKind::Thinking) {
            continue;
        }
        let parent = step
            .parent
            .and_then(|parent| usize::try_from(parent).ok())
            .filter(|parent| *parent < index)
            .and_then(|parent| group_of.get(parent).copied().flatten());
        if let Some(group) = parent.and_then(|at| groups.get_mut(at)) {
            group.children.push(index);
            continue;
        }
        if let Some(slot) = group_of.get_mut(index) {
            *slot = Some(groups.len());
        }
        groups.push(Group { index, children: Vec::new() });
    }
    groups
}

/// How many of `count` top-level rows sit above the window.
pub(super) fn hidden(count: usize, shows_all: bool) -> usize {
    if shows_all { 0 } else { count.saturating_sub(WINDOW) }
}

/// "Show 10 earlier steps".
fn show_earlier(hidden: usize) -> String {
    format!("Show {}", counted(hidden, "earlier step", "earlier steps"))
}

/// The groups of the turn `id` split at the window: those above it, then the last [`WINDOW`];
/// none above once the reviewer chose to show them all.
pub(super) fn window<'a>(ui: &Ui, id: Id, groups: &'a [Group]) -> (&'a [Group], &'a [Group]) {
    let shows_all = ui.data(|data| data.get_temp::<bool>(earlier_key(id))).unwrap_or(false);
    groups.split_at(hidden(groups.len(), shows_all))
}

/// "Show {n} earlier steps" for the `left_out` groups above the window, while there are any; a
/// click on it shows them all for the turn `id`.
pub(super) fn earlier_link(ui: &mut Ui, id: Id, left_out: usize) {
    if left_out == 0 {
        return;
    }
    let text = show_earlier(left_out);
    if buttons::text_link(ui, &text, "Show every step of this turn").clicked() {
        ui.data_mut(|data| data.insert_temp(earlier_key(id), true));
    }
    ui.add_space(style::SPACE_XS);
}

fn earlier_key(id: Id) -> Id {
    id.with("earlier")
}

#[cfg(test)]
mod tests {
    use review_store::{ChatStep, ChatStepKind};

    use super::{Group, WINDOW, groups, hidden, show_earlier};

    fn call(parent: Option<u32>) -> ChatStep {
        ChatStep { kind: Some(ChatStepKind::Read), parent, ..ChatStep::default() }
    }

    fn group(index: usize, children: &[usize]) -> Group {
        Group { index, children: children.to_vec() }
    }

    /// Calls sit under the step they name, in order; thinking is no row; a parent that points
    /// nowhere, ahead or at a call that is itself under another leaves the call at the top.
    #[test]
    fn calls_sit_under_their_sub_agent() {
        let thinking = ChatStep { kind: Some(ChatStepKind::Thinking), ..ChatStep::default() };
        let agent = ChatStep { kind: Some(ChatStepKind::Agent), ..ChatStep::default() };
        let steps = [
            thinking,
            agent,
            call(Some(1)),
            call(None),
            call(Some(1)),
            call(Some(9)),
            call(Some(7)),
            call(Some(2)),
        ];
        assert_eq!(
            groups(&steps),
            [group(1, &[2, 4]), group(3, &[]), group(5, &[]), group(6, &[]), group(7, &[])]
        );
    }

    #[test]
    fn a_long_turn_shows_its_last_rows_first() {
        assert_eq!(hidden(WINDOW, false), 0);
        assert_eq!(hidden(70, false), 10);
        assert_eq!(hidden(70, true), 0, "shown all");
        assert_eq!(show_earlier(10), "Show 10 earlier steps");
        assert_eq!(show_earlier(1), "Show 1 earlier step");
    }
}
