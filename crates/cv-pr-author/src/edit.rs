//! Editing an open pull request where the page shows it: the title, the target branch and the
//! description each turn into their editor in their own place, and nothing else on the page moves.
//!
//! - The title in the header: a double-click or `E` swaps the label for a field in the same font,
//!   its text where the label's was. Enter saves, Esc leaves; leaving the field another way saves a
//!   changed title and drops an unchanged one.
//! - The target branch in the author line: the pencil after its chip opens the branch search under
//!   the chip; picking another branch saves at once. The chip still copies the name.
//! - The description card: its pencil turns the rendered text into the Markdown editor in the
//!   card, whose Rich text, Markdown and Preview tabs switch between writing and the result. It
//!   holds what the card shows: a leading heading the card leaves out (a template's
//!   "## Description") stays out of the editor and is put back in front on save, so the card's
//!   title is not repeated and the heading is never lost. Ctrl+Enter saves, Esc leaves (asking
//!   first when the text was changed).
//!
//! Every save sends only its own part (`LifecycleAction::Edit`), and the page shows it at once
//! while the platform answers. A refused save keeps what was sent in the failure's Retry.
//!
//! [`HeaderEdits`] holds the title's draft and the target branch lists (`branches::Branches`),
//! which stay at rest for the last repository whose target was changed; [`DescriptionEdit`]
//! holds the description's draft while its editor is open.

use cv_base::platform::consume_plain;
use cv_base::theme::{icons, style};
use cv_editor::markdown_editor::{self, Outcome};
use cv_pr_session::actions::ActionRunner;
use cv_pr_session::session::PullRequestSession;
use cv_services::Services;
use cv_widgets::picker::{self, Picker};
use cv_widgets::{buttons, copy_chip, row};
use egui::{Id, Key, Modifiers, RichText, Sense, TextEdit, Ui};
use review_core::{PullRequestEdit, PullRequestState};

use crate::branches::{self, Branches};
use crate::form::SUBMIT_KEYS;

/// What the title's hover and the pencils say; `E` is the page's key for the title.
pub const EDIT_TITLE: &str = "Double-click to edit the title (E)";
const CHANGE_TARGET: &str = "Change target branch";
const EDIT_DESCRIPTION: &str = "Edit description";
/// The title field's inner margin left and right, the room of `style::SPACE_S`.
const FIELD_PAD: i8 = 8;

/// The title as typed, and whether the field still has to take the keyboard.
struct TitleDraft {
    text: String,
    grab: bool,
}

/// The title and the target branch, edited in the header.
#[derive(Default)]
pub struct HeaderEdits {
    title: Option<TitleDraft>,
    branches: Branches,
}

/// The description, edited in its card.
#[derive(Default)]
pub struct DescriptionEdit {
    draft: Option<DescriptionDraft>,
}

/// The description while its editor is open: the text the card shows, as typed, and what the
/// card leaves out in front of it.
struct DescriptionDraft {
    hidden: String,
    text: String,
}

/// The title, target branch and description can be changed: an open pull request, a token, no
/// write in flight.
pub fn can_edit(session: &PullRequestSession, actions: &ActionRunner) -> bool {
    session.has_token
        && !actions.is_busy()
        && session
            .detail
            .ready()
            .is_some_and(|detail| detail.summary.state == PullRequestState::Open)
}

/// The room the pencil after the target branch takes, with its gap, for a line planned before it
/// is drawn.
pub fn target_tool_width(ui: &Ui) -> f32 {
    buttons::icon_width() + ui.spacing().item_spacing.x
}

impl HeaderEdits {
    /// Opens the title's field on `title` (the page's `E`).
    pub fn edit_title(&mut self, title: &str) {
        self.title = Some(TitleDraft { text: title.to_owned(), grab: true });
    }

    /// `E` opens the title's field when `can_edit` and no text field has the keyboard.
    pub fn title_key(&mut self, ui: &Ui, session: &PullRequestSession, can_edit: bool) {
        if can_edit
            && !ui.ctx().text_edit_focused()
            && let Some(detail) = session.detail.ready()
            && ui.input_mut(|input| consume_plain(input, Key::E))
        {
            self.edit_title(&detail.summary.title);
        }
    }

    pub fn is_editing_title(&self) -> bool {
        self.title.is_some()
    }

