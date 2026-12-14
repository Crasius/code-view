//! The editor of an open pull request's title, description and target branch, shown on its page
//! in place of the tab content. It opens on what the page shows, focus in the title; Ctrl+Enter
//! saves from any field, Esc or Cancel leaves (the description asks first when it was changed).
//! Saving sends only the parts that changed, in one request (`LifecycleAction::Edit`), and the
//! page shows them at once; the editor stays open, busy, until the platform answered, and keeps
//! the text with the failure when it refused.
//!
//! Holds the draft while open and the target branch lists (`branches::Branches`); nothing once
//! closed.

use cv_base::theme::{self, icons, style};
use cv_editor::markdown_editor::{self, Outcome};
use cv_pr_session::actions::{ActionRunner, Ticket};
use cv_pr_session::lifecycle::LifecycleAction;
use cv_pr_session::session::PullRequestSession;
use cv_services::Services;
use cv_widgets::{copy_chip, glyph, states};
use egui::{Id, RichText, Ui};
use review_core::{PullRequestDetail, PullRequestEdit};

use crate::branches::Branches;
use crate::form::{self, BranchPicker, SUBMIT_KEYS};

/// The parts as the page showed them when the editor opened, and as edited.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Parts {
    title: String,
    description: String,
    target: String,
}

struct Draft {
    was: Parts,
    now: Parts,
    grab_title: bool,
    /// The title was emptied when Save was asked.
    is_title_missing: bool,
}

/// What changed between `was` and `now`, the title trimmed; `None` for the parts that did not.
fn edit_of(was: &Parts, now: &Parts) -> PullRequestEdit {
    let changed = |was: &str, now: &str| (was != now).then(|| now.to_owned());
    PullRequestEdit {
        title: changed(was.title.trim(), now.title.trim()),
        description: changed(&was.description, &now.description),
        target_branch: changed(&was.target, &now.target),
    }
}

#[derive(Default)]
pub struct PullRequestEditor {
    draft: Option<Draft>,
    branches: Branches,
    saving: Option<Ticket>,
}

impl PullRequestEditor {
    pub fn is_open(&self) -> bool {
        self.draft.is_some()
    }

    /// Opens on what `detail` shows and lists the repository's branches for the target picker.
    pub fn open(
        &mut self,
        detail: &PullRequestDetail,
        session: &PullRequestSession,
        services: &mut Services,
    ) {
        let parts = Parts {
            title: detail.summary.title.clone(),
            description: detail.description.clone(),
            target: detail.summary.target_branch.clone(),
        };
        self.draft = Some(Draft {
            was: parts.clone(),
            now: parts,
            grab_title: true,
            is_title_missing: false,
        });
        self.saving = None;
        self.branches.load(services, &session.key.connection_id, &session.key.repository_key);
    }

    fn close(&mut self) {
        self.draft = None;
        self.saving = None;
        self.branches = Branches::default();
    }

