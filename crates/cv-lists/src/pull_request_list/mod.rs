//! Pull request lists: the overview across every connection (all the user can see, or created by
//! / assigned to them), or all pull requests of one repository.
//!
//! The overview groups rows in one card per connection. Hosts answer at their own pace and fail on
//! their own; a card per host keeps a slow or failing host's skeleton or error inside its card, so
//! rows of the other hosts never reshuffle when it arrives (a flat list merged across hosts would
//! jump). Within a card rows are newest first, with the repository in its own column. Above them
//! the Favorites card mixes the starred repositories of every host (see `favorites`), each
//! repository's rows as it answers. With the Favorites lane
//! hidden (an option) the card is gone and asks nothing; each card lists the rows of starred
//! repositories first instead, marked with a star. Another option, on by default, groups each
//! card's rows by repository under a header per repository (`list_rows::cards::sections`); the
//! page header's books tool switches it, as does Settings.
//!
//! A row's label chip filters every list by its label; more labels narrow further, each must
//! match. The filter narrows the loaded rows (`list_rows::filter`) and shows in a bar under the
//! header (`label_bar`) while it names a label.
//!
//! Each row shows its checks and approvals (`statuses`): what the listing brought at once, the
//! rest asked for the rows on screen only and asked again when a relist leaves them unsettled.
//!
//! The page loads nothing itself: each card is a view of a list of the lists service
//! (`Services::lists`), which loads, saves and schedules. Each frame the page is shown it leases
//! the open cards on screen (`list_rows::Painted::cards`) for that frame; only leased lists load.
//! Every frame, shown or not, the page also keeps its lists current
//! ([`PullRequestListPage::keep`], D9): the overview the cards and the Favorites lane it leased when
//! last shown, as far as the settings still show them (a lane switched off or a repository
//! unstarred is kept no more), with the cards of its last-used other state filter in the
//! background; a repository page the lists of the [`RECENT_REPOSITORIES`] repositories used last
//! (the one behind an open pull request among them), one slot per repository in the repository
//! state filter in force, and the same repositories in the state a switch left in the background.
//! A shown page keeps them when it leases its cards; the app keeps every other page once per frame,
//! right before the lists tick, whatever way the route changed in that frame (`list_pages.rs`).
//! The kept sets keep their order from frame to frame, so an unchanged set costs the store nothing,
//! and drop the lists of a connection whose stamp changed. A page that is not shown syncs its
//! cards with their views every frame (`catch_up`). The owner's Refresh and Retry
//! ask the leased cards at once and are owed to the others until they scroll in or are expanded,
//! the failed ones aside: the page's Retry leases them until their load landed (`actions`,
//! `queries::leases`). The page header's slot takes "Saved", "Slowed" and "Checked" with their age
//! from the cards on screen alone, failures and loads from every card; with none on screen it names
//! no age (`queries::card_freshness::page_slot`). A
//! warm leases the cards that were on screen for one frame; a page never shown yet knows no screen,
//! so a warm before its first frame loads nothing. The size column, the checks and the read-ahead
//! ask for rows on screen only, while the window is visible (`statuses`, `warm`,
//! [`cv_services::diff_stats`]).
//!
//! While leased, a list refreshes on the service's schedule ([`LIST_INTERVAL`]) while the window is
//! visible, focused or not, and at the service's slower interval while it is not; a return to the
//! window asks nothing of its own, the schedule loads what is older than its interval. Like every
//! relist, each refresh also renews the checks and votes of the rows on screen (`statuses`).

mod actions;
mod changes;
mod favorites;
mod filters;
mod interest;
mod label_bar;
mod list_rows;
mod loaded;
mod pauses;
mod person;
mod queries;
mod statuses;
mod toolbar;
mod warm;

use std::collections::BTreeSet;

use cv_base::platform::shortcut;
use cv_base::theme::{self, icons};
use cv_runtime::intents::{self, RepositoryRef};
use cv_runtime::lists::ListKey;
use cv_runtime::route::{Navigator, Route};
use cv_services::Services;
use cv_services::diff_stats;
use cv_services::self_review::{Identities, RowRequests};
use cv_services::writes::{self, Added, Effect};
use cv_widgets::states::{self, Action};
use cv_widgets::{scroll, star};
use review_core::{PullRequestScope, StateFilter, UserIdentity};
use review_store::{AppSettings, Favorites, ListFilters};

