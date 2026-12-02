//! What the page's buttons ask for, and the refreshes the owner and the window ask of it.
//!
//! - **Refresh and Retry** (F5, the header's Refresh, a chip's Retry, a card's note, a failed
//!   row's edge): the leased cards load at once, by the owner; a failed card off screen or
//!   collapsed is leased until its load landed and loads by the owner too; the others are owed and
//!   load by the owner when they come on screen and open (`queries::leases`). Every row takes the
//!   host's word over the user's writes it may not show yet.
//! - **A card's Refresh**: that card, or the lane's cards; the other cards keep the writes.
//! - **Retry now**: one probe through the paused origin, then as Refresh.
//! - **A failure's way out** (a chip or a failed card's note): Fix opens the connection's setup,
//!   Authorize the host's page, "Open repositories" the repositories; Remove star unstars; a
//!   source's Retry and "Retry all" ask those units alone, by the owner.
//! - **Expanding a card or the lane**: the owner asks for what has no fresh answer.
//! - **A click on the navigation entry of the list shown**: as Refresh (F5).

use cv_runtime::intents;
use cv_runtime::route::{Navigator, Route};
use cv_services::Services;
use cv_services::diff_stats;
use review_core::StateFilter;
use review_store::ListFilters;

use super::list_rows::{self, ListAction};
use super::queries::leases::BY_USER;
use super::queries::sources::WayOut;
use super::{PullRequestListPage, loaded, show_lane, toggle_favorite};

/// "Retry now" on a waiting chip: arms one probe through `origin`'s pauses and loads the page
/// again. The page's slot names a pause only of a leased card (`card_freshness::page_slot`), and
/// the reload asks the leased cards at once, so that card's load carries the probe. A collapsed
/// card's own header still names its pause; its click arms the probe, and the card's load carries
/// it once the card is open again (until then nothing of that card is asked).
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

/// A way out a chip or a note offered: what needs only the window or the navigator happens here;
/// removing a star and a retry of sources come back as the page's [`ListAction`].
pub(super) fn way_out(
    way: WayOut,
    ctx: &egui::Context,
    navigator: &mut Navigator,
) -> Option<ListAction> {
    match way {
        WayOut::Fix(connection_id) => intents::request_fix(ctx, &connection_id),
        WayOut::Authorize(url) => ctx.open_url(egui::OpenUrl::new_tab(url)),
        WayOut::OpenRepositories => navigator.go(Route::Repositories),
        WayOut::RemoveStar(star) => {
            let (connection_id, repository_key) = (star.connection_id, star.repository_key);
            return Some(ListAction::ToggleStar { connection_id, repository_key });
        }
        WayOut::Retry(units) => return Some(ListAction::RetrySources(units)),
    }
    None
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
        ListAction::RetrySources(units) => services.lists.refresh_units(&units, BY_USER),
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
