//! App-wide services the views share through [`Services`]: providers, git mirrors, checkouts,
//! coding agents, the user's writes, line counts and persistence.

#![forbid(unsafe_code)]

pub mod agent_names;
pub mod agents;
#[cfg(any(test, feature = "test-support"))]
mod agents_fake;
pub mod checkouts;
pub mod connection;
pub mod diff_stats;
pub mod linked;
pub mod lists;
pub mod memory_journal;
pub mod merge_policies;
pub mod mirrors;
pub mod self_review;
pub mod writes;

use std::sync::Arc;

use review_core::{Clock, Connection, Provider, WallTime};
use review_store::retention::{Retention, Schedule};
use review_store::{AppPaths, AppSettings, ConnectionStore};

use cv_media::image_clipboard::ImageClipboard;
use cv_media::images::ImageStore;
use cv_media::{mermaid, video};
use cv_runtime::background::Background;
use cv_runtime::cache::cold::ColdTier;
use cv_runtime::cache::page_cache::PageCache;
use cv_runtime::refresh::RefreshScheduler;
use cv_runtime::toasts::{ToastAction, Toasts};

use self::agents::AgentDirectory;
use self::checkouts::Checkouts;
use self::connection::providers::ProviderRegistry;
use self::connection::traffic::{self, ConnectionRate, RateLimited};
use self::diff_stats::DiffStats;
use self::linked::LinkedCache;
use self::lists::Lists;
pub use self::lists::SavedBy;
use self::merge_policies::MergePolicies;
use self::mirrors::MirrorRegistry;

pub struct Services {
    /// The pull request lists. Declared first, so it is dropped before `background`: its exit
    /// flush and its journal's last lines are written while the runtime its loads ran on still
    /// stands.
    pub lists: Lists,
    /// The connection store's revision the lists last took the connections at; `None` until the
    /// first frame (or `set_clock`) hands them over.
    lists_connections: Option<u64>,
    pub background: Background,
    pub paths: AppPaths,
    pub connections: ConnectionStore,
    pub settings: AppSettings,
    pub providers: ProviderRegistry,
    pub mirrors: Arc<MirrorRegistry>,
    /// Keeps the cache folder small: scheduled sweeps, Settings → Storage, removed connections.
    pub retention: Retention,
    pub toasts: Toasts,
    /// Every automatic refresh asks here; nothing fires while the window is inactive.
    pub refresh: RefreshScheduler,
    /// The time source of list code (`review_core::clock`): the wall-clock time an answer is
    /// stamped with, which survives a restart. The shipped app runs on [`review_core::SystemClock`]; tests run
    /// on `cv_testkit::clock::FrameClock` over the harness's input time, or on the clock they set
    /// (`Self::set_clock`, test builds only). The page cache holds the same clock.
    pub clock: Arc<dyn Clock>,
    /// Last answers of lists and pull request parts, shown at once on a revisit.
    pub cache: PageCache,
    /// The disk tier behind the memory caches: what is expensive to get again after a restart.
    pub cold: ColdTier,
    /// Title and state of linked pull requests, issues and work items, shared by all pages.
    pub linked: LinkedCache,
    /// Merge strategies each target branch allows, loaded where a merge is offered.
    pub merge_policies: MergePolicies,
    /// Fails a test whose services live past the watchdog limit instead of letting it hang.
    #[cfg(any(test, feature = "test-support"))]
    _watchdog: cv_testkit::Watchdog,
    /// Lines and files of listed pull requests, counted for the list rows' size column.
    pub diff_stats: DiffStats,
    /// Images embedded in descriptions, comments and rendered files, loaded as they scroll into view.
    pub images: Arc<ImageStore>,
    /// "Copy image": puts images on the clipboard off the UI thread and toasts the outcome.
    pub image_clipboard: ImageClipboard,
    /// The coding agent CLIs the pull request assistant drives, looked for once per app run.
    pub agents: AgentDirectory,
    /// The user's writes that succeeded, which every view of their pull request catches up with.
    pub writes: writes::Writes,
    /// Pull requests checked out locally, the checkouts that run and their upkeep.
    pub checkouts: Checkouts,
    /// The signed-in user of each connection, read again after a save of the connection or a
    /// failed read's wait (type doc).
    pub identities: self_review::Identities,
}