pub use cv_runtime::lists::policy::LIST_INTERVAL;

pub(crate) use self::actions::toggle_favorite;
use self::favorites::FavoriteQueries;
use self::filters::{STAR_GAP, narrows, overview_scope};
use self::list_rows::{EmptyOffer, FavoritesLane, ListInput, RowFilter, SIDE_MARGIN};
use self::pauses::Pauses;
use self::person::PersonMatch;
pub(crate) use self::queries::cache_stamp;
use self::queries::leases::Leasing;
use self::queries::view::Reader;
use self::queries::{Asked, CardFreshness, ConnectionQueries, Moment, card_freshness};
use self::statuses::RowStatuses;
pub use self::toolbar::{FAVORITES_LANE, GROUP_BY_REPOSITORY};
use self::toolbar::{
    HEADER_ROW, HeaderAsks, HeaderLayout, HeaderStar, OverviewTools, header_tools,
};
use self::warm::Warming;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListSource {
    /// Every connection's pull requests, one card per connection.
    Overview,
    Repository {
        connection_id: String,
        repository_key: String,
    },
}

impl ListSource {
    /// The overview across every connection, not one repository's list.
    pub(crate) fn is_overview(&self) -> bool {
        matches!(self, Self::Overview)
    }
}

pub const SEARCH_TOOLTIP: &str = concat!("Search (", shortcut!(command "K"), ")");
/// The header's button that opens the form for a new pull request, on the list's repository.
pub(crate) const NEW_PULL_REQUEST: &str =
    concat!("New pull request (", shortcut!(command "N"), ")");

/// How many repository lists used last a repository page keeps current (D9): our number.
pub const RECENT_REPOSITORIES: usize = 3;

/// The holders of the lists each page keeps current, whether it shows or not.
const KEPT_OVERVIEW: &str = "overview:kept";
const KEPT_LANE: &str = "favorites:kept";
const KEPT_REPOSITORIES: &str = "repository:kept";

/// `a` and `b` are lists of the same repository of the same connection, whatever their state.
fn is_same_repository(a: &ListKey, b: &ListKey) -> bool {
    a.connection.id == b.connection.id && a.repository == b.repository
}

/// The lists of `keys` whose repository the settings' `favorites` star: the Favorites lane keeps
/// only those.
fn starred<'a>(
    favorites: &'a Favorites,
    keys: impl Iterator<Item = &'a ListKey> + 'a,
) -> impl Iterator<Item = &'a ListKey> + 'a {
    keys.filter(|key| {
        key.repository
            .as_ref()
            .is_some_and(|repository| favorites.contains(&key.connection.id, repository))
    })
}

/// The role, state and repository filters live in the settings (`ListFilters`): the same on every
/// visit and after a restart. Finding a pull request by text is the title bar's search (Ctrl+K),
/// which the header's search button opens.
pub struct PullRequestListPage {
    source: ListSource,
    queries: ConnectionQueries,
    /// The overview's Favorites card; unused by a repository's list.
    favorites: FavoriteQueries,
    /// "Add me as reviewer" asked from rows.
    requests: RowRequests,
    /// The checks and votes of rows, beyond what their listing brought.
    statuses: RowStatuses,
    /// The pages around the row the pointer rests on, read ahead of the click.
    warming: Warming,
    /// The cards on screen the last frame the page was shown (`list_rows::Painted::cards`);
    /// `None` before its first frame.
    on_screen: Option<BTreeSet<String>>,
    /// A repository page's lists of the repositories used last, the latest first, one per
    /// repository, whatever state each was used in.
    recent: Vec<ListKey>,
    /// The repository state filter a repository page's slots were last kept in.
    state_in_use: Option<StateFilter>,
    /// The repository state filter a switch left: its slots stay current in the background.
    former: Option<StateFilter>,
}

