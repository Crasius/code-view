//! The list page's filters: the overview's state tabs and its role and repository pickers, and a
//! repository list's state tabs and person filter (`person`). Both headers read alike: title,
//! state tabs, then the pickers. They live in the settings (`ListFilters`), the same on every
//! visit.
//!
//! The repository picker offers the repositories of the loaded rows and those the Repositories page
//! cached per connection (`loaded`), and ends with "Browse repositories", which opens that page:
//! the cache holds a host's first page of repositories only, so the picker never claims to list
//! them all. A repository the rows do not name loads its own list once picked (`queries::listing`).
//!
//! The label filter belongs to every list: a row's label chip sets it, and the bar under the
//! header (`label_bar`) shows and lifts it. It counts in [`narrows`], so "Clear filters" lifts it too.

use cv_base::theme::{icons, style};
use cv_widgets::buttons;
use cv_widgets::tabs;
use review_core::{ProviderKind, PullRequestScope, StateFilter, UserIdentity};
use review_store::ListFilters;

use super::queries::sources::WayOut;
use super::toolbar::{HEADER_ROW, HeaderAsks, choice, picker};
use super::{ListSource, person};

/// The repository picker's last entry: it opens the Repositories page, whose search reaches the
/// repositories past the first page the picker knows.
pub(crate) const BROWSE_REPOSITORIES: &str = "Browse repositories";

/// The overview's repository picker, which a cut card's footer opens (`toolbar::open_picker`).
pub(crate) const REPOSITORY_PICKER: &str = "pull_request_repository";

/// Between a repository's title and its favorite star.
pub(crate) const STAR_GAP: f32 = style::SPACE_XS;

/// The state tabs of a repository's list.
const REPOSITORY_TABS: [(StateFilter, &str); 4] = [
    (StateFilter::Open, "Active"),
    (StateFilter::Merged, "Merged"),
    (StateFilter::Closed, "Abandoned"),
    (StateFilter::All, "All"),
];

/// The overview's role picker: everything visible by default, or narrowed to the user's part. It
/// sits where a repository's person filter sits, after the state tabs, so both headers read alike.
const ROLES: [(PullRequestScope, &str); 3] = [
    (PullRequestScope::Visible, "All"),
    (PullRequestScope::CreatedByMe, "Created by me"),
    (PullRequestScope::ReviewRequested, "Assigned to me"),
];

/// The overview's state tabs: a repository's without "All", which the overview's lists do not ask.
const STATE_TABS: [(StateFilter, &str); 3] = [
    (StateFilter::Open, "Active"),
    (StateFilter::Merged, "Merged"),
    (StateFilter::Closed, "Abandoned"),
];

/// The overview's role picker: room for "Assigned to me" beside its icon and caret.
const ROLE_WIDTH: f32 = 200.0;

fn repository_tab_labels() -> Vec<String> {
    REPOSITORY_TABS.iter().map(|(_, label)| (*label).to_owned()).collect()
}

fn state_tab_labels() -> Vec<String> {
    STATE_TABS.iter().map(|(_, label)| (*label).to_owned()).collect()
}

/// Pivot tabs in a slot of the header row's height, so they share the row's middle with the title
/// and the pickers and their underline sits on the row's bottom edge. The tabs' own horizontal row
/// starts at the interact height and egui centres that start in the row, so taller tabs grew
/// downwards: 4 px below the title, the row and the bar 4 px taller.
fn header_pivot(ui: &mut egui::Ui, labels: &[String], selected: usize) -> Option<usize> {
    let size = egui::vec2(tabs::pivot_width(ui, labels), HEADER_ROW);
    let layout = egui::Layout::left_to_right(egui::Align::Center);
    let slot = ui.allocate_ui_with_layout(size, layout, |ui| {
        ui.spacing_mut().interact_size.y = HEADER_ROW;
        tabs::pivot(ui, labels, selected)
    });
    slot.inner
}

/// True when the overview's filters show less than their defaults (every role, active, all
/// repositories, any labels).
pub(crate) fn narrows(filters: &ListFilters) -> bool {
    let defaults = ListFilters::default();
    overview_scope(filters.scope) != defaults.scope
        || filters.state != defaults.state
        || filters.repository.is_some()
        || !filters.labels.is_empty()
}

/// The saved role, or "All" where it is none of the overview's roles.
pub(crate) fn overview_scope(saved: PullRequestScope) -> PullRequestScope {
    if ROLES.iter().any(|(scope, _)| *scope == saved) { saved } else { PullRequestScope::Visible }
}

