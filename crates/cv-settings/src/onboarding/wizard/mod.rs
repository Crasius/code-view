//! The connection wizard: platform → host → sign-in → access check → organizations.
//!
//! Every network call here is a read (sign-in, permission probes, discovery). The draft
//! connection only reaches the store when the user saves on the last step.

mod access_step;
mod chrome;
mod scope_step;
mod start_steps;
mod token_step;

use std::time::{Duration, Instant};

use cv_base::theme::{self, icons};
use cv_runtime::background::{Task, TaskPoll};
use cv_runtime::load::Load;
use cv_services::Services;
use cv_widgets::buttons;
use egui::{Align, Layout, RichText, Ui};
use review_core::{
    AccessProblem, AccessReport, Connection, Credential, ProviderKind, ScopeCandidate,
    SignInFailure, TokenGuide,
};
use review_store::VaultProblem;

use super::cli::{CliLogin, CliTools};
use super::guides;
use super::host::{self, Hosting, ResolvedHost};
use super::parts;
use chrome::{Fix, failed_callout, footer};

/// Pause after the last keystroke before a pasted or typed token is checked.
const CHECK_DELAY: Duration = Duration::from_millis(600);
const CONTENT_WIDTH: f32 = 760.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Step {
    Platform,
    Host,
    Token,
    Access,
    Scope,
}

impl Step {
    const ALL: [Step; 5] = [Step::Platform, Step::Host, Step::Token, Step::Access, Step::Scope];

    fn index(self) -> usize {
        self as usize
    }
}

/// Where an edit of an existing connection starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EditStart {
    /// Change host or token.
    Token,
    /// Re-run the access check with the stored token.
    Recheck,
    /// A request was denied at runtime; show why next to the token options. The credential asked
    /// for (or the one the problem names) decides where the sign-in step opens: GitBucket's
    /// password brings its field into view.
    Fix(Option<AccessProblem>, Credential),
}

pub(crate) enum WizardOutcome {
    Open,
    Cancelled,
    Saved { name: String },
}

struct Failure {
    message: String,
    problem: Option<AccessProblem>,
}

enum Check {
    Idle,
    Running { token: String, task: Task<Result<AccessReport, Failure>> },
    Done { token: String, report: AccessReport },
    Failed { token: String, failure: Failure },
}

impl Check {
    fn token(&self) -> Option<&str> {
        match self {
            Check::Idle => None,
            Check::Running { token, .. }
            | Check::Done { token, .. }
            | Check::Failed { token, .. } => Some(token),
        }
    }
}

/// Whether this system can keep a token now (on Linux: is a Secret Service running?). Asked once
/// when the wizard opens and again on "Check again"; a failed save brings its own answer.
enum VaultCheck {
    Idle,
    Running(Task<Result<(), VaultProblem>>),
    Ready,
    Problem(VaultProblem),
}

/// What the user chose in the keyring message.
#[derive(Default)]
struct VaultChoice {
    wants_recheck: bool,
    wants_tokenless_save: bool,
}

#[expect(
    clippy::struct_excessive_bools,
    reason = "independent flags of separate wizard steps (first run, token reveal, scope choice, custom name); none of them combine into a state"
)]
pub(crate) struct Wizard {
    existing: Option<Connection>,
    is_first_run: bool,
    problem: Option<AccessProblem>,
    step: Step,
    kind: ProviderKind,
    hosting: Hosting,
    host_input: String,
    token_input: String,
    reveals_token: bool,
    token_edited_at: Option<Instant>,
    /// GitBucket's username for the one-step sign-in; also names its token page.
    user_name_input: String,
    /// GitBucket's web sign-in password as typed; empty keeps the stored one.
    password_input: String,
    /// The connection keeps the password for images (typed or stored); off, none is saved and a
    /// stored one goes.
    keeps_password: bool,
    /// GitBucket's one-step sign-in while it makes a token.
    password_sign_in: Option<Task<Result<String, SignInFailure>>>,
    /// Why the last one-step sign-in made no token.
    sign_in_failure: Option<SignInFailure>,
    /// The token the one-step sign-in made.
    created_token: Option<String>,
    /// The wizard opened for GitBucket's password, which is then the main way, not the token.
    for_password: bool,
    /// Until the password field is in view and has focus, after opening for it.
    wants_password_focus: bool,
    cli_tools: CliTools,
    cli_token: Option<(CliLogin, String)>,
    cli_fetch: Option<(CliLogin, Task<Result<String, String>>)>,
    cli_error: Option<(CliLogin, String)>,
    wants_check: bool,
    check: Check,
    shows_alternative: bool,
    ticked: Vec<bool>,
    discovery: Load<Vec<ScopeCandidate>>,
    discovered_for: Option<String>,
    includes_everything: bool,
    selected: Vec<String>,
    extra_scopes: String,
    name: String,
    is_name_custom: bool,
    vault: VaultCheck,
    /// Why the last save failed, when the token store was not the reason.
    save_error: Option<String>,
}

