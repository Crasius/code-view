//! The app's two pull request list pages beyond their own frames: the pages kept while another
//! page shows, or while the window is hidden, keep their lists current, and a click on the
//! navigation entry of the list shown refreshes it.
//!
//! A page's kept lists are renewed in one place, right before the lists tick ([`end_frame`], and
//! [`tick_while_hidden`] for a hidden window): every page the route does not show at that moment
//! keeps its lists there, the shown one when it leases its cards. Leases live for one frame, so a
//! page kept only where it caught up (before the title bar) lost its lists for the frame in which
//! the route changed after that point (the rail, the title bar's search, the Settings shortcut):
//! the tick ended them, and the next frame's lease loaded them again as newly leased (review of
//! prl-schedule, findings 1, 7 and 13). A route changed after the tick (`apply_navigation`) leaves
//! the page shown in this frame, which leased its cards.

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
/// another page shows, or all of them while the window is hidden, catch up with their views
/// (`PullRequestListPage::catch_up`), so their cards follow a write in its own frame.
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

/// `App::logic`: while the window is not visible the list pages catch up and the lists tick here,
/// and true says so: `App::ui`, which eframe runs after it in a pass that also draws (kittest's
/// frames, a hidden window asked to paint), then leaves the tick to it ([`end_frame`]), so a pass
/// ticks once. A visible window's lists tick at the end of `App::ui`, after the page set its
/// leases. On Wayland a covered window says it is visible (`platform::is_window_visible`): when the
/// compositor withholds its frames eframe runs `App::logic` alone and the lists wait for the next
/// drawn frame \[untested on a Wayland host\].
pub(super) fn tick_while_hidden(
    ctx: &egui::Context,
    route: &Route,
    services: &mut Services,
    pages: ListPages<'_>,
) -> bool {
    if ctx.input(|input| platform::is_window_visible(input.viewport())) {
        return false;
    }
    let ListPages { mine, mut repository } = pages;
    catch_up(ctx, route, services, ListPages { mine, repository: repository.as_deref_mut() });
    mine.keep(services);
    if let Some(page) = repository {
        page.keep(services);
    }
    services.end_frame(ctx);
    true
}

/// The end of `App::ui`'s frame, unless `App::logic` ended it in this pass
/// ([`tick_while_hidden`]): every list page the route does not show keeps its lists (module doc),
/// then the services' frame ends.
pub(super) fn end_frame(
    ctx: &egui::Context,
    route: &Route,
    services: &mut Services,
    pages: ListPages<'_>,
    is_ended: bool,
) {
    if is_ended {
        return;
    }
    if *route != Route::MyPullRequests {
        pages.mine.keep(services);
    }
    if !matches!(route, Route::RepositoryPullRequests { .. })
        && let Some(page) = pages.repository
    {
        page.keep(services);
    }
    services.end_frame(ctx);
}

/// The navigation entry of the list shown, clicked again: Refresh (F5).
pub(super) fn reload_shown(route: &Route, services: &mut Services, pages: ListPages<'_>) {
    match (route, pages.repository) {
        (Route::MyPullRequests, _) => pages.mine.reload(services),
        (Route::RepositoryPullRequests { .. }, Some(page)) => page.reload(services),
        _ => {}
    }
}