    /// The form, while open; closes itself on Cancel, Esc and a saved edit.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        session: &PullRequestSession,
        services: &mut Services,
        actions: &mut ActionRunner,
    ) {
        if self.branches.poll() {
            ui.ctx().request_repaint();
        }
        if let Some(ticket) = self.saving
            && actions.outcome(ticket) == Some(true)
        {
            self.close();
            return;
        }
        let is_saving = self.saving.is_some_and(|ticket| actions.is_running(ticket));
        let failure = self.saving.and_then(|ticket| actions.failure(ticket)).map(str::to_owned);
        let Some(draft) = self.draft.as_mut() else {
            return;
        };
        let title_id = Id::unique(("pull_request_editor_title", &session.key));
        let keys = form::keys(ui, title_id);
        if keys.leave {
            self.close();
            return;
        }
        let mut wants_save = keys.submit;

        ui.spacing_mut().item_spacing.y = style::SPACE_S;
        ui.label(RichText::new("Edit pull request").size(style::SECTION_SIZE).strong());
        ui.add_space(style::SPACE_S);

        target_row(ui, services, &mut self.branches, session, draft, is_saving);
        ui.add_space(style::SPACE_M);

        form::label(ui, "Title");
        let grab = std::mem::take(&mut draft.grab_title);
        let title = form::title_field(ui, title_id, &mut draft.now.title, grab);
        if title.changed() && !draft.now.title.trim().is_empty() {
            draft.is_title_missing = false;
        }
        if draft.is_title_missing {
            form::problem(ui, "A pull request needs a title.");
        }
        ui.add_space(style::SPACE_M);

        form::label(ui, "Description");
        if let Some(failure) = &failure {
            let retry = [states::Action::primary(icons::ARROW_CLOCKWISE, "Retry")];
            if states::error_with_actions(ui, &format!("Saving failed: {failure}"), &retry)
                .is_some()
            {
                wants_save = true;
            }
        }
        let outcome = markdown_editor::show(
            ui,
            Id::unique(("pull_request_editor_description", &session.key)),
            &mut draft.now.description,
            &markdown_editor::Options {
                hint: "Describe the change",
                submit_label: "Save",
                can_cancel: true,
                is_busy: is_saving,
                min_rows: 12,
                initial: Some(&draft.was.description),
                platform: Some(session.kind),
                footer_hint: Some(SUBMIT_KEYS),
                allows_empty: true,
                ..markdown_editor::Options::default()
            },
        );
        match outcome {
            Some(Outcome::Submitted { .. }) => wants_save = true,
            Some(Outcome::Cancelled) => {
                self.close();
                return;
            }
            Some(Outcome::Dismissed) | None => {}
        }
        if wants_save && !is_saving {
            self.save(session, services, actions);
        }
    }

    /// Sends what changed; names an emptied title instead, and closes when nothing changed.
    fn save(
        &mut self,
        session: &PullRequestSession,
        services: &Services,
        actions: &mut ActionRunner,
    ) {
        let Some(draft) = self.draft.as_mut() else {
            return;
        };
        if draft.now.title.trim().is_empty() {
            draft.is_title_missing = true;
            draft.grab_title = true;
            return;
        }
        let edit = edit_of(&draft.was, &draft.now);
        if edit.is_empty() {
            self.close();
            return;
        }
        if let Some(ticket) = LifecycleAction::Edit(edit).start(session, services, actions) {
            self.saving = Some(ticket);
        }
    }
}

/// The fixed source branch, then the target picker, and what changing the target does.
fn target_row(
    ui: &mut Ui,
    services: &Services,
    branches: &mut Branches,
    session: &PullRequestSession,
    draft: &mut Draft,
    is_saving: bool,
) {
    let palette = theme::palette(ui.ctx());
    form::label(ui, "Branches");
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = style::SPACE_S;
        let source =
            session.detail.ready().map_or("", |detail| detail.summary.source_branch.as_str());
        let width = copy_chip::width(ui, source).min(form::BRANCH_WIDTH);
        copy_chip::show(ui, icons::GIT_BRANCH, source, "Copy branch name", width);
        let into = ui.label(
            RichText::new(format!("{} into", icons::ARROW_RIGHT)).color(palette.text_secondary),
        );
        glyph::speak_as(&into, "into");
        let picker = BranchPicker {
            id_salt: "edit_target",
            name: "Target branch",
            current: Some(&draft.now.target),
            is_enabled: !is_saving,
            width: form::BRANCH_WIDTH,
        };
        if let Some(picked) = form::branch_picker(ui, services, branches, &picker) {
            draft.now.target = picked;
        }
        if draft.now.target != draft.was.target {
            let note = format!("was {} \u{00B7} the diff reloads after saving", draft.was.target);
            ui.label(RichText::new(note).size(style::SMALL_SIZE).color(palette.text_secondary));
        }
    });
    if let Some(error) = branches.error() {
        form::problem(ui, &format!("Branches could not be listed: {error}"));
    }
}

#[cfg(test)]
mod tests {
    use super::{Parts, edit_of};

    fn parts(title: &str, description: &str, target: &str) -> Parts {
        Parts { title: title.into(), description: description.into(), target: target.into() }
    }

    #[test]
    fn an_edit_names_only_the_parts_that_changed() {
        let was = parts("Title", "Body", "main");
        assert!(
            edit_of(&was, &parts("Title ", "Body", "main")).is_empty(),
            "spaces around a title"
        );
        let edit = edit_of(&was, &parts(" New ", "Body", "release"));
        assert_eq!(edit.title.as_deref(), Some("New"));
        assert_eq!(edit.description, None);
        assert_eq!(edit.target_branch.as_deref(), Some("release"));
    }
}