impl PullRequestListPage {
    pub fn new(source: ListSource) -> Self {
        Self {
            source,
            queries: ConnectionQueries::default(),
            favorites: FavoriteQueries::default(),
            requests: RowRequests::default(),
            statuses: RowStatuses::default(),
            warming: Warming::default(),
            on_screen: None,
            recent: Vec::new(),
            state_in_use: None,
            former: None,
        }
    }

    /// The repository page of `source`, which takes over the repository lists `left` (the page it
    /// replaces) used last, in the state in force and the state a switch left: they stay current.
    pub fn after(source: ListSource, left: Option<Self>) -> Self {
        let Some(left) = left else {
            return Self::new(source);
        };
        let Self { recent, state_in_use, former, .. } = left;
        Self { recent, state_in_use, former, ..Self::new(source) }
    }

    pub fn source(&self) -> &ListSource {
        &self.source
    }

    /// While another page is shown and the user will likely come here next: leases the cards
    /// that were on screen when it was last shown, for this frame, so what is older than a lease
    /// that appears loads is asked for in the background; the rows are current when the user
    /// arrives, and their checks and votes are renewed then.
    pub fn warm(&mut self, services: &mut Services) {
        let (scope, state) = self.query(&services.settings.list_filters);
        self.queries.ensure(services, &self.source, scope, state, Asked::AsItAppears);
        if self.has_lane(services) {
            self.favorites.ensure(services, scope, state);
        }
        if let Some(on_screen) = self.on_screen.clone() {
            self.lease(services, on_screen);
        }
    }

    /// Once per frame while another page shows, or while the window is hidden
    /// (`App::catch_up_lists`, after the writes landed and before the title bar): brings every card
    /// up to date with its view, so a write is followed in its own frame, an answer that lands
    /// meanwhile is marked in its own, and the title bar's search reads current rows. A lane the
    /// settings switched off meanwhile goes, as on a shown page. Its read does not count as showing
    /// the lists (`Lists::view_kept`); a page that was never shown has no cards. The lists stay
    /// current through [`Self::keep`], at the frame's end.
    pub fn catch_up(&mut self, services: &mut Services) {
        if !self.has_lane(services) {
            self.favorites = FavoriteQueries::default();
        }
        self.sync(services, Reader::Kept);
    }

    /// Refresh (F5) of the whole page: what a click on the navigation entry of the list shown does.
    pub fn reload(&mut self, services: &mut Services) {
        actions::reload_by_hand(self, services);
    }

    /// The overview with its Favorites lane shown.
    fn has_lane(&self, services: &Services) -> bool {
        self.source.is_overview() && services.settings.favorites.is_lane_shown
    }

    /// A repository list's signed-in user, asked for until known: its person filter offers "Me".
    fn me(&self, services: &Services) -> Option<UserIdentity> {
        let ListSource::Repository { connection_id, .. } = &self.source else {
            return None;
        };
        services.identities.ask(connection_id);
        services.identities.known(connection_id)
    }

    /// After the frame's cards were painted: remembers which are on screen and leases the open
    /// ones for this frame. Only the overview sets the lane's lease sets: the holders are shared,
    /// and a repository page, which has no lane, would end the overview's.
    fn lease(&mut self, services: &mut Services, cards: BTreeSet<String>) {
        let has_lane = self.has_lane(services);
        let on_screen = &*self.on_screen.insert(cards);
        self.queries.lease(services, on_screen);
        if self.source.is_overview() {
            let is_lane_on_screen = has_lane && on_screen.contains(list_rows::FAVORITES_KEY);
            self.favorites.lease(services, is_lane_on_screen);
        }
        self.keep(services);
    }

