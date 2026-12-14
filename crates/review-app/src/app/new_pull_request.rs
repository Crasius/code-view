//! Opening the new pull request form: Ctrl+N from any page and the pages' "New pull request"
//! buttons, on the repository the shown page belongs to.

use cv_runtime::intents::{self, RepositoryRef};
use cv_runtime::route::Route;

use super::ReviewApp;

impl ReviewApp {
    /// Ctrl+N from any page (the assistant's panel takes it first while it holds the keys), and
    /// the pages' "New pull request" buttons: the form, on the repository the page shows.
    pub(super) fn open_new_pull_request(&mut self, ctx: &egui::Context) {
        let asked = intents::take_new_pull_request(ctx).map(|ask| ask.repository).or_else(|| {
            let pressed =
                ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::N));
            pressed.then(|| self.shown_repository())
        });
        let Some(repository) = asked else {
            return;
        };
        self.new_pull_request.open(repository);
        if self.route != Route::NewPullRequest {
            self.navigator.go(Route::NewPullRequest);
        }
    }

    /// The repository the shown page belongs to, if it belongs to one.
    fn shown_repository(&self) -> Option<RepositoryRef> {
        match &self.route {
            Route::RepositoryPullRequests { connection_id, repository_key } => {
                Some(RepositoryRef {
                    connection_id: connection_id.clone(),
                    repository_key: repository_key.clone(),
                })
            }
            Route::PullRequest(key) => Some(RepositoryRef {
                connection_id: key.connection_id.clone(),
                repository_key: key.repository_key.clone(),
            }),
            _ => None,
        }
    }
}