impl Wizard {
    /// A new connection, from the platform step.
    pub(crate) fn new(cli_tools: CliTools) -> Self {
        Self {
            existing: None,
            is_first_run: false,
            problem: None,
            step: Step::Platform,
            kind: ProviderKind::AzureDevOps,
            hosting: Hosting::Cloud,
            host_input: String::new(),
            token_input: String::new(),
            reveals_token: false,
            token_edited_at: None,
            user_name_input: String::new(),
            password_input: String::new(),
            keeps_password: true,
            password_sign_in: None,
            sign_in_failure: None,
            created_token: None,
            for_password: false,
            wants_password_focus: false,
            cli_tools,
            cli_token: None,
            cli_fetch: None,
            cli_error: None,
            wants_check: false,
            check: Check::Idle,
            shows_alternative: false,
            ticked: Vec::new(),
            discovery: Load::Idle,
            discovered_for: None,
            includes_everything: true,
            selected: Vec::new(),
            extra_scopes: String::new(),
            name: String::new(),
            is_name_custom: false,
            vault: VaultCheck::Idle,
            save_error: None,
        }
    }

    /// The first connection of a profile without any: no way out but through the steps.
    pub(crate) fn first_run(cli_tools: CliTools) -> Self {
        Self { is_first_run: true, ..Self::new(cli_tools) }
    }

    pub(crate) fn edit(connection: &Connection, cli_tools: CliTools, start: EditStart) -> Self {
        let hosting = host::hosting_of(connection);
        let first_organization = connection.organizations.first().cloned().unwrap_or_default();
        let host_input = match (connection.kind, hosting) {
            (ProviderKind::AzureDevOps, Hosting::Cloud) => first_organization,
            (ProviderKind::AzureDevOps, Hosting::SelfHosted) => {
                format!("{}/{first_organization}", connection.base_url())
            }
            (_, Hosting::Cloud) => String::new(),
            (_, Hosting::SelfHosted) => connection.base_url().to_owned(),
        };
        let (step, problem, wants_check, credential) = match start {
            EditStart::Token => (Step::Token, None, false, Credential::Token),
            EditStart::Recheck => {
                (Step::Access, None, connection.token().is_some(), Credential::Token)
            }
            EditStart::Fix(problem, asked) => {
                let named = problem.as_ref().map_or(asked, |problem| problem.credential);
                let credential =
                    if asked == Credential::Password { Credential::Password } else { named };
                (Step::Token, problem, false, credential)
            }
        };
        let for_password =
            credential == Credential::Password && connection.kind == ProviderKind::GitBucket;
        Self {
            existing: Some(connection.clone()),
            step,
            problem,
            wants_check,
            for_password,
            wants_password_focus: for_password,
            kind: connection.kind,
            hosting,
            host_input,
            includes_everything: connection.organizations.is_empty(),
            selected: connection.organizations.clone(),
            name: connection.name.clone(),
            is_name_custom: true,
            ..Self::new(cli_tools)
        }
    }