    /// Once per frame, shown or not: sets the lists the page keeps current (module doc, D9). A
    /// shown page calls it when it leases its cards; the app calls it for every other page right
    /// before the lists tick (`list_pages::end_frame`), so no route change leaves a frame in which
    /// the lists a page keeps are leased by nobody. The overview keeps the cards and the lane it
    /// leased last, the lane's only while the settings star them; a repository page notes its own
    /// list first among the ones used last and keeps those. The lists it keeps are asked of the
    /// store once, under one lock, which names the ones to plan (`queries::unplanned`); their plans
    /// land in one store call (`queries::set_recipes`). So a card planned before its provider's
    /// plan was final (GitHub before the login) takes the final one in the frame after the answer
    /// that makes it final, and a frame with nothing to plan (every list final, or waiting with
    /// nothing new) takes that one lock and copies no key.
    pub fn keep(&mut self, services: &mut Services) {
        // Before any list is planned: a changed "Reviewed by" plans the repository pages' lists
        // again (`queries::listing`).
        let reviewed_by = person::reviewed_by(&services.settings.list_filters);
        services.lists.follow_reviewed_by(reviewed_by);
        if self.source.is_overview() {
            let cards = self.queries.leasing();
            let lane = self.favorites.leasing();
            let favorites = &services.settings.favorites;
            let lane_lists = starred(favorites, lane.leased().chain(lane.other()));
            let lists = cards.leased().chain(cards.other()).chain(lane_lists);
            let unplanned = queries::unplanned(&services.lists, lists);
            queries::set_recipes(services, unplanned);
            Leasing::keep(&mut services.lists, KEPT_OVERVIEW, cards.leased(), cards.other());
            let favorites = &services.settings.favorites;
            let (kept, other) =
                (starred(favorites, lane.leased()), starred(favorites, lane.other().iter()));
            Leasing::keep(&mut services.lists, KEPT_LANE, kept, other);
            return;
        }
        // One slot per repository, in the state in force: the state filter is one setting for
        // every repository page. The state a switch left keeps the same slots in the background.
        for key in self.queries.leasing().leased() {
            self.recent.retain(|recent| !is_same_repository(recent, key));
            self.recent.insert(0, key.clone());
        }
        self.recent.retain(|key| queries::leases::is_current(services, key));
        self.recent.truncate(RECENT_REPOSITORIES);
        let state = services.settings.list_filters.repository_state;
        if self.state_in_use.is_some_and(|used| used != state) {
            self.former = self.state_in_use;
        }
        self.state_in_use = Some(state);
        let in_state = |state: StateFilter| -> Vec<ListKey> {
            self.recent.iter().map(|key| ListKey { state, ..key.clone() }).collect()
        };
        let kept = in_state(state);
        let background = self.former.filter(|former| *former != state).map(in_state);
        let background = background.unwrap_or_default();
        let unplanned = queries::unplanned(&services.lists, kept.iter().chain(&background));
        queries::set_recipes(services, unplanned);
        Leasing::keep(&mut services.lists, KEPT_REPOSITORIES, &kept, &background);
    }

    /// Brings every card up to date with its view.
    fn sync(&mut self, services: &Services, reader: Reader) {
        self.queries.sync(services, reader);
        self.favorites.sync(services, reader);
    }

    fn query(&self, filters: &ListFilters) -> (PullRequestScope, StateFilter) {
        match self.source {
            ListSource::Overview => (overview_scope(filters.scope), filters.state),
            ListSource::Repository { .. } => {
                (PullRequestScope::Repository, filters.repository_state)
            }
        }
    }

    /// The cards follow the filters in force and sync with their views, the lane's while it shows;
    /// returns the role they follow. A hidden lane keeps no rows: they would still turn up in the
    /// search and the pickers.
    fn follow(&mut self, services: &mut Services) -> PullRequestScope {
        let (scope, state) = self.query(&services.settings.list_filters);
        self.queries.ensure(services, &self.source, scope, state, Asked::ByOwner);
        // What landed meanwhile (a write, also a left page's; a read-ahead; a line count's
        // detail): before the cards sync, so the rows show it in this frame.
        writes::land(services);
        self.warming.poll(services);
        diff_stats::poll(services);
        self.queries.sync(services, Reader::Shown);
        if self.has_lane(services) {
            self.favorites.ensure(services, scope, state);
            self.favorites.sync(services, Reader::Shown);
        } else {
            self.favorites = FavoriteQueries::default();
        }
        scope
    }