#[cfg(not(any(test, feature = "test-support")))]
fn clock_of(_ctx: &egui::Context, _paths: &AppPaths) -> Arc<dyn Clock> {
    Arc::new(review_core::SystemClock::new())
}

/// Walkthroughs move list time the way they move the frames (plan D16); the wall time starts at
/// a fixed date, or after the run before on the same folders, so its saved answers read as older.
#[cfg(any(test, feature = "test-support"))]
fn clock_of(ctx: &egui::Context, paths: &AppPaths) -> Arc<dyn Clock> {
    let start = cv_testkit::clock::APP_START;
    Arc::new(cv_testkit::clock::FrameClock::of_app(ctx.clone(), start, paths.config_dir()))
}

impl Services {
    pub fn new(
        ctx: egui::Context,
        paths: AppPaths,
        factory: impl Fn(Connection, reqwest::Client) -> Arc<dyn Provider> + Send + Sync + 'static,
    ) -> Self {
        let mut services = Self::with_providers(ctx, paths, ProviderRegistry::new(factory));
        // The lists know the stored connections before the first frame builds its cards.
        services.sync_list_connections();
        services
    }

    fn with_providers(ctx: egui::Context, paths: AppPaths, providers: ProviderRegistry) -> Self {
        #[cfg(any(test, feature = "test-support"))]
        let watchdog = cv_testkit::Watchdog::start();
        #[cfg(any(test, feature = "test-support"))]
        cv_testkit::assert_hermetic(&paths);
        let cold = ColdTier::new(&paths);
        let mut toasts = Toasts::default();
        let (connections, are_connections_read) = match ConnectionStore::open(&paths) {
            Ok(connections) => (connections, true),
            Err(error) => {
                let folder = ToastAction::open_folder(paths.config_dir());
                toasts.error(format!("Could not read saved connections: {error}"), folder);
                let recovered_file = paths.config_dir().join("connections.recovered.json");
                let recovered =
                    match ConnectionStore::load(recovered_file.clone(), paths.token_vault()) {
                        Ok(recovered) => recovered,
                        Err(error) => {
                            toasts.error(
                                format!("Could not read the recovered connections either: {error}"),
                                ToastAction::open_folder(paths.config_dir()),
                            );
                            ConnectionStore::empty(recovered_file, paths.token_vault())
                        }
                    };
                (recovered, false)
            }
        };
        let mut settings = load_settings(&paths, &mut toasts);
        // Without the saved connections every id would look removed: their favorites, merge
        // choices and filters stay for the start that reads the file again.
        if are_connections_read {
            settings.retain_connections(|id| connections.find(id).is_some());
        }
        let (checkouts, checkouts_error) = Checkouts::open(&paths);
        if let Some(message) = checkouts_error {
            toasts.error(message, ToastAction::open_folder(paths.config_dir()));
        }
        let mirrors = Arc::new(MirrorRegistry::new(paths.mirrors_dir()));
        let repaint = ctx.clone();
        let retention = Retention::start(
            paths.clone(),
            mirrors.clone(),
            Arc::new(move || repaint.request_repaint()),
            Schedule::APP,
        );
        let clock = clock_of(&ctx, &paths);
        let mut cache = PageCache::with_cold(cold.clone());
        cache.set_clock(clock.clone());
        let background = Background::new(ctx);
        let images = Arc::new(ImageStore::new(background.spawner()));
        let image_clipboard = ImageClipboard::new(background.spawner());
        Self {
            lists: Lists::new(&background, cold.clone(), clock.clone(), paths.list_journal_file()),
            lists_connections: None,
            background,
            images,
            image_clipboard,
            paths,
            connections,
            settings,
            providers,
            mirrors,
            retention,
            toasts,
            refresh: RefreshScheduler::default(),
            clock,
            cache,
            cold,
            linked: LinkedCache::default(),
            merge_policies: MergePolicies::default(),
            #[cfg(any(test, feature = "test-support"))]
            _watchdog: watchdog,
            diff_stats: DiffStats::default(),
            agents: AgentDirectory::default(),
            writes: writes::Writes::default(),
            checkouts,
            identities: self_review::Identities::default(),
        }
    }