    /// A new connection to `kind`'s cloud host (and `organization` on Azure DevOps), starting at
    /// the sign-in step; platform and host stay a step back in the stepper.
    pub(crate) fn for_cloud(
        kind: ProviderKind,
        organization: Option<String>,
        cli_tools: CliTools,
    ) -> Self {
        let mut wizard = Self {
            kind,
            hosting: Hosting::Cloud,
            host_input: organization.unwrap_or_default(),
            ..Self::new(cli_tools)
        };
        wizard.step = if wizard.resolved().is_ok() { Step::Token } else { Step::Host };
        wizard
    }

    pub(crate) fn show(&mut self, ui: &mut Ui, services: &mut Services) -> WizardOutcome {
        self.poll();
        if matches!(self.vault, VaultCheck::Idle) {
            self.start_vault_check(services);
        }
        self.start_pending_check(ui.ctx(), services);
        let mut outcome = WizardOutcome::Open;
        ui.vertical_centered(|ui| {
            ui.set_max_width(CONTENT_WIDTH);
            ui.vertical(|ui| {
                ui.add_space(theme::style::SPACE_S);
                if self.header(ui) {
                    outcome = WizardOutcome::Cancelled;
                }
                ui.add_space(theme::style::SPACE_L);
                let labels = self.step_labels();
                if let Some(index) = parts::stepper(ui, &labels, self.step.index()) {
                    self.step = Step::ALL[index];
                }
                ui.add_space(theme::style::SPACE_L);
                parts::sheet(ui, |ui| {
                    let saved = match self.step {
                        Step::Platform => {
                            start_steps::platform(self, ui);
                            None
                        }
                        Step::Host => {
                            start_steps::host(self, ui);
                            None
                        }
                        Step::Token => {
                            token_step::show(self, ui, services);
                            None
                        }
                        Step::Access => {
                            access_step::show(self, ui, services);
                            None
                        }
                        Step::Scope => scope_step::show(self, ui, services),
                    };
                    if let Some(name) = saved {
                        outcome = WizardOutcome::Saved { name };
                    }
                });
            });
        });
        outcome
    }

