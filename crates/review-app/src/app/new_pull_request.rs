//! Opening the new pull request form: Ctrl+N from any page and the pages' "New pull request"
//! buttons, on the repository the shown page belongs to.

use cv_pr_author::create::NewPullRequestPage;
use cv_runtime::intents::{self, RepositoryRef};
use cv_runtime::route::{Navigator, Route};

/// Ctrl+N from any page (the assistant's panel takes it first while it holds the keys), and the
/// pages' "New pull request" buttons: the form, on the repository the shown `route` belongs to.
pub(super) fn open(
    ctx: &egui::Context,
    route: &Route,
    page: &mut NewPullRequestPage,
    navigator: &mut Navigator,
) {
    let asked = intents::take_new_pull_request(ctx).map(|ask| ask.repository).or_else(|| {
        let pressed =
            ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::N));
        pressed.then(|| shown_repository(route))
    });
    let Some(repository) = asked else {
        return;
    };
    page.open(repository);
    if *route != Route::NewPullRequest {
        navigator.go(Route::NewPullRequest);
    }
}

/// The repository the shown page belongs to, if it belongs to one.
fn shown_repository(route: &Route) -> Option<RepositoryRef> {
    match route {
        Route::RepositoryPullRequests { connection_id, repository_key } => Some(RepositoryRef {
            connection_id: connection_id.clone(),
            repository_key: repository_key.clone(),
        }),
        Route::PullRequest(key) => Some(RepositoryRef {
            connection_id: key.connection_id.clone(),
            repository_key: key.repository_key.clone(),
        }),
        _ => None,
    }
}