    pub fn connection(&self, connection_id: &str) -> Option<&Connection> {
        self.connections.find(connection_id)
    }

    /// The provider for a stored connection, or `None` when it was removed meanwhile.
    pub fn provider(&mut self, connection_id: &str) -> Option<Arc<dyn Provider>> {
        let connection = self.connections.find(connection_id)?.clone();
        Some(self.providers.get(&connection))
    }

    /// After the stored connection `connection_id` changed, saved `by` the owner (a fixed token, a
    /// token of another account) or a renewal of its sign-in: its provider takes the new settings
    /// everywhere it is held, its user is read again when a view next asks (the user known so far
    /// answers until then, `self_review::Identities`), its lists are planned again (and loaded
    /// once more after the owner's save, [`Lists::connection_saved`]), and images and lists that
    /// failed for lack of access load once more when they are next seen.
    pub fn connection_saved(&mut self, connection_id: &str, by: SavedBy) {
        let Some(connection) = self.connections.find(connection_id).cloned() else {
            return;
        };
        self.providers.update(&connection);
        self.identities.saved(connection_id);
        self.images.retry_private(connection_id);
        self.lists.connection_saved(connection_id, by);
    }

    /// After the stored connection `connection_id` was removed: its provider and what is known of
    /// its user go.
    pub fn connection_removed(&mut self, connection_id: &str) {
        self.providers.remove(connection_id);
        self.identities.remove(connection_id);
    }

    /// The frame's bookkeeping after the pages drew: finished checkouts and their updates land
    /// (and open what they were asked to), the lists tick, and what nobody drew lately is let go.
    pub fn end_frame(&mut self, ctx: &egui::Context) {
        checkouts::poll(self);
        self.sync_list_connections();
        let presence = self.lists.presence(ctx);
        self.lists.tick(ctx, presence);
        self.release_unseen(ctx);
    }

    /// Hands the lists the stored connections when they changed since the lists took them.
    fn sync_list_connections(&mut self) {
        let revision = self.connections.revision();
        if self.lists_connections == Some(revision) {
            return;
        }
        self.lists_connections = Some(revision);
        let providers = &mut self.providers;
        let connections = self
            .connections
            .all()
            .iter()
            .map(|connection| (connection.clone(), providers.get(connection)))
            .collect();
        self.lists.set_connections(connections);
    }

    /// Lets go of the image and diagram textures and the video players nobody drew lately.
    fn release_unseen(&self, ctx: &egui::Context) {
        self.images.release_unseen(ctx.input(|input| input.time));
        mermaid::DiagramStore::release_unseen(ctx);
        video::player::Players::release_unseen(ctx);
    }

    /// egui's input time, for UI timing: the refresh scheduler and the page cache's ask and arrival
    /// times. It starts at zero with each run; an age that survives a restart reads
    /// [`Self::wall_now`].
    pub fn now(&self) -> f64 {
        self.background.ctx().input(|input| input.time)
    }

    /// Now on [`Self::clock`]'s wall clock. Reads egui's context under tests (`FrameClock`), so
    /// never call it inside a `ctx.input`, `ctx.memory` or `ctx.data` closure.
    pub fn wall_now(&self) -> WallTime {
        self.clock.wall()
    }

    /// Runs list code and the page cache on `clock` from now on, for tests that move time by hand
    /// (`cv_testkit::clock::ManualClock`). The lists start over on it, reading the saved units
    /// again: set it before anything is listed.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_clock(&mut self, clock: Arc<dyn Clock>) {
        self.cache.set_clock(clock.clone());
        let journal = self.paths.list_journal_file();
        self.lists = Lists::new(&self.background, self.cold.clone(), clock.clone(), journal);
        self.lists_connections = None;
        self.sync_list_connections();
        self.clock = clock;
    }

    pub fn save_settings(&mut self) {
        if let Err(error) = self.settings.save(&self.paths.settings_file()) {
            let folder = ToastAction::open_folder(self.paths.config_dir());
            self.toasts.error(format!("Could not save settings: {error}"), folder);
        }
    }

    /// Requests per minute (and totals per endpoint) for every stored connection that sent any.
    pub fn request_rates(&self) -> Vec<ConnectionRate> {
        traffic::request_rates(&self.connections)
    }

    /// Stored connections that are paused by a rate limit right now, soonest resume first.
    pub fn rate_limited(&self) -> Vec<RateLimited> {
        traffic::rate_limited(&self.connections)
    }
}