    /// Title row; returns true when the user cancels.
    fn header(&self, ui: &mut Ui) -> bool {
        let palette = theme::palette(ui.ctx());
        let mut is_cancelled = false;
        ui.horizontal(|ui| {
            let title = match &self.existing {
                Some(connection) if self.problem.is_some() => {
                    format!("Fix the sign-in of {}", connection.name)
                }
                Some(connection) => format!("Edit {}", connection.name),
                None if self.is_first_run => "Welcome to Code View".to_owned(),
                None => "Add a connection".to_owned(),
            };
            ui.label(
                RichText::new(title).font(theme::fonts::semibold_font(theme::style::TITLE_SIZE)),
            );
            if !self.is_first_run {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if buttons::subtle(ui, icons::X, "Cancel").clicked() {
                        is_cancelled = true;
                    }
                });
            }
        });
        if self.is_first_run {
            ui.label(
                RichText::new(
                    "Connect the place where your pull requests live. It takes about a minute.",
                )
                .color(palette.text_secondary),
            );
        }
        is_cancelled
    }

    fn step_labels(&self) -> [&'static str; 5] {
        let scope = match self.kind {
            ProviderKind::GitLab | ProviderKind::GitBucket => "Groups",
            ProviderKind::AzureDevOps if self.hosting == Hosting::SelfHosted => "Collections",
            _ => "Organizations",
        };
        ["Platform", "Host", "Sign in", "Access", scope]
    }

    fn poll(&mut self) {
        if let VaultCheck::Running(task) = &mut self.vault {
            match task.poll() {
                TaskPoll::Pending => {}
                // Lost is unknown: the save itself reports a store that cannot take the token.
                TaskPoll::Done(Ok(())) | TaskPoll::Lost => self.vault = VaultCheck::Ready,
                TaskPoll::Done(Err(problem)) => self.vault = VaultCheck::Problem(problem),
            }
        }
        if let Some((login, task)) = &mut self.cli_fetch {
            match task.poll() {
                TaskPoll::Pending => {}
                TaskPoll::Done(Ok(token)) => {
                    self.cli_token = Some((login.clone(), token));
                    self.cli_error = None;
                    self.cli_fetch = None;
                    self.token_input.clear();
                    self.wants_check = true;
                }
                TaskPoll::Done(Err(message)) => {
                    self.cli_error = Some((login.clone(), message));
                    self.cli_fetch = None;
                }
                TaskPoll::Lost => self.cli_fetch = None,
            }
        }
        self.poll_password_sign_in();
        if let Check::Running { token, task } = &mut self.check {
            let next = match task.poll() {
                TaskPoll::Pending => None,
                TaskPoll::Done(Ok(report)) => Some(Check::Done { token: token.clone(), report }),
                TaskPoll::Done(Err(failure)) => {
                    Some(Check::Failed { token: token.clone(), failure })
                }
                TaskPoll::Lost => Some(Check::Failed {
                    token: token.clone(),
                    failure: Failure {
                        message: "The check stopped unexpectedly.".to_owned(),
                        problem: None,
                    },
                }),
            };
            if let Some(next) = next {
                let is_done = matches!(next, Check::Done { .. });
                self.check = next;
                // A check of a token replaced while it ran shows nothing: the new one is checked next.
                if is_done && self.report().is_some() && self.step == Step::Token {
                    self.step = Step::Access;
                }
                self.suggest_name();
            }
        }
        // A new Azure DevOps connection starts with the organization its host names.
        if self.discovery.poll()
            && self.discovery.ready().is_some()
            && self.existing.is_none()
            && self.selected.is_empty()
            && self.kind == ProviderKind::AzureDevOps
        {
            self.selected =
                self.resolved().ok().and_then(|host| host.organization).into_iter().collect();
        }
    }

    /// Takes the token GitBucket's one-step sign-in made, which is then checked like a pasted
    /// one, or why it made none.
    fn poll_password_sign_in(&mut self) {
        if let Some(task) = &mut self.password_sign_in {
            match task.poll() {
                TaskPoll::Pending => {}
                TaskPoll::Done(Ok(token)) => {
                    self.created_token = Some(token);
                    self.cli_token = None;
                    self.sign_in_failure = None;
                    self.password_sign_in = None;
                    self.token_input.clear();
                    self.wants_check = true;
                }
                TaskPoll::Done(Err(failure)) => {
                    self.sign_in_failure = Some(failure);
                    self.password_sign_in = None;
                }
                TaskPoll::Lost => {
                    self.sign_in_failure = Some(SignInFailure {
                        title: "The sign-in stopped unexpectedly.".to_owned(),
                        fix: "Sign in again, or create a token on the token page.".to_owned(),
                        actions: Vec::new(),
                    });
                    self.password_sign_in = None;
                }
            }
        }
    }

    fn start_pending_check(&mut self, ctx: &egui::Context, services: &mut Services) {
        if let Some(edited_at) = self.token_edited_at {
            if let Some(left) = CHECK_DELAY.checked_sub(edited_at.elapsed())
                && !left.is_zero()
            {
                ctx.request_repaint_after(left);
                return;
            }
            self.token_edited_at = None;
            if !self.token_input.trim().is_empty() {
                self.wants_check = true;
            }
        }
        if std::mem::take(&mut self.wants_check) {
            self.start_check(services);
        }
    }

    // --- derived state ------------------------------------------------------------------

    fn resolved(&self) -> Result<ResolvedHost, String> {
        host::resolve(self.kind, self.hosting, &self.host_input)
    }

    fn guide(&self) -> Option<TokenGuide> {
        self.resolved().ok().map(|host| self.guide_at(&host))
    }

    fn guide_at(&self, host: &ResolvedHost) -> TokenGuide {
        let owner = self.selected.first().map(String::as_str);
        let organization = host.organization.as_deref().or(owner);
        let typed = Some(self.user_name_input.trim()).filter(|name| !name.is_empty());
        let login = self.report().and_then(|report| report.user.login.as_deref()).or(typed);
        guides::token_guide(self.kind, &host.base_url, organization, login)
    }

    /// Where a new token with the recommended settings is created on `host`.
    fn fix_url(&self, host: &ResolvedHost) -> String {
        self.guide_at(host).recommended.create_url
    }

    /// The token the next check uses: CLI sign-in or the one the one-step sign-in made, then
    /// pasted text, then the stored one.
    fn token(&self) -> Option<String> {
        if let Some((_, token)) = &self.cli_token {
            return Some(token.clone());
        }
        if let Some(token) = &self.created_token {
            return Some(token.clone());
        }
        let pasted = self.token_input.trim();
        if !pasted.is_empty() {
            return Some(pasted.to_owned());
        }
        self.existing.as_ref().and_then(|connection| connection.token().map(str::to_owned))
    }

    /// The password the connection is saved with: GitBucket's only, when kept, typed or else the
    /// stored one.
    fn password(&self) -> Option<String> {
        if self.kind != ProviderKind::GitBucket || !self.keeps_password {
            return None;
        }
        if !self.password_input.is_empty() {
            return Some(self.password_input.clone());
        }
        self.existing.as_ref().and_then(|connection| connection.password().map(str::to_owned))
    }

    /// GitBucket's step offers the one-step sign-in with username and password; opened for the
    /// password alone (the token is fine), it does not.
    fn signs_in_with_password(&self) -> bool {
        self.kind == ProviderKind::GitBucket && !self.for_password
    }

    /// The runtime problem when it is about the token; a refused password is not.
    fn token_problem(&self) -> Option<&AccessProblem> {
        self.problem.as_ref().filter(|problem| problem.credential == Credential::Token)
    }

    fn report(&self) -> Option<&AccessReport> {
        match &self.check {
            Check::Done { token, report } if Some(token.as_str()) == self.token().as_deref() => {
                Some(report)
            }
            _ => None,
        }
    }

    fn cli_login(&self) -> Option<CliLogin> {
        let host = self.resolved().ok()?;
        self.cli_tools.login_for(self.kind, host.host_name(), self.hosting)
    }

    /// The connection as it would be saved; organizations as currently chosen.
    fn draft(&self, services: &Services) -> Option<Connection> {
        let host = self.resolved().ok()?;
        let id = self.existing.as_ref().map_or_else(
            || services.connections.next_id(self.kind),
            |connection| connection.id.clone(),
        );
        Some(Connection {
            id,
            name: self.name.trim().to_owned(),
            kind: self.kind,
            base_url: host.base_url.clone(),
            organizations: self.organizations(&host),
            token: self.token(),
            password: self.password(),
        })
    }

    fn organizations(&self, host: &ResolvedHost) -> Vec<String> {
        let typed = self
            .extra_scopes
            .split([',', ';', '\n'])
            .map(str::trim)
            .filter(|entry| !entry.is_empty())
            .map(str::to_owned);
        let mut organizations: Vec<String> = Vec::new();
        let wants_all = self.includes_everything && self.kind != ProviderKind::AzureDevOps;
        if !wants_all {
            for organization in self.selected.iter().cloned().chain(typed) {
                if !organizations.iter().any(|known| known.eq_ignore_ascii_case(&organization)) {
                    organizations.push(organization);
                }
            }
        }
        if organizations.is_empty()
            && let Some(organization) =
                host.organization.clone().filter(|_| self.kind == ProviderKind::AzureDevOps)
        {
            organizations.push(organization);
        }
        organizations
    }

    fn suggest_name(&mut self) {
        if self.is_name_custom {
            return;
        }
        let Some(report) = self.report() else {
            return;
        };
        let Ok(host) = self.resolved() else {
            return;
        };
        let who = report.user.login.clone().unwrap_or_else(|| report.user.display_name.clone());
        self.name = format!("{who} on {}", host.display());
    }

    // --- actions ------------------------------------------------------------------------

    fn select_kind(&mut self, kind: ProviderKind) {
        if kind != self.kind {
            self.kind = kind;
            self.hosting = host::first_hosting(kind, self.hosting);
            self.host_input.clear();
            self.ticked.clear();
            self.reset_token();
        }
        self.step = Step::Host;
    }

    fn reset_token(&mut self) {
        self.token_input.clear();
        self.password_input.clear();
        self.keeps_password = true;
        self.password_sign_in = None;
        self.sign_in_failure = None;
        self.created_token = None;
        self.cli_token = None;
        self.cli_error = None;
        self.check = Check::Idle;
        self.discovery = Load::Idle;
        self.discovered_for = None;
    }

    fn start_check(&mut self, services: &mut Services) {
        let Some(draft) = self.draft(services) else {
            return;
        };
        let Some(token) = draft.token.clone() else {
            return;
        };
        if self.check.token() == Some(token.as_str()) && !matches!(self.check, Check::Failed { .. })
        {
            return;
        }
        let provider = services.providers.build_uncached(&draft);
        let task = services.background.spawn(async move {
            provider.inspect_access().await.map_err(|error| Failure {
                problem: provider.explain_denial(&error),
                message: error.to_string(),
            })
        });
        self.check = Check::Running { token, task };
    }

    /// Forces a fresh check of the current token.
    fn recheck(&mut self, services: &mut Services) {
        self.check = Check::Idle;
        self.start_check(services);
    }

    /// GitBucket's one-step sign-in with the typed username and password: a token made on its own
    /// pages ([`review_core::Provider::create_token`]), checked like a pasted one once it is there.
    fn start_password_sign_in(&mut self, services: &Services) {
        let Some(draft) = self.draft(services) else {
            return;
        };
        let provider = services.providers.build_uncached(&draft);
        let user_name = self.user_name_input.trim().to_owned();
        let password = self.password_input.clone();
        let task = services
            .background
            .spawn(async move { provider.create_token(&user_name, &password).await });
        self.sign_in_failure = None;
        self.password_sign_in = Some(task);
    }

    fn start_cli(&mut self, services: &Services, login: CliLogin) {
        let task = services.background.spawn(login.clone().fetch_token());
        self.cli_error = None;
        self.cli_fetch = Some((login, task));
    }

    fn start_discovery(&mut self, services: &mut Services) {
        let Some(draft) = self.draft(services) else {
            return;
        };
        if self.discovered_for == draft.token {
            return;
        }
        self.discovered_for.clone_from(&draft.token);
        let provider = services.providers.build_uncached(&draft);
        self.discovery.start(&services.background, async move { provider.discover_scopes().await });
    }

    /// Asks off the UI thread whether the profile's token vault could store a token (for the
    /// system's store a D-Bus round trip on Linux).
    fn start_vault_check(&mut self, services: &Services) {
        let vault = services.paths.token_vault();
        let task = services.background.spawn(async move {
            tokio::task::spawn_blocking(move || vault.check()).await.unwrap_or(Ok(()))
        });
        self.vault = VaultCheck::Running(task);
    }

    /// Stores the connection, without its token when `drops_token`; returns its name. A failure
    /// stays on the step with its fix: the store's own ([`VaultProblem`]) or the error.
    fn save(&mut self, services: &mut Services, drops_token: bool) -> Option<String> {
        let mut connection = self.draft(services)?;
        if drops_token {
            connection.token = None;
        }
        let connection_id = connection.id.clone();
        let name = connection.name.clone();
        self.save_error = None;
        match services.connections.upsert(connection) {
            Ok(()) => {
                services.connection_saved(&connection_id, cv_services::SavedBy::Owner);
                Some(name)
            }
            Err(error) => {
                match VaultProblem::of(&error) {
                    Some(problem) => self.vault = VaultCheck::Problem(problem.clone()),
                    None => {
                        self.save_error = Some(format!(
                            "{error} ({})",
                            services.paths.connections_file().display()
                        ));
                    }
                }
                None
            }
        }
    }

    /// The token store's problem with its fix: the commands to copy, the setup guide, a new check
    /// and, where a connection is about to be saved, saving it without the token.
    fn vault_message(&self, ui: &mut Ui, offers_tokenless_save: bool) -> VaultChoice {
        let mut choice = VaultChoice::default();
        let VaultCheck::Problem(problem) = &self.vault else {
            return choice;
        };
        let body = if problem.commands.is_empty() {
            problem.fix.clone()
        } else {
            format!("{}\n\n{}", problem.fix, problem.commands.join("\n"))
        };
        parts::callout(ui, parts::Tone::Warning, &problem.title, &body, |ui| {
            parts::open_button(ui, false, "Open the setup guide", problem.help_url);
            if !problem.commands.is_empty()
                && buttons::secondary_icon(ui, icons::COPY, "Copy commands").clicked()
            {
                ui.ctx().copy_text(problem.commands.join("\n"));
            }
            if buttons::secondary_icon(ui, icons::ARROW_CLOCKWISE, "Check again").clicked() {
                choice.wants_recheck = true;
            }
            if offers_tokenless_save
                && buttons::secondary_icon(ui, icons::FLOPPY_DISK, "Save without the token")
                    .clicked()
            {
                choice.wants_tokenless_save = true;
            }
        });
        choice
    }
}

