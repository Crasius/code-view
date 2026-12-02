//! The app's two pull request list pages beyond their own frames: the pages kept while another
//! page shows, or while the window is hidden, keep their lists current, and a click on the
//! navigation entry of the list shown refreshes it.

use cv_base::platform;
use cv_lists::pull_request_list::PullRequestListPage;
use cv_runtime::route::Route;
use cv_services::Services;

/// The overview and the repository page last shown, if any.
pub(super) struct ListPages<'a> {
    pub mine: &'a mut PullRequestListPage,
    pub repository: Option<&'a mut PullRequestListPage>,
}

/// Before the title bar reads them: the writes that landed whatever page shows (their log, the
/// lists' rows and the attention cue take them in this frame), then the list pages kept while
/// another page shows, or all of them while the window is hidden, catch up with their views and
/// keep their lists current (`PullRequestListPage::catch_up`), so their cards follow a write in
/// its own frame.
pub(super) fn catch_up(
    ctx: &egui::Context,
    route: &Route,
    services: &mut Services,
    pages: ListPages<'_>,
) {
    cv_services::writes::land(services);
    let is_shown = ctx.input(|input| platform::is_window_visible(input.viewport()));
    if !is_shown || *route != Route::MyPullRequests {
        pages.mine.catch_up(services);
    }
    if (!is_shown || !matches!(route, Route::RepositoryPullRequests { .. }))
        && let Some(page) = pages.repository
    {
        page.catch_up(services);
    }
}

/// The navigation entry of the list shown, clicked again: Refresh (F5).
pub(super) fn reload_shown(route: &Route, services: &mut Services, pages: ListPages<'_>) {
    match (route, pages.repository) {
        (Route::MyPullRequests, _) => pages.mine.reload(services),
        (Route::RepositoryPullRequests { .. }, Some(page)) => page.reload(services),
        _ => {}
    }
}