/// The saved settings, or the defaults when the file cannot be read. Then the file is moved aside
/// first, so the next save does not overwrite what the user set, and a toast says where it went.
fn load_settings(paths: &AppPaths, toasts: &mut Toasts) -> AppSettings {
    let file = paths.settings_file();
    let error = match AppSettings::load(&file) {
        Ok(settings) => return settings,
        Err(error) => error,
    };
    let kept = paths.config_dir().join("settings.unreadable.json");
    let text = match std::fs::rename(&file, &kept) {
        Ok(()) => format!(
            "Could not read the settings ({error}), so they start from the defaults. The old file \
             is kept as {}.",
            kept.display()
        ),
        Err(move_error) => format!(
            "Could not read the settings ({error}), so they start from the defaults. The old \
             file could not be kept aside ({move_error}): copy {} before changing a setting.",
            file.display()
        ),
    };
    toasts.error(text, ToastAction::open_folder(paths.config_dir()));
    AppSettings::default()
}

/// A user of the tests whose display name is the login.
#[cfg(test)]
fn person(id: &str, login: &str) -> review_core::UserIdentity {
    review_core::UserIdentity {
        id: id.into(),
        display_name: login.into(),
        login: Some(login.into()),
        avatar_url: None,
    }
}

#[cfg(test)]
mod tests {
    use review_store::AppSettings;

    use cv_testkit::ScratchDir;

    use super::Services;

    #[test]
    fn unreadable_settings_are_kept_aside_and_reported() {
        let dir = ScratchDir::new("services-unreadable-settings");
        let paths = dir.app_paths();
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        std::fs::write(paths.settings_file(), "{\"theme\": \"Dark\", ").unwrap();
        let mut services =
            Services::new(egui::Context::default(), paths.clone(), cv_providers::create_provider);
        let errors = services.toasts.error_texts();
        assert!(
            errors.iter().any(|text| text.starts_with("Could not read the settings")),
            "the reset is reported: {errors:?}"
        );
        services.save_settings();
        let kept = std::fs::read_to_string(paths.config_dir().join("settings.unreadable.json"));
        assert_eq!(kept.unwrap(), "{\"theme\": \"Dark\", ", "a save leaves the old file alone");
    }

    #[test]
    fn unreadable_connections_keep_the_per_connection_settings() {
        let dir = ScratchDir::new("services-unreadable-connections");
        let paths = dir.app_paths();
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        let mut settings = AppSettings::default();
        settings.collapsed_connections.insert("gh".to_owned());
        settings.save(&paths.settings_file()).unwrap();
        std::fs::write(paths.connections_file(), "not json").unwrap();
        let mut services =
            Services::new(egui::Context::default(), paths.clone(), cv_providers::create_provider);
        assert!(services.settings.collapsed_connections.contains("gh"), "kept in memory");
        services.save_settings();
        let saved = AppSettings::load(&paths.settings_file()).unwrap();
        assert!(saved.collapsed_connections.contains("gh"), "kept on disk");
    }

    #[test]
    fn an_unreadable_recovery_file_still_starts() {
        let dir = ScratchDir::new("services-unreadable-recovery");
        let paths = dir.app_paths();
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        let recovered = paths.config_dir().join("connections.recovered.json");
        std::fs::write(paths.connections_file(), "not json").unwrap();
        std::fs::write(&recovered, "not json").unwrap();
        let services =
            Services::new(egui::Context::default(), paths, cv_providers::create_provider);
        assert_eq!(services.connections.all(), []);
        let errors = services.toasts.error_texts();
        assert_eq!(errors.len(), 2, "both unreadable files are reported: {errors:?}");
        assert!(errors[1].starts_with("Could not read the recovered connections either"));
        assert_eq!(std::fs::read_to_string(&recovered).unwrap(), "not json", "left as it was");
    }
}
