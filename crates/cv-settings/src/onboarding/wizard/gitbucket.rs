//! GitBucket's one-step sign-in: the username typed for it, the sign-in in flight, and the token it
//! made or why it made none. The password is the step's own field; the connection keeps it for
//! images only when this sign-in proved it, or, opened for the password alone, its check
//! ([`OneStep::check`]), so a password GitBucket refused is never saved.

use cv_runtime::background::{Task, TaskPoll};
use cv_services::Services;
use review_core::{Connection, ProblemAction, ProviderKind, SignInFailure};

use super::Wizard;

#[derive(Default)]
pub(super) struct OneStep {
    /// The username; also names GitBucket's token page.
    pub(super) user_name: String,
    /// The sign-in or password check in flight and the password it tries; a sign-in brings a
    /// token, a check none.
    task: Option<(Attempt, String)>,
    /// Why the last sign-in made no token, or the last check refused the password.
    pub(super) failure: Option<SignInFailure>,
    /// The token the sign-in made.
    pub(super) token: Option<String>,
    /// The password the sign-in made its token with, or the check proved.
    pub(super) password: Option<String>,
}

/// A sign-in (the token it made) or a password check (none) in flight.
type Attempt = Task<Result<Option<String>, SignInFailure>>;

/// What [`OneStep::poll`] took.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Polled {
    /// Nothing finished, or it failed.
    Nothing,
    /// The sign-in made a token.
    Token,
    /// The check proved the password.
    Password,
}

impl OneStep {
    /// Signs in on `draft`'s server with the typed username and `password`: a token made on
    /// GitBucket's own pages ([`review_core::Provider::create_token`]).
    pub(super) fn start(&mut self, services: &Services, draft: &Connection, password: String) {
        let provider = services.providers.build_uncached(draft);
        let user_name = self.user_name.trim().to_owned();
        let tried = password.clone();
        let task = services
            .background
            .spawn(async move { provider.create_token(&user_name, &password).await.map(Some) });
        self.failure = None;
        self.task = Some((task, tried));
    }

    /// Checks `password` for the account of `draft`'s token, when the step opened for the password
    /// alone ([`review_core::Provider::check_password`]).
    pub(super) fn check(&mut self, services: &Services, draft: &Connection, password: String) {
        let provider = services.providers.build_uncached(draft);
        let tried = password.clone();
        let task = services
            .background
            .spawn(async move { provider.check_password(&password).await.map(|()| None) });
        self.failure = None;
        self.password = None;
        self.task = Some((task, tried));
    }

    pub(super) fn is_running(&self) -> bool {
        self.task.is_some()
    }

    /// The typed username, trimmed, when there is one.
    pub(super) fn typed_user(&self) -> Option<&str> {
        Some(self.user_name.trim()).filter(|name| !name.is_empty())
    }

    /// Takes the outcome of the sign-in or check; a made token is then checked like a pasted one.
    /// One that was lost offers `token_page`, like every failure.
    pub(super) fn poll(&mut self, token_page: Option<String>) -> Polled {
        let Some((task, tried)) = &mut self.task else {
            return Polled::Nothing;
        };
        let made = match task.poll() {
            TaskPoll::Pending => return Polled::Nothing,
            TaskPoll::Done(Ok(token)) => {
                self.password = Some(std::mem::take(tried));
                self.failure = None;
                match token {
                    Some(token) => {
                        self.token = Some(token);
                        Polled::Token
                    }
                    None => Polled::Password,
                }
            }
            TaskPoll::Done(Err(failure)) => {
                self.failure = Some(failure);
                Polled::Nothing
            }
            TaskPoll::Lost => {
                let actions = token_page
                    .map(|url| ProblemAction {
                        label: "Open token page".to_owned(),
                        url,
                        organization: None,
                    })
                    .into_iter()
                    .collect();
                self.failure = Some(SignInFailure {
                    title: "The sign-in stopped unexpectedly.".to_owned(),
                    fix: "Sign in again, or create a token on the token page.".to_owned(),
                    actions,
                });
                Polled::Nothing
            }
        };
        self.task = None;
        made
    }
}

/// GitBucket's password in the wizard: the one-step sign-in, the check of a password typed alone,
/// and which password the connection keeps.
impl Wizard {
    /// The password the connection is saved with: GitBucket's only, when kept; the one the
    /// one-step sign-in or the password check proved, or else the stored one. A typed password
    /// GitBucket did not accept is never saved: a refused one would only fail every image again.
    pub(super) fn password(&self) -> Option<String> {
        if self.kind != ProviderKind::GitBucket || !self.keeps_password {
            return None;
        }
        if let Some(password) = &self.one_step.password {
            return Some(password.clone());
        }
        self.existing.as_ref().and_then(|connection| connection.password().map(str::to_owned))
    }

    /// A password is typed that no sign-in or check proved yet.
    pub(super) fn typed_password_is_unproven(&self) -> bool {
        !self.password_input.is_empty()
            && self.one_step.password.as_deref() != Some(self.password_input.as_str())
    }

    /// GitBucket's step offers the one-step sign-in with username and password; opened for the
    /// password alone (the token is fine), it does not.
    pub(super) fn signs_in_with_password(&self) -> bool {
        self.kind == ProviderKind::GitBucket && !self.for_password
    }

    /// GitBucket's one-step sign-in with the typed username and password ([`OneStep::start`]).
    pub(super) fn start_password_sign_in(&mut self, services: &Services) {
        if let Some(draft) = self.draft(services) {
            self.one_step.start(services, &draft, self.password_input.clone());
        }
    }

    /// Opened for the password alone: checks the typed one ([`OneStep::check`]).
    pub(super) fn start_password_check(&mut self, services: &Services) {
        if let Some(draft) = self.draft(services) {
            self.one_step.check(services, &draft, self.password_input.clone());
        }
    }
}