#[cfg(test)]
mod tests {
    use review_core::{AccessReport, ProviderKind, UserIdentity};

    use super::{Check, CliTools, EditStart, Step, Wizard};
    use cv_runtime::background::Task;

    /// The wizard at the sign-in step with `typed` in the token field, while the token `checked`
    /// was checked and found working.
    fn checked(typed: &str, checked: &str) -> Wizard {
        let mut wizard = Wizard::for_cloud(ProviderKind::GitHub, None, CliTools::default());
        assert_eq!(wizard.step, Step::Token);
        wizard.token_input = typed.to_owned();
        let report = AccessReport::unverified(UserIdentity::default(), "Token");
        let task = Task::ready(Ok(report));
        wizard.check = Check::Running { token: checked.to_owned(), task };
        wizard.poll();
        assert!(
            !matches!(wizard.check, Check::Running { .. }),
            "a finished check is taken at once"
        );
        wizard
    }

    #[test]
    fn a_working_token_moves_on_to_its_access() {
        assert_eq!(checked("ghp_new", "ghp_new").step, Step::Access);
    }

    /// GitBucket's password: a typed one replaces the stored one, which stays otherwise; unticking
    /// "Keep the password" saves none; other platforms save none.
    #[test]
    fn the_saved_password_is_gitbuckets_typed_or_stored() {
        let stored = review_core::Connection {
            id: "gb-1".to_owned(),
            name: "Team".to_owned(),
            kind: ProviderKind::GitBucket,
            base_url: "https://git.example.com".to_owned(),
            organizations: Vec::new(),
            token: Some("token".to_owned()),
            password: Some("stored".to_owned()),
        };
        let mut wizard = Wizard::edit(&stored, CliTools::default(), EditStart::Token);
        assert_eq!(wizard.password().as_deref(), Some("stored"));
        wizard.password_input = "typed pass".to_owned();
        assert_eq!(wizard.password().as_deref(), Some("typed pass"));
        wizard.keeps_password = false;
        assert_eq!(wizard.password(), None, "not kept: neither typed nor stored");
        wizard.password_input.clear();
        assert_eq!(wizard.password(), None);

        let github = review_core::Connection { kind: ProviderKind::GitHub, ..stored };
        let wizard = Wizard::edit(&github, CliTools::default(), EditStart::Token);
        assert_eq!(wizard.password(), None);
    }

    /// GitBucket's token page lives under the account: once a username is typed, "Open token
    /// page" leads there, not to the server's front page.
    #[test]
    fn gitbuckets_token_page_follows_the_typed_username() {
        let mut wizard = Wizard::new(CliTools::default());
        wizard.kind = ProviderKind::GitBucket;
        wizard.hosting = super::Hosting::SelfHosted;
        wizard.host_input = "https://git.example.com/gitbucket".to_owned();
        let host = wizard.resolved().expect("a GitBucket host");
        assert_eq!(wizard.fix_url(&host), "https://git.example.com/gitbucket");
        wizard.user_name_input = " ada ".to_owned();
        assert_eq!(wizard.fix_url(&host), "https://git.example.com/gitbucket/ada/_application");
    }

    #[test]
    fn a_check_of_a_replaced_token_keeps_the_sign_in_step() {
        let wizard = checked("ghp_new", "ghp_old");
        assert_eq!(wizard.step, Step::Token, "the user is still pasting the new token");
        assert!(wizard.report().is_none(), "the old token's report is not the new one's");
    }
}
