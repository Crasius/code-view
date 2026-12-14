//! The header bar of the overview and of a repository's list: one look, so moving between them
//! never shifts the bar or the list below it.

use std::sync::Arc;

use cv_services::Services;
use cv_testkit::ScratchDir;
use cv_testkit::provider::{Script, Scripted};
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

use super::{ListSource, PullRequestListPage};

struct NoHost;

impl Script for NoHost {}

/// The page's header alone, with the bottom it drew to.
struct Scene {
    page: PullRequestListPage,
    services: Option<Services>,
    dir: Arc<ScratchDir>,
    bottom: f32,
}

fn header_of(source: ListSource, name: &str) -> Harness<'static, Scene> {
    let state = Scene {
        page: PullRequestListPage::new(source),
        services: None,
        dir: Arc::new(ScratchDir::new(name)),
        bottom: 0.0,
    };
    let mut harness = Harness::builder().with_size([1280.0, 400.0]).build_ui_state(
        |ui, scene: &mut Scene| {
            let Scene { page, services, dir, bottom } = scene;
            let services = services.get_or_insert_with(|| {
                cv_base::theme::fonts::install(ui.ctx());
                Services::new(ui.ctx().clone(), dir.app_paths(), |_, _| Arc::new(Scripted(NoHost)))
            });
            page.header(ui, services, None, None);
            *bottom = ui.min_rect().bottom();
        },
        state,
    );
    harness.run();
    harness
}

/// Regression: the overview's role filter was a segmented control with room below it, so its bar
/// stood taller than a repository's, whose pivot tabs sit on the bar's bottom border.
#[test]
fn the_overview_header_matches_a_repository_header() {
    let overview = header_of(ListSource::Overview, "header-overview");
    let repository = header_of(
        ListSource::Repository { connection_id: "gl".into(), repository_key: "acme/app".into() },
        "header-repository",
    );
    let bottom = repository.state().bottom;
    assert_eq!(overview.state().bottom, bottom, "both bars end at one height");
    for harness in [&overview, &repository] {
        let tab = harness.get_by_role_and_label(Role::Tab, "Active").rect();
        let refresh = harness.get_by_role_and_label(Role::Button, "Refresh (F5)").rect();
        assert!((tab.bottom() - bottom).abs() <= 1.0, "{tab:?} sits on the border at {bottom}");
        assert!(
            (tab.center().y - refresh.center().y).abs() < 1.0,
            "the tabs share the tools' middle: {tab:?} {refresh:?}"
        );
    }
    // The breadcrumb names the page; the bar does not repeat it.
    assert!(overview.query_by_label("Pull requests").is_none(), "no title in the overview's bar");
    assert!(
        repository.query_by_role_and_label(Role::Label, "acme/app").is_none(),
        "no title in a repository's bar"
    );
}