    /// The title in the header's line: the label, or while editing the field in its place. A
    /// double-click on the label opens the field when `can_edit`. The edit to send, once.
    pub fn title(
        &mut self,
        ui: &mut Ui,
        session: &PullRequestSession,
        title: &str,
        can_edit: bool,
    ) -> Option<PullRequestEdit> {
        let Some(draft) = self.title.as_mut() else {
            let sense = if can_edit { Sense::click() } else { Sense::hover() };
            let label = row::label(
                ui,
                egui::Label::new(RichText::new(title).heading()).truncate().sense(sense),
            );
            if can_edit && label.double_clicked() {
                self.edit_title(title);
            } else if can_edit {
                label.on_hover_text(EDIT_TITLE);
            }
            return None;
        };
        let id = Id::unique(("pull_request_title", &session.key));
        let has_focus = ui.memory(|memory| memory.has_focus(id));
        let (enter, escape) = if has_focus {
            ui.input_mut(|input| {
                (
                    input.consume_key(Modifiers::NONE, Key::Enter),
                    input.consume_key(Modifiers::NONE, Key::Escape),
                )
            })
        } else {
            (false, false)
        };
        // The field's text starts where the label's did: the margin reaches back over the gap.
        ui.add_space(-f32::from(FIELD_PAD));
        let field = ui.add(
            TextEdit::singleline(&mut draft.text)
                .id(id)
                .font(egui::TextStyle::Heading)
                .margin(egui::Margin::symmetric(FIELD_PAD, 0))
                .min_size(egui::vec2(0.0, style::CONTROL_HEIGHT))
                .align(egui::Align2::LEFT_CENTER)
                .hint_text("A pull request needs a title")
                .desired_width(ui.available_width()),
        );
        if std::mem::take(&mut draft.grab) {
            field.request_focus();
        }
        // egui takes the keyboard from a field at the start of the pass that has Esc, so the key
        // is seen here, as the field reports that it lost it.
        let escape =
            escape || (field.lost_focus() && ui.input(|input| input.key_pressed(Key::Escape)));
        let typed = draft.text.trim().to_owned();
        let is_unchanged = typed == title.trim();
        if escape || (field.lost_focus() && !enter && (is_unchanged || typed.is_empty())) {
            self.title = None;
            return None;
        }
        if !(enter || field.lost_focus()) {
            return None;
        }
        if typed.is_empty() {
            // Enter on an emptied title: the field keeps the keyboard and says what it needs.
            field.request_focus();
            return None;
        }
        self.title = None;
        (!is_unchanged)
            .then(|| PullRequestEdit { title: Some(typed), ..PullRequestEdit::default() })
    }

    /// The target branch's chip in the author line, `width` wide, and after it the pencil that
    /// opens the branch search under the chip when `can_edit`. The edit to send, once.
    pub fn target(
        &mut self,
        ui: &mut Ui,
        services: &mut Services,
        session: &PullRequestSession,
        (target, width): (&str, f32),
        can_edit: bool,
    ) -> Option<PullRequestEdit> {
        let chip = copy_chip::show(ui, icons::GIT_BRANCH, target, "Copy branch name", width);
        let pencil = ui
            .add_enabled_ui(can_edit, |ui| buttons::icon(ui, icons::PENCIL_SIMPLE, CHANGE_TARGET));
        let pencil = pencil.inner;
        if pencil.clicked() {
            self.branches.load(services, &session.key.connection_id, &session.key.repository_key);
            self.branches.retry(services);
        }
        if self.branches.poll() {
            ui.ctx().request_repaint();
        }
        let listed = self.branches.all();
        let now = services.clock.wall().to_date_time();
        let items = branches::items(&listed, now);
        let problem = self.branches.problem();
        let shown = picker::attached(
            ui,
            pencil,
            chip.rect,
            &Picker {
                id_salt: "target_branch",
                name: "Target branch",
                icon: icons::GIT_BRANCH,
                current: Some(target),
                placeholder: "Choose a branch",
                search_hint: "Search branches",
                width,
                is_loading: self.branches.is_loading(),
                problem: problem.as_deref(),
                is_enabled: can_edit,
            },
            &items,
        );
        if shown.retry {
            self.branches.retry(services);
        }
        self.branches.searched(ui, services, shown.search.as_deref());
        let picked = shown.picked.map(|index| items[index].label.clone())?;
        (picked != target)
            .then(|| PullRequestEdit { target_branch: Some(picked), ..PullRequestEdit::default() })
    }
}

impl DescriptionEdit {
    /// The editor is open: nothing should take the page away underneath it.
    pub fn is_open(&self) -> bool {
        self.draft.is_some()
    }

    /// Opens the editor on `shown`, the end of `description` (as the platform holds it) that the
    /// card shows.
    pub fn open(&mut self, description: &str, shown: &str) {
        let text = shown.trim_start_matches(['\r', '\n']);
        let hidden = description.strip_suffix(text).unwrap_or_default();
        self.draft = Some(DescriptionDraft { hidden: hidden.to_owned(), text: text.to_owned() });
    }

    /// The editor in the description card while it is open, `description` what the platform
    /// holds. The edit to send, once.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        session: &PullRequestSession,
        description: &str,
        is_busy: bool,
    ) -> Option<PullRequestEdit> {
        let draft = self.draft.as_mut()?;
        let initial = description.strip_prefix(draft.hidden.as_str()).unwrap_or(description);
        let outcome = markdown_editor::show(
            ui,
            Id::unique(("pull_request_description", &session.key)),
            &mut draft.text,
            &markdown_editor::Options {
                hint: "Describe the change",
                submit_label: "Save",
                can_cancel: true,
                is_busy,
                grab_focus: true,
                min_rows: 8,
                initial: Some(initial),
                platform: Some(session.kind),
                footer_hint: Some(SUBMIT_KEYS),
                allows_empty: true,
                is_resizable: true,
                ..markdown_editor::Options::default()
            },
        );
        match outcome? {
            Outcome::Submitted { .. } => {
                let draft = self.draft.take()?;
                let text = draft.hidden + &draft.text;
                (text != description).then(|| PullRequestEdit {
                    description: Some(text),
                    ..PullRequestEdit::default()
                })
            }
            Outcome::Cancelled => {
                self.draft = None;
                None
            }
            Outcome::Dismissed => None,
        }
    }
}

/// The description card's pencil, for the card's title line while the editor is closed; true when
/// it was clicked.
pub fn description_tool(ui: &mut Ui, can_edit: bool) -> bool {
    let pencil =
        ui.add_enabled_ui(can_edit, |ui| buttons::icon(ui, icons::PENCIL_SIMPLE, EDIT_DESCRIPTION));
    pencil.inner.clicked()
}