    pub fn show(&mut self, ui: &mut egui::Ui, services: &mut Services, navigator: &mut Navigator) {
        let cards = || self.queries.cards_and_own().chain(self.favorites.cards());
        self.statuses.poll(|key| cards().any(|card| card.lists(key)));
        let mut scope = self.follow(services);
        self.poll_requests(services);
        // One read of the pauses for the bar and the chips alike.
        let moment = Moment::of(services);
        let pauses = moment.pauses();
        let cards = card_freshness::one_per_list(self.queries.cards(), self.favorites.cards());
        let slot = card_freshness::page_slot(cards, &moment);
        let me = self.me(services);
        let mut asks = self.header(ui, services, slot.as_ref(), me.as_ref());
        if asks.wants_refresh {
            actions::reload_by_hand(self, services);
        }
        if asks.wants_new_pull_request {
            let repository = match &self.source {
                ListSource::Repository { connection_id, repository_key } => Some(RepositoryRef {
                    connection_id: connection_id.clone(),
                    repository_key: repository_key.clone(),
                }),
                ListSource::Overview => None,
            };
            intents::request_new_pull_request(ui.ctx(), repository);
        }
        if let Some(origin) = &asks.resume {
            actions::retry_now(self, services, origin);
        }
        if let Some(action) =
            asks.way_out.take().and_then(|way| actions::way_out(way, ui.ctx(), navigator))
        {
            actions::apply(self, services, action);
        }
        if let Some(action) = asks.labels.take() {
            actions::apply(self, services, action);
        }
        if asks.toggles_sections {
            let sections = &mut services.settings.repository_sections;
            sections.is_grouped = !sections.is_grouped;
        }
        if asks.filters_changed || asks.toggles_sections {
            services.save_settings();
        }
        match (asks.star, &self.source) {
            (Some(HeaderStar::Lane), _) => {
                let is_shown = !services.settings.favorites.is_lane_shown;
                actions::show_lane(services, is_shown);
            }
            (
                Some(HeaderStar::Repository),
                ListSource::Repository { connection_id, repository_key },
            ) => toggle_favorite(services, connection_id, repository_key),
            _ => {}
        }
        if asks.filters_changed {
            scope = actions::follow_filters(self, services, &asks);
        }

        if services.connections.all().is_empty() {
            let picked = states::message_with_actions(
                ui,
                icons::PLUGS,
                "No connections",
                "Connect Azure DevOps, GitHub or GitLab to see your pull requests here.",
                &[Action::primary(icons::PLUS, "Add a connection")],
            );
            if picked.is_some() {
                navigator.go(Route::Settings);
            }
            return;
        }
        let cards = self.list(ui, services, navigator, (scope, me), (&pauses, &moment));
        self.lease(services, cards);
    }

