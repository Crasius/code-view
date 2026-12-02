//! What the page's buttons ask for, and the refreshes the owner and the window ask of it.
//!
//! - **Refresh and Retry** (F5, the header's Refresh, a chip's Retry, a card's note, a failed
//!   row's edge): the leased cards load at once, by the owner; the others are owed and load by the
//!   owner when they come on screen and open (`queries::leases`). Every row takes the host's word
//!   over the user's writes it may not show yet.
//! - **A card's Refresh**: that card, or the lane's cards; the other cards keep the writes.
//! - **Retry now**: one probe through the paused origin, then as Refresh.
//! - **Expanding a card or the lane**: the owner asks for what has no fresh answer.
//! - **The return to the window**: the leased cards load now, as the schedule's own loads do.

use cv_services::Services;
use cv_services::diff_stats;
use review_core::StateFilter;
use review_store::ListFilters;

use super::list_rows::{self, ListAction};
use super::{PullRequestListPage, loaded, show_lane, toggle_favorite};

/// "Retry now" on a waiting chip: arms one probe through `origin`'s pauses and loads the page
/// again, so a request goes out to take it even where none waited.
pub(super) fn retry_now(page: &mut PullRequestListPage, services: &mut Services, origin: &str) {
    review_core::http::probe(origin);
    reload_by_hand(page, services);
}

/// Refresh and Retry of the whole page (module doc).
pub(super) fn reload_by_hand(page: &mut PullRequestListPage, services: &mut Services) {
    services.writes.lists_reloaded_by_hand();
    services.lists.retire_overlays();
    page.queries.revalidate(services);
    page.favorites.revalidate(services);
}

/// Carries out what a card's button asked for.
pub(super) fn apply(page: &mut PullRequestListPage, services: &mut Services, action: ListAction) {
    match action {
        ListAction::ToggleConnectionCard(connection_id) => {
            let collapsed = &mut services.settings.collapsed_connections;
            let is_expanded = collapsed.remove(&connection_id);
            if !is_expanded {
                collapsed.insert(connection_id.clone());
            }
            services.save_settings();
            if is_expanded {
                page.queries.expand(services, &connection_id);
            }
        }
        ListAction::ToggleFavoritesCard => {
            let favorites = &mut services.settings.favorites;
            favorites.is_collapsed = !favorites.is_collapsed;
            let is_expanded = !favorites.is_collapsed;
            services.save_settings();
            if is_expanded {
                page.favorites.expand(services);
            }
        }
        ListAction::HideFavoritesLane => show_lane(services, false),
        ListAction::ToggleStar { connection_id, repository_key } => {
            toggle_favorite(services, &connection_id, &repository_key);
        }
        ListAction::Retry => reload_by_hand(page, services),
        // Unlike Refresh, the other cards' rows still show the user's recent writes.
        ListAction::RefreshCard(key) => {
            if key == list_rows::FAVORITES_KEY {
                page.favorites.revalidate(services);
            } else {
                page.queries.refresh(services, &key);
            }
        }
        ListAction::RetryNow(origin) => retry_now(page, services, &origin),
        ListAction::ClearFilters => {
            let filters = &mut services.settings.list_filters;
            let defaults = ListFilters::default();
            filters.scope = defaults.scope;
            filters.state = defaults.state;
            filters.repository = None;
            services.save_settings();
        }
        ListAction::ClearPerson => {
            services.settings.list_filters.repository_person = None;
            services.save_settings();
        }
        ListAction::ShowAll => {
            services.settings.list_filters.repository_state = StateFilter::All;
            services.save_settings();
        }
        ListAction::CountLines(row) => {
            diff_stats::count(services, &row, |row| loaded::project_rows(page, row));
        }
        ListAction::AddMe(key) => page.requests.start(services, key),
        ListAction::ToggleSection(key) => {
            services.settings.repository_sections.toggle(key);
            services.save_settings();
        }
    }
}
