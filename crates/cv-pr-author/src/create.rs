//! The page that opens a pull request. Everything starts filled in, so the shortest way is
//! Ctrl+N, a title check, Ctrl+Enter:
//! - the repository the asking list or page named, else the one the form had;
//! - the target: the repository's default branch;
//! - the source: the most recently committed branch besides the default and the target
//!   (`branches::likely_source`);
//! - the title from the source branch's name (`title::from_branch`) until the user types their own.
//!
//! Focus starts in the title; Ctrl+Enter creates from any field, Esc and Cancel leave (the draft
//! stays for the next visit). A missing part is named under its field, the keyboard put there. A failure
//! stays above the description with Retry, and "Fix token" when the platform refused the token.
//! On success the app opens the new pull request.
//!
//! Holds one draft (texts, choices), the repository's branch lists (`branches::Branches`) and
//! the last repository search's answer (at most 100 repositories per connection); a switch of
//! repository drops the branch lists.

use cv_base::theme::{self, icons, style};
use cv_editor::markdown_editor::{self, Outcome};
use cv_runtime::background::{Task, TaskPoll};
use cv_runtime::intents::{self, RepositoryRef};
use cv_runtime::load::Load;
use cv_runtime::route::PullRequestKey;
use cv_runtime::toasts::ProviderFailure;
use cv_services::Services;
use cv_widgets::picker::{self, Item, Picker};
use cv_widgets::{checkbox, glyph, states};
use egui::{Id, RichText, ScrollArea, Ui};
use review_core::{NewPullRequest, ProviderError, ProviderKind};

use crate::branches::{self, Branches, Debounced};
use crate::form::{self, BranchPicker, SUBMIT_KEYS};
use crate::title;

/// The repository picker's width: room for `group/sub/project` beside the connection's name.
const REPOSITORY_WIDTH: f32 = 340.0;
/// Room the "→ into" between the branch pickers takes, with its gaps (our own measure).
const INTO_WIDTH: f32 = 72.0;
/// The share of their widths the pickers give up before the row wraps, at the narrowest windows.
const NARROWEST_SHARE: f32 = 0.6;
/// The description's rows at the least and at the most; between them it fills the window, so
/// Create stays in view without scrolling (our own numbers).
const DESCRIPTION_ROWS: (u16, u16) = (4, 12);
/// The editor's toolbar and frame and the footer with Create, around its rows (our own measure).
const EDITOR_CHROME: f32 = 3.0 * style::CONTROL_HEIGHT + 2.0 * style::SPACE_M;

/// How the page ended this frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Exit {
    /// The pull request is open on the platform: show it.
    Created(PullRequestKey),
    /// Esc or Cancel: back to where the user came from.
    Left,
}

/// What Create found wrong with the branch row; named under it, one at a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BranchProblem {
    Repository,
    Source,
    Target,
    SameBranch,
}

impl BranchProblem {
    fn text(self) -> &'static str {
        match self {
            BranchProblem::Repository => "Choose the repository to open the pull request in.",
            BranchProblem::Source => "Choose the branch with the changes.",
            BranchProblem::Target => "Choose the branch to merge into.",
            BranchProblem::SameBranch => "Source and target are the same branch.",
        }
    }
}

/// What Create found missing, each named under its field.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Missing {
    branches: Option<BranchProblem>,
    title: bool,
}

/// A branch of the form and whether the user picked it: a picked branch is never replaced by a
/// default.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Pick {
    branch: Option<String>,
    is_picked: bool,
}

impl Pick {
    fn picked(branch: String) -> Self {
        Self { branch: Some(branch), is_picked: true }
    }
}

/// A choice of the repository picker: the repository and the connection it lives on.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RepositoryChoice {
    repository: RepositoryRef,
    connection_name: String,
}

