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
//! - **A filter the header changed**: the cards follow it in the same frame, before the list is
//!   drawn, so no frame draws the old cards through the new filter. A repository picked on a
//!   collapsed connection opens that connection's card, and a closed section of the repository in
//!   it, as the owner's toggles do, so its list is leased and asked at once and its rows show; a
//!   filter the page starts with or keeps over a switch leaves both alone.

use cv_runtime::intents;
use cv_runtime::route::{Navigator, Route};
use cv_services::Services;
use cv_services::diff_stats;
use review_core::{PullRequestScope, StateFilter};
use review_store::{ListFilters, SectionCard, SectionKey};

use super::list_rows::{self, ListAction};
use super::queries::leases::BY_USER;
use super::queries::sources::WayOut;
use super::toolbar::HeaderAsks;
use super::{PullRequestListPage, loaded};

/// Stars or unstars a repository and saves the choice; the Favorites card follows on its next frame.
pub(crate) fn toggle_favorite(services: &mut Services, connection_id: &str, repository_key: &str) {
    let is_favorite = services.settings.favorites.toggle(connection_id, repository_key);
    services.save_settings();
    let text = if is_favorite {
        format!("{repository_key} added to favorites.")
    } else {
        format!("{repository_key} removed from favorites.")
    };
    services.toasts.success(text);
}

/// Shows or hides the overview's Favorites lane and saves the choice; the page follows on its next
/// frame.
pub(super) fn show_lane(services: &mut Services, is_shown: bool) {
    services.settings.favorites.is_lane_shown = is_shown;
    services.save_settings();
}

/// The header changed the filters (`asks`): the cards follow them now, and a repository picked on
/// a collapsed connection opens its card, a closed section of it its section (module doc).
/// Returns the role they follow.
pub(super) fn follow_filters(
    page: &mut PullRequestListPage,
    services: &mut Services,
    asks: &HeaderAsks,
) -> PullRequestScope {
    let scope = page.follow(services);
    let Some((connection_id, repository_key)) = asks.picked.clone() else {
        return scope;
    };
    if services.settings.collapsed_connections.contains(&connection_id) {
        apply(page, services, ListAction::ToggleConnectionCard(connection_id.clone()));
    }
    let sections = &services.settings.repository_sections;
    let card = SectionCard::Connection;
    if sections.is_grouped && sections.is_collapsed(card, &connection_id, &repository_key) {
        let section = SectionKey { card, connection_id, repository_key };
        apply(page, services, ListAction::ToggleSection(section));
    }
    scope
}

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
        WayOut::OpenRepositories(Some(connection_id)) => {
            navigator.go(Route::Connection { connection_id });
        }
        WayOut::OpenRepositories(None) => navigator.go(Route::Repositories),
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
            filters.labels.clear();
            services.save_settings();
        }
        ListAction::ClearPerson => {
            services.settings.list_filters.repository_person = None;
            services.save_settings();
        }
        ListAction::ToggleLabel(label) => {
            services.settings.list_filters.toggle_label(&label);
            services.save_settings();
        }
        ListAction::ClearLabels => {
            services.settings.list_filters.labels.clear();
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