/// The filters' width without the overview's repository picker: what [`show`] lays out besides it.
pub(crate) fn fixed_width(ui: &egui::Ui, source: &ListSource) -> f32 {
    match source {
        // The favorite star sits between the title and the tabs, the person filter after them.
        ListSource::Repository { .. } => {
            STAR_GAP
                + buttons::icon_width()
                + tabs::pivot_width(ui, &repository_tab_labels())
                + person::WIDTH
        }
        // The role picker follows the tabs as a repository's person filter does.
        ListSource::Overview => {
            tabs::pivot_width(ui, &state_tab_labels()) + ROLE_WIDTH + style::SPACE_S
        }
    }
}

/// An overview repository picker's choice: (connection id, connection name, repository key).
pub(crate) type KnownRepository = (String, String, String);

/// The choices the pickers build only while their list is open.
pub(crate) struct Known<'a, R, P> {
    /// The overview's repositories.
    pub repositories: R,
    /// The signed-in user of a repository's connection, while known: the person filter's "Me".
    pub me: Option<&'a UserIdentity>,
    /// The people a repository's rows name, besides `me`.
    pub people: P,
    /// A repository's platform, whose words the person filter speaks.
    pub kind: ProviderKind,
}

/// The overview's state tabs and role and repository pickers, the repository one `repository_width` wide,
/// or a repository list's state tabs and person filter; notes in `asks` whether the user changed
/// one, and the Repositories page "Browse repositories" asked for. The pickers cut a long choice
/// with an ellipsis instead of growing.
pub(crate) fn show<R, P>(
    ui: &mut egui::Ui,
    source: &ListSource,
    filters: &mut ListFilters,
    repository_width: f32,
    known: Known<'_, R, P>,
    asks: &mut HeaderAsks,
) where
    R: FnOnce() -> Vec<KnownRepository>,
    P: FnOnce() -> Vec<UserIdentity>,
{
    match source {
        ListSource::Repository { .. } => {
            let selected = REPOSITORY_TABS
                .iter()
                .position(|(state, _)| *state == filters.repository_state)
                .unwrap_or(0);
            let picked = header_pivot(ui, &repository_tab_labels(), selected)
                .filter(|index| *index != selected);
            if let Some(index) = picked {
                filters.repository_state = REPOSITORY_TABS[index].0;
            }
            asks.filters_changed =
                person::show(ui, filters, known.me, known.people, known.kind) || picked.is_some();
        }
        ListSource::Overview => {
            let selected =
                STATE_TABS.iter().position(|(state, _)| *state == filters.state).unwrap_or(0);
            let picked =
                header_pivot(ui, &state_tab_labels(), selected).filter(|index| *index != selected);
            if let Some(index) = picked {
                filters.state = STATE_TABS[index].0;
            }
            let mut changed = picked.is_some();
            filters.scope = overview_scope(filters.scope);
            let role_label = ROLES
                .iter()
                .find(|(scope, _)| *scope == filters.scope)
                .map_or("All", |(_, label)| label);
            let role_name = format!("Role: {role_label}");
            let role_face = (icons::USERS, role_label);
            changed |= picker(ui, "pull_request_role", role_face, &role_name, ROLE_WIDTH, |ui| {
                ROLES.iter().fold(false, |changed, (scope, label)| {
                    choice(ui, &mut filters.scope, *scope, label).changed() || changed
                })
            });
            ui.add_space(style::SPACE_S);
            let selected = filters
                .repository
                .as_ref()
                .map_or_else(|| "All repositories".to_owned(), |(_, key)| key.clone());
            let repository_name = format!("Repository: {selected}");
            let picks = picker(
                ui,
                REPOSITORY_PICKER,
                (icons::BOOKS, &selected),
                &repository_name,
                repository_width,
                |ui| {
                    let mut changed =
                        choice(ui, &mut filters.repository, None, "All repositories").changed();
                    // Built only while the list is open: the closed picker needs none of it.
                    for (connection_id, connection_name, repository_key) in (known.repositories)() {
                        let label = format!("{repository_key}  ·  {connection_name}");
                        changed |= choice(
                            ui,
                            &mut filters.repository,
                            Some((connection_id, repository_key)),
                            &label,
                        )
                        .changed();
                    }
                    ui.separator();
                    if buttons::menu_item(ui, icons::BOOKS, BROWSE_REPOSITORIES, None, None)
                        .clicked()
                    {
                        asks.way_out = Some(WayOut::OpenRepositories(None));
                    }
                    changed
                },
            );
            if picks {
                asks.picked.clone_from(&filters.repository);
            }
            asks.filters_changed = changed || picks;
        }
    }
}