#[derive(Default)]
pub struct NewPullRequestPage {
    repository: Option<RepositoryRef>,
    branches: Branches,
    source: Pick,
    target: Pick,
    title: String,
    /// The user typed the title: the source branch no longer names it.
    is_title_typed: bool,
    /// The source branch the title was derived from.
    titled_from: Option<String>,
    description: String,
    is_draft: bool,
    found_repositories: Load<Vec<RepositoryChoice>>,
    repository_search: Debounced,
    creating: Option<Task<Result<u64, ProviderError>>>,
    failure: Option<ProviderFailure>,
    missing: Missing,
    grab_title: bool,
}

impl NewPullRequestPage {
    /// Shows the form on `repository`, or on the one it had when the asking page named none. The
    /// texts stay; a switch of repository drops its branch choices.
    pub fn open(&mut self, repository: Option<RepositoryRef>) {
        if let Some(repository) = repository {
            self.choose_repository(repository);
        }
        self.grab_title = true;
        self.missing = Missing::default();
    }

    /// The user wrote something leaving would not keep: the draft stays for the next visit, so
    /// only a pull request on its way counts.
    pub fn has_unsent_input(&self) -> bool {
        self.creating.is_some()
    }

    fn choose_repository(&mut self, repository: RepositoryRef) {
        if self.repository.as_ref() == Some(&repository) {
            return;
        }
        self.repository = Some(repository);
        self.branches = Branches::default();
        self.source = Pick::default();
        self.target = Pick::default();
        if !self.is_title_typed {
            self.title.clear();
            self.titled_from = None;
        }
        self.failure = None;
    }

    /// The draft is gone after a pull request was opened from it.
    fn clear_draft(&mut self) {
        let repository = self.repository.take();
        *self = Self { repository, ..Self::default() };
    }