    /// The header: the repository's star, filters and tools, on one row or with the filters on a
    /// second one; returns what it asked for. No title: the breadcrumb above already names the
    /// page, and a heading here only repeated it.
    fn header(
        &self,
        ui: &mut egui::Ui,
        services: &mut Services,
        slot: Option<&CardFreshness>,
        me: Option<&UserIdentity>,
    ) -> HeaderAsks {
        let Services { settings, cache, connections, .. } = services;
        let mut cached = loaded::Cached { cache, connections: connections.all() };
        let palette = theme::palette(ui.ctx());
        let mut asks = HeaderAsks::default();
        egui::Frame::new()
            .fill(palette.surface)
            // Lined up with the cards below, which keep the scroll gutter free on the right.
            .inner_margin(scroll::with_gutter(egui::Margin {
                left: SIDE_MARGIN as i8,
                right: SIDE_MARGIN as i8,
                top: 16,
                bottom: 0,
            }))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                // The page's name, which the breadcrumb shows: the freshness chip is named after it.
                let title = match &self.source {
                    ListSource::Overview => "Pull requests".to_owned(),
                    ListSource::Repository { repository_key, .. } => repository_key.clone(),
                };
                let layout = HeaderLayout::plan(
                    ui.available_width(),
                    filters::fixed_width(ui, &self.source),
                    self.source.is_overview(),
                    cv_widgets::freshness::width(ui.ctx()),
                );
                // One row: the repository's star, filters, then the tools from the right edge. Every
                // width is planned above, so nothing moves while the window keeps its size.
                asks = self.header_row(ui, (settings, &mut cached), (&title, me), layout, slot);
                if layout.filters_wrap {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        ui.set_min_height(HEADER_ROW);
                        filters::show(
                            ui,
                            &self.source,
                            &mut settings.list_filters,
                            layout.repository_width,
                            loaded::known(self, me, &mut cached),
                            &mut asks,
                        );
                    });
                }
                let labels = &settings.list_filters.labels;
                if !labels.is_empty() {
                    asks.labels = label_bar::show(ui, labels);
                }
            });
        ui.painter().hline(
            ui.max_rect().x_range(),
            ui.min_rect().bottom(),
            egui::Stroke::new(1.0, palette.border),
        );
        asks
    }

    /// The header's first row: the repository's star, the filters (unless they wrap)
    /// and, from the right edge, refresh, search and the refresh note.
    fn header_row(
        &self,
        ui: &mut egui::Ui,
        (settings, cached): (&mut AppSettings, &mut loaded::Cached<'_>),
        (title, me): (&str, Option<&UserIdentity>),
        layout: HeaderLayout,
        slot: Option<&CardFreshness>,
    ) -> HeaderAsks {
        let mut asks = HeaderAsks::default();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.set_min_height(HEADER_ROW);
            if let ListSource::Repository { connection_id, repository_key } = &self.source {
                let is_favorite = settings.favorites.contains(connection_id, repository_key);
                if star::toggle(ui, is_favorite, repository_key).clicked() {
                    asks.star = Some(HeaderStar::Repository);
                }
                ui.add_space(STAR_GAP);
            }
            if !layout.filters_wrap {
                filters::show(
                    ui,
                    &self.source,
                    &mut settings.list_filters,
                    layout.repository_width,
                    loaded::known(self, me, cached),
                    &mut asks,
                );
            }
            let overview = self.source.is_overview().then_some(OverviewTools {
                is_lane_shown: settings.favorites.is_lane_shown,
                is_grouped: settings.repository_sections.is_grouped,
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                header_tools(ui, layout, (title, slot), overview, &mut asks);
            });
        });
        asks
    }

    /// The cards of rows, and what their buttons asked for; returns the cards on screen.
    fn list(
        &mut self,
        ui: &mut egui::Ui,
        services: &mut Services,
        navigator: &mut Navigator,
        (scope, me): (PullRequestScope, Option<UserIdentity>),
        (pauses, moment): (&Pauses, &Moment),
    ) -> BTreeSet<String> {
        let filters = &services.settings.list_filters;
        let offer = match self.source {
            ListSource::Repository { .. } if filters.repository_state != StateFilter::All => {
                EmptyOffer::ShowAll
            }
            ListSource::Overview if narrows(filters) => EmptyOffer::ClearFilters,
            ListSource::Repository { .. } | ListSource::Overview => EmptyOffer::Nothing,
        };
        // Repository lists show one repository already; the overview's repository filter is not theirs.
        let repository = filters.repository.as_ref().filter(|_| self.source.is_overview());
        let person = PersonMatch::of(filters, me).filter(|_| !self.source.is_overview());
        let filter = RowFilter::new(repository, person, &filters.labels);
        let is_overview = self.source.is_overview();
        let hosts = list_rows::Hosts {
            collapsed: &services.settings.collapsed_connections,
            pauses,
            moment,
            favorites: &services.settings.favorites,
            lifts_favorites: is_overview && !services.settings.favorites.is_lane_shown,
            sections: Some(&services.settings.repository_sections)
                .filter(|sections| is_overview && sections.is_grouped),
            stats: &services.diff_stats,
            requests: &self.requests,
            statuses: &self.statuses,
            flights: &services.writes.flights,
            identities: &services.identities,
            labels: &filters.labels,
        };
        let lane = (is_overview && services.settings.favorites.is_lane_shown).then(|| {
            let (listed, hidden) = favorites::split(services, scope);
            FavoritesLane {
                queries: &self.favorites,
                repositories: listed.len(),
                hidden,
                is_collapsed: services.settings.favorites.is_collapsed,
            }
        });
        let mut visible = list_rows::Painted::default();
        let input = ListInput {
            queries: &self.queries,
            lane: lane.as_ref(),
            hosts: &hosts,
            filter: &filter,
            offer,
        };
        let action = list_rows::show(ui, &input, navigator, &mut visible);
        if let Some(action) = action {
            actions::apply(self, services, action);
        }
        // The page opens at the end of this frame over the row the lists hold.
        if let Some(key) = visible.opened.take() {
            visible.seen = Some(key);
        }
        if let Some(key) = visible.seen.take() {
            self.queries.seen(&key);
            queries::seen(self.favorites.cards_mut(), &key);
        }
        self.warming.rest(services, &visible.ahead, visible.rested);
        let painted = visible.ahead.iter().map(|ahead| &ahead.row);
        diff_stats::want(services, painted, |row| loaded::project_rows(self, row));
        statuses::want(&mut self.statuses, services, &visible.statuses);
        visible.cards
    }

    /// Loads who the user is where a row's menu asked, and logs every "Add me as reviewer" that
    /// worked as a write of the user's, which every card that lists the pull request shows at once.
    fn poll_requests(&mut self, services: &mut Services) {
        Identities::start_asked(services);
        let added = self.requests.poll(services);
        if added.is_empty() {
            return;
        }
        for (key, me) in added {
            writes::record(services, &key, Effect::ReviewerAdded(Added::Me), Some(me));
        }
        self.sync(services, Reader::Shown);
    }

    /// The rows the page's cards show, each pull request once: the Favorites card's first.
    #[cfg(any(test, feature = "test-support"))]
    pub fn rows_for_test(&self) -> Vec<review_core::PullRequestSummary> {
        let cards = self.favorites.cards().iter().chain(self.queries.cards());
        let mut rows: Vec<review_core::PullRequestSummary> = Vec::new();
        for row in cards.flat_map(|card| card.rows().into_iter().flatten()) {
            let is_known = rows.iter().any(|known| {
                known.repository_key == row.repository_key && known.number == row.number
            });
            if !is_known {
                rows.push(row.clone());
            }
        }
        rows
    }

    /// One frame of the page as if shown with every card on screen, without paint: the writes that
    /// landed are recorded, the cards are built as a warm builds them, every open card is leased,
    /// the frame ends (the lists tick) and the cards sync. True while a leased list still has
    /// something to do (`Lists::is_settled`).
    #[cfg(any(test, feature = "test-support"))]
    pub fn poll_for_test(&mut self, services: &mut Services) -> bool {
        writes::land(services);
        let (scope, state) = self.query(&services.settings.list_filters);
        self.queries.ensure(services, &self.source, scope, state, Asked::AsItAppears);
        if self.has_lane(services) {
            self.favorites.ensure(services, scope, state);
        }
        let mut on_screen: BTreeSet<String> =
            self.queries.cards().iter().map(|card| card.connection_id.clone()).collect();
        on_screen.insert(list_rows::FAVORITES_KEY.to_owned());
        self.lease(services, on_screen);
        let ctx = services.background.ctx();
        services.end_frame(&ctx);
        self.sync(services, Reader::Shown);
        let leased = self.queries.leasing().leased().chain(self.favorites.leasing().leased());
        let keys: Vec<cv_runtime::lists::ListKey> = leased.cloned().collect();
        !services.lists.is_settled(&keys)
    }

    /// A load of the leased cards that is not the owner's, as the schedule's loads are.
    #[cfg(any(test, feature = "test-support"))]
    pub fn relist_for_test(&self, services: &Services) {
        self.queries.leasing().relist_for_test(services);
        self.favorites.leasing().relist_for_test(services);
    }

    /// The rows on their way out of the cards after a write of the user's.
    #[cfg(any(test, feature = "test-support"))]
    pub fn leaving_for_test(&self) -> usize {
        let results = self.queries.cards().iter().chain(self.favorites.cards());
        results.map(|result| result.leaving().len()).sum()
    }

    /// The card of `connection_id` marks pull request `number` of `repository_key` as changed
    /// since the user last looked.
    #[cfg(any(test, feature = "test-support"))]
    pub fn is_changed_for_test(
        &self,
        connection_id: &str,
        repository_key: &str,
        number: u64,
    ) -> bool {
        self.queries.cards().iter().any(|card| {
            card.connection_id == connection_id && card.changes().is_changed(repository_key, number)
        })
    }
}

#[cfg(test)]
#[path = "page_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "header_tests.rs"]
mod header_tests;
