//! GitBucket's one-step sign-in: the username typed for it, the sign-in in flight, and the token it
//! made or why it made none. The password is the step's own field; the connection keeps it for
//! images only when this sign-in proved it, so a password GitBucket refused is never saved.

use cv_runtime::background::{Task, TaskPoll};
use cv_services::Services;
use review_core::{Connection, ProblemAction, SignInFailure};

#[derive(Default)]
pub(super) struct OneStep {
    /// The username; also names GitBucket's token page.
    pub(super) user_name: String,
    /// The sign-in in flight and the password it tries.
    task: Option<(Task<Result<String, SignInFailure>>, String)>,
    /// Why the last sign-in made no token.
    pub(super) failure: Option<SignInFailure>,
    /// The token the sign-in made.
    pub(super) token: Option<String>,
    /// The password the sign-in made its token with.
    pub(super) password: Option<String>,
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
            .spawn(async move { provider.create_token(&user_name, &password).await });
        self.failure = None;
        self.task = Some((task, tried));
    }

    pub(super) fn is_running(&self) -> bool {
        self.task.is_some()
    }

    /// The typed username, trimmed, when there is one.
    pub(super) fn typed_user(&self) -> Option<&str> {
        Some(self.user_name.trim()).filter(|name| !name.is_empty())
    }

    /// Takes the sign-in's outcome; true when it brought a token, which is then checked like a
    /// pasted one. A sign-in that was lost offers `token_page`, like every failure.
    pub(super) fn poll(&mut self, token_page: Option<String>) -> bool {
        let Some((task, tried)) = &mut self.task else {
            return false;
        };
        let made = match task.poll() {
            TaskPoll::Pending => return false,
            TaskPoll::Done(Ok(token)) => {
                self.token = Some(token);
                self.password = Some(std::mem::take(tried));
                self.failure = None;
                true
            }
            TaskPoll::Done(Err(failure)) => {
                self.failure = Some(failure);
                false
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
                false
            }
        };
        self.task = None;
        made
    }
}