    pub fn show(&mut self, ui: &mut Ui, services: &mut Services) -> Option<Exit> {
        if let Some(exit) = self.poll_creating(services) {
            return Some(exit);
        }
        if let Some(repository) = &self.repository {
            let (connection, key) =
                (repository.connection_id.clone(), repository.repository_key.clone());
            self.branches.load(services, &connection, &key);
        }
        if self.branches.poll() | self.found_repositories.poll() {
            ui.ctx().request_repaint();
        }
        self.fill_defaults();

        let title_id = Id::unique("new_pull_request_title");
        let keys = form::keys(ui, title_id);
        if keys.leave {
            return Some(Exit::Left);
        }
        let mut wants_create = keys.submit;
        let mut exit = None;
        let margin = egui::Margin::same(style::PAGE_MARGIN_X);
        ScrollArea::vertical().id_salt("new_pull_request").auto_shrink([false, false]).show(
            ui,
            |ui| {
                egui::Frame::new().inner_margin(margin).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = style::SPACE_S;
                    let (create, leave) = self.form(ui, services, title_id);
                    wants_create |= create;
                    if leave {
                        exit = Some(Exit::Left);
                    }
                });
            },
        );
        if exit.is_none() && wants_create {
            self.create(services);
        }
        exit
    }

    /// Fills what the user has not chosen once the branches are listed.
    fn fill_defaults(&mut self) {
        if !self.branches.is_listed() {
            return;
        }
        if !self.target.is_picked && self.target.branch.is_none() {
            self.target.branch = self.branches.default_branch().map(str::to_owned);
        }
        if !self.source.is_picked && self.source.branch.is_none() {
            let listed = self.branches.all();
            let likely = branches::likely_source(&listed, self.target.branch.as_deref());
            self.source.branch = likely.map(|branch| branch.name.clone());
        }
        if !self.is_title_typed && self.titled_from != self.source.branch {
            self.titled_from.clone_from(&self.source.branch);
            self.title = self.source.branch.as_deref().map(title::from_branch).unwrap_or_default();
        }
    }

    /// The form's blocks; (create, leave) as its buttons asked.
    fn form(&mut self, ui: &mut Ui, services: &mut Services, title_id: Id) -> (bool, bool) {
        let is_creating = self.creating.is_some();
        ui.label(RichText::new("New pull request").size(style::TITLE_SIZE).strong());
        ui.add_space(style::SPACE_M);

        form::label(ui, "Repository and branches");
        self.branch_row(ui, services, is_creating);
        self.branch_notes(ui, services);
        ui.add_space(style::SPACE_M);

        form::label(ui, "Title");
        let grab = std::mem::take(&mut self.grab_title);
        let field = form::title_field(ui, title_id, &mut self.title, grab);
        if field.changed() {
            self.is_title_typed = true;
            self.missing.title = false;
        }
        if self.missing.title {
            form::problem(ui, "A pull request needs a title.");
        }
        ui.add_space(style::SPACE_S);
        checkbox::checkbox(ui, &mut self.is_draft, "Create as draft")
            .on_hover_text("Reviewers see it, but it cannot be merged until you publish it");
        ui.add_space(style::SPACE_M);

        form::label(ui, "Description");
        let retry = self.failure_note(ui);
        let platform = self.platform(services);
        let rows = description_rows(ui);
        // Leaving keeps the draft for the next visit, so Cancel has nothing to ask about.
        let kept = self.description.clone();
        let outcome = markdown_editor::show(
            ui,
            Id::unique("new_pull_request_description"),
            &mut self.description,
            &markdown_editor::Options {
                hint: "Describe the change",
                submit_label: "Create pull request",
                can_cancel: true,
                is_busy: is_creating,
                min_rows: rows,
                initial: Some(&kept),
                platform,
                footer_hint: Some(SUBMIT_KEYS),
                allows_empty: true,
                ..markdown_editor::Options::default()
            },
        );
        match outcome {
            Some(Outcome::Submitted { .. }) => (true, false),
            Some(Outcome::Cancelled) => (retry, true),
            Some(Outcome::Dismissed) | None => (retry, false),
        }
    }

    /// Repository, source and target in one row that wraps on a narrow window.
    fn branch_row(&mut self, ui: &mut Ui, services: &mut Services, is_creating: bool) {
        let palette = theme::palette(ui.ctx());
        let is_enabled = self.repository.is_some() && !is_creating;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(style::SPACE_S, style::SPACE_S);
            // One row while it fits: the pickers shrink together before the row wraps.
            let full = REPOSITORY_WIDTH + 2.0 * form::BRANCH_WIDTH;
            let share = ((ui.available_width() - INTO_WIDTH - 2.0 * style::SPACE_S) / full)
                .clamp(NARROWEST_SHARE, 1.0);
            let width = form::BRANCH_WIDTH * share;
            self.repository_picker(ui, services, !is_creating, REPOSITORY_WIDTH * share);
            let current = self.source.branch.as_deref();
            let picker = BranchPicker {
                id_salt: "new_source",
                name: "Source branch",
                current,
                is_enabled,
                width,
            };
            if let Some(source) = form::branch_picker(ui, services, &mut self.branches, &picker) {
                self.source = Pick::picked(source);
                self.branch_changed();
            }
            let into = ui.label(
                RichText::new(format!("{} into", icons::ARROW_RIGHT)).color(palette.text_secondary),
            );
            glyph::speak_as(&into, "into");
            let current = self.target.branch.as_deref();
            let picker = BranchPicker {
                id_salt: "new_target",
                name: "Target branch",
                current,
                is_enabled,
                width,
            };
            if let Some(target) = form::branch_picker(ui, services, &mut self.branches, &picker) {
                self.target = Pick::picked(target);
                self.branch_changed();
            }
        });
    }

    /// A branch was picked: the note about the branches and an earlier failure no longer apply.
    fn branch_changed(&mut self) {
        if self.missing.branches != Some(BranchProblem::Repository) {
            self.missing.branches = None;
        }
        self.failure = None;
    }

    /// Why Create failed, with Retry and, where the token was refused, Fix token; true on Retry.
    fn failure_note(&self, ui: &mut Ui) -> bool {
        let Some(failure) = &self.failure else {
            return false;
        };
        let retry = Some(states::Action::primary(icons::ARROW_CLOCKWISE, "Retry"));
        let fix = failure.needs_token.then(|| states::Action::secondary(icons::KEY, "Fix token"));
        let actions: Vec<_> = [retry, fix].into_iter().flatten().collect();
        let text = format!("Creating failed: {}", failure.message);
        match states::error_with_actions(ui, &text, &actions) {
            Some(0) => true,
            Some(_) => {
                if let Some(repository) = &self.repository {
                    intents::request_fix(ui.ctx(), &repository.connection_id);
                }
                false
            }
            None => false,
        }
    }

    /// Under the branch row: what is missing, or why the branches are not there, with Retry.
    fn branch_notes(&mut self, ui: &mut Ui, services: &mut Services) {
        if let Some(problem) = self.missing.branches {
            form::problem(ui, problem.text());
        } else if let Some(text) = self.branches.problem() {
            let retry = [states::Action::secondary(icons::ARROW_CLOCKWISE, "Retry")];
            if states::error_with_actions(ui, &text, &retry).is_some() {
                self.branches.retry(services);
            }
        }
    }

    /// The repository picker: starred repositories and the one chosen, plus what a search finds on
    /// every connection.
    fn repository_picker(
        &mut self,
        ui: &mut Ui,
        services: &mut Services,
        is_enabled: bool,
        width: f32,
    ) {
        let mut choices = self.known_repositories(services);
        for found in self.found_repositories.ready().into_iter().flatten() {
            if !choices.iter().any(|choice| choice.repository == found.repository) {
                choices.push(found.clone());
            }
        }
        let items: Vec<Item> = choices
            .iter()
            .map(|choice| Item {
                label: choice.repository.repository_key.clone(),
                detail: choice.connection_name.clone(),
                badge: None,
            })
            .collect();
        let shown = picker::show(
            ui,
            &Picker {
                id_salt: "new_repository",
                name: "Repository",
                icon: icons::FOLDER,
                current: self
                    .repository
                    .as_ref()
                    .map(|repository| repository.repository_key.as_str()),
                placeholder: "Choose a repository",
                search_hint: "Search repositories",
                width,
                is_loading: self.found_repositories.is_loading(),
                problem: self.found_repositories.error(),
                is_enabled,
            },
            &items,
        );
        if let Some(index) = shown.picked {
            self.choose_repository(choices[index].repository.clone());
            self.missing.branches = None;
        }
        let now = ui.input(|input| input.time);
        if let Some(search) = shown.search
            && let Some(text) = self.repository_search.typed(ui.ctx(), &search, now)
        {
            self.search_repositories(services, text);
        }
    }

    /// The starred repositories and the chosen one, named by their connection.
    fn known_repositories(&self, services: &Services) -> Vec<RepositoryChoice> {
        let starred =
            services.settings.favorites.repositories().iter().map(|favorite| RepositoryRef {
                connection_id: favorite.connection_id.clone(),
                repository_key: favorite.repository_key.clone(),
            });
        let mut choices: Vec<RepositoryChoice> = Vec::new();
        for repository in self.repository.clone().into_iter().chain(starred) {
            let Some(connection) = services.connection(&repository.connection_id) else {
                continue;
            };
            if choices.iter().all(|choice| choice.repository != repository) {
                let connection_name = connection.name.clone();
                choices.push(RepositoryChoice { repository, connection_name });
            }
        }
        choices
    }

    /// Asks every connection for repositories named like `search`.
    fn search_repositories(&mut self, services: &mut Services, search: String) {
        let connections: Vec<(String, String)> = services
            .connections
            .all()
            .iter()
            .map(|connection| (connection.id.clone(), connection.name.clone()))
            .collect();
        let providers: Vec<_> = connections
            .into_iter()
            .filter_map(|(id, name)| Some((services.provider(&id)?, id, name)))
            .collect();
        self.found_repositories.start(&services.background, async move {
            let mut found = Vec::new();
            let mut first_error = None;
            for (provider, connection_id, connection_name) in providers {
                match provider.list_repositories(Some(&search)).await {
                    Ok(repositories) => {
                        found.extend(repositories.into_iter().map(|info| RepositoryChoice {
                            repository: RepositoryRef {
                                connection_id: connection_id.clone(),
                                repository_key: info.key,
                            },
                            connection_name: connection_name.clone(),
                        }));
                    }
                    Err(error) => first_error = first_error.or(Some(error)),
                }
            }
            match first_error {
                Some(error) if found.is_empty() => Err(error),
                _ => Ok(found),
            }
        });
    }

    fn platform(&self, services: &Services) -> Option<ProviderKind> {
        let repository = self.repository.as_ref()?;
        services.connection(&repository.connection_id).map(|connection| connection.kind)
    }

    /// Checks the draft and starts the request; names what is missing instead.
    fn create(&mut self, services: &mut Services) {
        if self.creating.is_some() {
            return;
        }
        let title = self.title.trim().to_owned();
        let (source, target) = (self.source.branch.clone(), self.target.branch.clone());
        let branches = match (&self.repository, &source, &target) {
            (None, _, _) => Some(BranchProblem::Repository),
            (_, None, _) => Some(BranchProblem::Source),
            (_, _, None) => Some(BranchProblem::Target),
            _ if source == target => Some(BranchProblem::SameBranch),
            _ => None,
        };
        self.missing = Missing { branches, title: title.is_empty() };
        if self.missing.branches.is_some() || self.missing.title {
            self.grab_title = self.missing.title;
            return;
        }
        let (Some(repository), Some(source), Some(target)) =
            (self.repository.clone(), source, target)
        else {
            return;
        };
        let Some(provider) = services.provider(&repository.connection_id) else {
            self.failure = Some(ProviderFailure::local("The connection is gone.".to_owned()));
            return;
        };
        let pull_request = NewPullRequest {
            source_branch: source,
            target_branch: target,
            title,
            description: self.description.clone(),
            is_draft: self.is_draft,
        };
        self.failure = None;
        self.creating = Some(services.background.spawn(async move {
            provider.create_pull_request(&repository.repository_key, &pull_request).await
        }));
    }

    /// Takes the finished request in: the new pull request to open, or the failure to show.
    fn poll_creating(&mut self, services: &mut Services) -> Option<Exit> {
        let poll = self.creating.as_mut()?.poll();
        let result = match poll {
            TaskPoll::Pending => return None,
            TaskPoll::Done(result) => result,
            TaskPoll::Lost => {
                Err(ProviderError::Unsupported(cv_runtime::background::TASK_LOST.to_owned()))
            }
        };
        self.creating = None;
        match result {
            Ok(number) => {
                let repository = self.repository.clone()?;
                services.toasts.success("Pull request created.");
                self.clear_draft();
                Some(Exit::Created(PullRequestKey {
                    connection_id: repository.connection_id,
                    repository_key: repository.repository_key,
                    number,
                }))
            }
            Err(error) => {
                self.failure = Some(ProviderFailure::from(error));
                None
            }
        }
    }
}

/// The description's rows: as many as the window holds under the fields above it, measured from
/// the top of the page so scrolling does not change them, within [`DESCRIPTION_ROWS`].
fn description_rows(ui: &Ui) -> usize {
    let above = ui.cursor().top() - ui.min_rect().top() + f32::from(style::PAGE_MARGIN_X) * 2.0;
    let room = ui.clip_rect().height() - above - EDITOR_CHROME;
    let row = ui.text_style_height(&egui::TextStyle::Body);
    let (fewest, most) = DESCRIPTION_ROWS;
    (fewest..=most)
        .rev()
        .find(|&rows| f32::from(rows) * row <= room)
        .map_or(usize::from(fewest), usize::from)
}
