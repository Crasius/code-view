//! The pull request lists as a service ([`Lists`], `Services::lists`): the glue between the list
//! store and engine of `cv_runtime::lists`, the connections' providers, the disk and the journal.
//! Pages declare what they show (leases, recipes), read views and ask for refreshes here; they
//! never load a list themselves.
//!
//! - **The tick**: `Services::end_frame` ticks the engine once per frame with the window's
//!   [`Presence`]: visible or not (minimized, or covered where the system says so;
//!   `cv_base::platform::is_window_visible`), focused or not, and when the owner last gave input;
//!   a window that becomes visible or focused again counts as input ([`Lists::presence`]).
//!   While nothing is leased and nothing changed, a tick starts no task and sends nothing; every
//!   load is an ordinary background task (`Background::running`). The engine asks egui for a frame
//!   at the next due time; a minimized window gets it too, as `App::logic` (the app's `logic`).
//! - **Leases live for a frame**: a page sets each of its lease sets ([`Lists::set_leases`]) every
//!   frame, its shown cards while it is shown and its kept lists whether it is shown or not; the
//!   tick ends every set its holder did not set since the last tick, also while the saved units are
//!   still being read.
//! - **Connections** (`fetch.rs`): units load through `Provider::load_units` of their connection,
//!   inside the provider's request accounting. A connection that is gone fails its units.
//! - **Writes** (`overlay.rs`): an own write shows on its row at once and asks the units that list
//!   it for a later answer; at the end of the writes' settle window they are asked once more, and
//!   the write shows until an answer that can show what it wrote ends it, no unit lists the row any
//!   more, or its bound passed (`cv_runtime::lists`, `rows/overlays.rs`).
//! - **Holds**: [`Lists::hold`] stops the loads of one connection (a token renewal runs) until
//!   [`Lists::release`]: the policy reads the hold (`ConnectionFacts::is_held`) and journals each
//!   held unit once. The leases stay, so its lists still show and keep what they hold, and the
//!   release loads only what is due. A renewed token keeps the connection's stamp (`fetch.rs`);
//!   [`Lists::connection_saved`] lets the units it refused before load once more and plans the
//!   connection's lists again; after the owner's save every unit of it loads once more.
//! - **Disk**: a background task reads the saved units at start. Until it lands a tick only looks
//!   for it: the engine decides nothing (a shown list would load before its saved answer is known)
//!   and nothing is saved (an early recipe would overwrite the saved one). What changed is saved
//!   after each tick that changed the store; the exit flushes within [`EXIT_FLUSH`] and journals a
//!   flush it had to skip.
//! - **Journal** (`journal.rs`): every load and every held load the owner may ask about, the last
//!   lines in memory and in a file.
//! - **Row statuses** (`status.rs`): a row's checks and votes are one state for every list, held by
//!   the store beside the row. One request per row at a time across pages, and its own task writes
//!   the answer, so it reaches every list whatever became of the page that asked. A status answer
//!   moves the statuses' own count ([`Lists::marks`]), not [`Lists::changes`]: it rebuilds no view
//!   and saves nothing.

mod fetch;
mod journal;
mod overlay;
mod status;

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use cv_base::platform::is_window_visible;
use cv_runtime::background::{Background, Task, TaskPoll};
use cv_runtime::cache::cold::ColdTier;
use cv_runtime::lists::policy::KEPT;
use cv_runtime::lists::{
    Apply, ConnectionStamp, DetailBy, Engine, HeldStatus, Lease, ListKey, ListStore, ListView,
    Marks, Parts, Presence, Reason, Restored, Schedule, Source, UnitKey, Unplanned, Want,
    WrittenPart,
};
use cv_runtime::route::PullRequestKey;
use egui::Event;
use review_core::listing::{Listed, ReviewedBy};
use review_core::{Clock, Connection, Provider, PullRequestSummary, WallTime};

use self::fetch::{Host, Hosts};
use self::journal::Journal;
pub use self::status::{Asking, Begun, Flight, StatusFeed};
use crate::writes::SETTLE_WINDOW;

/// How long the app's exit waits for the lists to reach the disk: our number. Past it the exit
/// goes on and the journal says how many units were not written.
pub const EXIT_FLUSH: Duration = Duration::from_millis(500);

/// The seed of the interval and retry jitter (`Parts::seed`): the wall clock at start, so each run
/// draws its own spread.
#[cfg(not(any(test, feature = "test-support")))]
fn seed(now: WallTime) -> u64 {
    now.unix_millis().unsigned_abs()
}

/// Test builds run on a test clock (`Services::new` picks it by the same features) and draw from a
/// fixed seed, so every run of a walkthrough has the same interval jitter per connection id (ours).
#[cfg(any(test, feature = "test-support"))]
fn seed(_now: WallTime) -> u64 {
    5
}

/// The lists service (module doc).
pub struct Lists {
    store: ListStore,
    engine: Engine,
    /// The row status requests of every page.
    status_feed: StatusFeed,
    hosts: Arc<Hosts>,
    clock: Arc<dyn Clock>,
    cold: ColdTier,
    journal: Journal,
    /// The saved units, read by a background task at start; adopted by the tick it lands at.
    restore: Option<Task<Option<Restored>>>,
    /// The store's change count at the last save.
    saved: u64,
    /// The holders whose lease sets the last tick kept.
    holders: HashSet<String>,
    /// The holders that set their lease set since the last tick.
    renewed: HashSet<String>,
    /// How long the exit waits for the disk: [`EXIT_FLUSH`]; tests shorten it.
    exit_flush: Duration,
    /// Moves whenever the connections dropped lists ([`Self::epoch`]).
    epoch: u64,
    /// The monotonic time of the owner's last input: the away steps count from it.
    last_input: Duration,
    /// The pass whose events [`Self::presence`] read last, by its input time ([`Self::presence`]).
    read_pass: Option<u64>,
    /// The window's last known visibility and focus, `None` before the system named one.
    window: (Option<bool>, Option<bool>),
    /// The repository pages' "Reviewed by" person as last followed ([`Self::follow_reviewed_by`]).
    reviewed_by: Option<ReviewedBy>,
    /// Counts the reads of a list's units (`Self::units_reads`).
    #[cfg(any(test, feature = "test-support"))]
    units_reads: std::sync::atomic::AtomicU64,
    /// Counts the lookups of a connection's stamp (`Self::stamp_lookups`).
    #[cfg(any(test, feature = "test-support"))]
    stamp_lookups: std::sync::atomic::AtomicU64,
    /// Counts the reads of row statuses (`Self::status_reads`).
    #[cfg(any(test, feature = "test-support"))]
    status_reads: std::sync::atomic::AtomicU64,
}

/// Who saved a connection ([`Lists::connection_saved`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SavedBy {
    /// The owner, in the connection wizard: a fixed token, or one of another account.
    Owner,
    /// A renewal of the sign-in (the Azure CLI's): the same account, as far as the app can tell.
    Renewal,
}

/// What the loads of one list do now ([`Lists::activity`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Activity {
    /// A load of one of its units runs.
    pub is_loading: bool,
    /// The earliest retry the engine planned among its units: a failed list says when it tries
    /// again.
    pub next_try: Option<WallTime>,
    /// Until when our quota guard holds one of its units (`Reason::Slowed`): the list says
    /// "slowed".
    pub slowed: Option<WallTime>,
}

impl Lists {
    /// The service on `clock`, saving to `cold`, journalling to `journal_file`; starts reading the
    /// saved units in the background.
    pub fn new(
        background: &Background,
        cold: ColdTier,
        clock: Arc<dyn Clock>,
        journal_file: PathBuf,
    ) -> Self {
        let store = ListStore::new(clock.clone());
        let hosts = Arc::new(Hosts::default());
        let (now, last_input) = (clock.wall(), clock.mono());
        let engine = Engine::new(Parts {
            store: store.clone(),
            fetcher: hosts.clone(),
            gates: hosts.clone(),
            spawner: background.spawner(),
            clock: clock.clone(),
            schedule: Schedule::unseen(),
            seed: seed(now),
        });
        let saved = cold.clone();
        let restore = background.spawn(async move {
            tokio::task::spawn_blocking(move || cv_runtime::lists::restore(&saved, now)).await.ok()
        });
        Self {
            saved: store.changes(),
            status_feed: StatusFeed::new(store.clone()),
            store,
            engine,
            hosts,
            clock,
            cold,
            journal: Journal::new(journal_file),
            restore: Some(restore),
            holders: HashSet::new(),
            renewed: HashSet::new(),
            exit_flush: EXIT_FLUSH,
            epoch: 0,
            last_input,
            read_pass: None,
            window: (None, None),
            reviewed_by: None,
            #[cfg(any(test, feature = "test-support"))]
            units_reads: std::sync::atomic::AtomicU64::new(0),
            #[cfg(any(test, feature = "test-support"))]
            stamp_lookups: std::sync::atomic::AtomicU64::new(0),
            #[cfg(any(test, feature = "test-support"))]
            status_reads: std::sync::atomic::AtomicU64::new(0),
        }
    }

    /// The stored connections with their providers; lists of a connection that left or changed
    /// leave the store.
    pub fn set_connections(&mut self, connections: Vec<(Connection, Arc<dyn Provider>)>) {
        let hosts = connections
            .into_iter()
            .map(|(connection, provider)| Host::new(&connection, provider))
            .collect();
        self.hosts.set(hosts);
        if self.store.set_connections(&self.hosts.stamps()) {
            self.epoch += 1;
        }
    }

    /// A count that moves whenever [`Self::set_connections`] dropped lists. A page keeps it in the
    /// keys of its cards: a connection saved twice while the page was hidden can come back to the
    /// stamp it had, and the dropped lists need their recipes again.
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// The stamp lists of the stored connection `connection_id` carry now; counted for the tests
    /// (`Self::stamp_lookups`).
    pub fn stamp(&self, connection_id: &str) -> Option<ConnectionStamp> {
        #[cfg(any(test, feature = "test-support"))]
        self.stamp_lookups.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.hosts.stamp(connection_id)
    }

    /// How often a connection's stamp was looked up through this service: a page's kept lists
    /// look up each connection once per frame.
    #[cfg(any(test, feature = "test-support"))]
    pub fn stamp_lookups(&self) -> u64 {
        self.stamp_lookups.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// The units `listed` plans for `key` (`ListStore::set_recipe`).
    pub fn set_recipe(&self, key: &ListKey, listed: Listed) {
        self.store.set_recipe(key, listed);
    }

    /// The plans of one frame, asked of the providers at the change count `asked`, under one lock
    /// with one prune (`ListStore::set_recipes`).
    pub fn set_recipes(&self, plans: Vec<(ListKey, Listed)>, asked: u64) {
        self.store.set_recipes(plans, asked);
    }

    /// Of `keys`, the lists a page plans now, with the change count, under one lock
    /// (`ListStore::unplanned`).
    pub fn unplanned<'a>(&self, keys: impl IntoIterator<Item = &'a ListKey>) -> Unplanned {
        self.store.unplanned(keys)
    }

    /// The change count when the list of `key` is planned now (`ListStore::plan_mark`).
    pub fn plan_mark(&self, key: &ListKey) -> Option<u64> {
        self.store.plan_mark(key)
    }

    /// The list of `key` has a recipe from a final plan of this run (`ListStore::has_final_recipe`).
    #[cfg(any(test, feature = "test-support"))]
    pub fn has_final_recipe(&self, key: &ListKey) -> bool {
        self.store.has_final_recipe(key)
    }

    /// Replaces `holder`'s whole lease set for this frame: a holder that does not set it again
    /// before the next tick loses it there (module doc). An unchanged set costs nothing.
    pub fn set_leases(&mut self, holder: &str, leases: Vec<Lease>) {
        self.store.set_leases(holder, leases);
        self.renewed.insert(holder.to_owned());
    }

    /// Stops the loads of connection `connection_id` until [`Self::release`]; loads in flight end,
    /// its lists keep what they hold.
    pub fn hold(&mut self, connection_id: &str) {
        if self.hosts.set_held(connection_id, true) {
            self.engine.decide_again();
        }
    }

    /// Lets the loads of connection `connection_id` go on: what is due loads at the next tick.
    pub fn release(&mut self, connection_id: &str) {
        if self.hosts.set_held(connection_id, false) {
            self.engine.decide_again();
        }
    }

    /// The sign-in of connection `connection_id` was saved again `by` the owner (a new token) or a
    /// renewal that landed: its units refused with 401 or 403 lose that failure and load once
    /// more, at the next tick when a lease reaches them, when their lease appears otherwise. The
    /// want is not the owner's: the list does not say it is checking. A unit whose fetch with the
    /// old token still runs loads once more after it as well, so a refusal it lands late does not
    /// stay. A new token keeps the stamp (`fetch.rs`), but it can belong to another account: every
    /// list of the connection is planned once more with the new client (`ListStore::replan`). On
    /// GitHub its waiting plan awaits the `login` unit beside the held recipe, whose rows stay, and
    /// the final plan replaces keep and recipe where the account differs. A `login` unit another
    /// list of the connection still awaits, with a fresh answer of the old account, is asked for a
    /// load with the same want, so the new client's answer comes and the lists are planned again.
    ///
    /// The owner's save also asks every unit of the connection for one load with the same want:
    /// after a token of another account every list follows at once, whatever its role and host,
    /// and a list kept by the login does not hold the old account's answer under the new one. A
    /// renewal asks no unit for a load beyond those above (a refused unit, one whose fetch flies,
    /// an awaited `login`): a unit with a current answer is not loaded again and its rows stay.
    /// Its limit: an account switched outside the app behind a renewal (the Azure CLI signed in
    /// as someone else) reaches each list at its next load.
    pub fn connection_saved(&self, connection_id: &str, by: SavedBy) {
        let Some(stamp) = self.hosts.stamp(connection_id) else {
            return;
        };
        // Collected before the store is asked: no load starts outside a tick on this thread.
        let units: Vec<UnitKey> = self
            .store
            .facts()
            .into_iter()
            .map(|facts| facts.key)
            .filter(|key| key.connection == stamp)
            .collect();
        let flying: Vec<UnitKey> =
            units.iter().filter(|key| self.engine.is_in_flight(key)).cloned().collect();
        let want = Want { by_user: false, class: KEPT };
        self.store.forget_refusals(&stamp, &flying, want);
        self.store.replan(&stamp, want);
        if by == SavedBy::Owner {
            self.store.want_units(&units, want, self.clock.wall());
        }
    }

    /// The repository pages' "Reviewed by" person in force, once per frame before their lists are
    /// planned: a change from the one followed before plans every repository page's list again
    /// (`ListStore::replan_repository_pages`), since a provider plans that person's search beside
    /// the repository's listing (`ListAsk::reviewed_by`). A plan equal to the held one moves
    /// nothing, so a start with a person (the first call) costs one plan per repository page's
    /// list and no request.
    pub fn follow_reviewed_by(&mut self, reviewed_by: Option<ReviewedBy>) {
        if self.reviewed_by != reviewed_by {
            self.reviewed_by = reviewed_by;
            self.store.replan_repository_pages();
        }
    }

    /// What the list of `key` shows now; `None` before its recipe is set.
    pub fn view(&self, key: &ListKey) -> Option<Arc<ListView>> {
        self.store.view(key)
    }

    /// What the list of `key` shows now, for a page kept while another one shows: reading it does
    /// not count as showing the list (`ListStore::view_kept`).
    pub fn view_kept(&self, key: &ListKey) -> Option<Arc<ListView>> {
        self.store.view_kept(key)
    }

    /// The row of `key` as lists show it.
    pub fn row(&self, key: &PullRequestKey) -> Option<Arc<PullRequestSummary>> {
        self.store.row(key)
    }

    /// A count that moves with every change of the lists' store: what was read from it needs
    /// reading again only when it moved.
    pub fn changes(&self) -> u64 {
        self.store.changes()
    }

    /// The units saved and not yet written (`ListStore::unwritten`).
    #[cfg(any(test, feature = "test-support"))]
    pub fn unwritten(&self) -> usize {
        self.store.unwritten()
    }

    /// The content mark of the entry of `key`, which moves with its saved form alone
    /// (`ListStore::entry_content`).
    #[cfg(any(test, feature = "test-support"))]
    pub fn entry_content(&self, key: &ListKey) -> Option<u64> {
        self.store.entry_content(key)
    }

    /// The change count and the row statuses' count (module doc): a list's read of its statuses
    /// is due only when either moved.
    pub fn marks(&self) -> Marks {
        self.store.marks()
    }

    /// The statuses of the rows `keys`, in their order, with the marks they were read at; counted
    /// for the tests (`Self::status_reads`).
    pub fn statuses(&self, keys: &[PullRequestKey]) -> (Marks, Vec<Option<HeldStatus>>) {
        #[cfg(any(test, feature = "test-support"))]
        self.status_reads.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.store.statuses(keys)
    }

    /// How often a list read row statuses: a card reads them when the marks moved, never per
    /// frame.
    #[cfg(any(test, feature = "test-support"))]
    pub fn status_reads(&self) -> u64 {
        self.status_reads.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// The row status requests of every page (`status.rs`).
    pub fn status_feed(&self) -> &StatusFeed {
        &self.status_feed
    }

    /// Up to `limit` rows, one per pull request, that match `text` by title, author, repository,
    /// label or number, the typed number first (`ListStore::search`).
    pub fn search(
        &self,
        text: &str,
        limit: usize,
    ) -> Vec<(PullRequestKey, Arc<PullRequestSummary>)> {
        self.store.search(text, limit)
    }

    /// Asks for a load of every unit of the lists `keys` name: `Want::by_user` for the owner's
    /// refresh and retry.
    pub fn refresh(&self, keys: &[ListKey], want: Want) {
        self.store.want(keys, want, self.clock.wall());
    }

    /// Asks for a load of `units` alone: the owner's retry of one source of a list.
    pub fn refresh_units(&self, units: &[UnitKey], want: Want) {
        self.store.want_units(units, want, self.clock.wall());
    }

    /// Every unit of the list of `key` had a load sent at or after `since` land, answered or
    /// failed: an owner's refresh asked at `since` is served.
    pub fn is_served(&self, key: &ListKey, since: WallTime) -> bool {
        self.store.is_served(key, since)
    }

    /// A unit of the list of `key` waits for a load the owner asked for. False once it was served,
    /// or once no lease reached it any more (`ListStore::set_leases`).
    pub fn is_checking(&self, key: &ListKey) -> bool {
        self.store.is_checking(key)
    }

    /// What the loads of the list of `key` do now, from one read of its units: a load that starts
    /// and a planned wait move no view, so a card reads this once every frame.
    pub fn activity(&self, key: &ListKey) -> Activity {
        let units = self.units_of(key);
        let mut activity =
            Activity { is_loading: self.engine.is_any_in_flight(&units), ..Activity::default() };
        for (at, reason) in units.iter().filter_map(|unit| self.engine.waiting(unit)) {
            let earliest = match reason {
                Reason::RetryAt => &mut activity.next_try,
                Reason::Slowed => &mut activity.slowed,
                _ => continue,
            };
            *earliest = Some(earliest.map_or(at, |known| known.min(at)));
        }
        activity
    }

    /// The units of the list of `key`, shared until they change (`ListStore::units_of`); counted
    /// for the tests (`Self::units_reads`).
    fn units_of(&self, key: &ListKey) -> Arc<[UnitKey]> {
        #[cfg(any(test, feature = "test-support"))]
        self.units_reads.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.store.units_of(key)
    }

    /// How often the units of a list were read through this service: a card's frame reads them
    /// once.
    #[cfg(any(test, feature = "test-support"))]
    pub fn units_reads(&self) -> u64 {
        self.units_reads.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// An own write of `part` of the row of `key` that succeeded at `written`: `change` shows on
    /// the row in every list at once and asks the units that list it for a later answer; past the
    /// writes' settle window it shows until an answer that can carry `part` ends it (`overlay.rs`).
    pub fn apply_write(
        &self,
        key: PullRequestKey,
        written: WallTime,
        part: WrittenPart,
        change: Apply,
    ) {
        let overlay = overlay::of_write(key, change, part, written, SETTLE_WINDOW);
        self.store.overlay(overlay, overlay::AFTER_A_WRITE);
    }

    /// The row of a detail `by` read (`cv_runtime::lists::detail_row`), asked for at `asked`: over
    /// a held row it changes only what a detail owns (`ListStore::learn_row`, which also says when
    /// the units that list the row are saved again and when the change count moves). Every
    /// detail that lands is fed, by its four readers: the open pull request page as
    /// [`DetailBy::Page`], and as [`DetailBy::ReadAhead`] the list's read-ahead, a line count
    /// (`diff_stats::poll`) and a browser link's access check (`links::link_access` in `cv-shell`):
    /// only the page's counts as seen ([`Self::is_from_page`]). A page that opens over a fresh
    /// detail of the others asks none and calls [`Self::seen_on_page`].
    pub fn learn_detail(
        &self,
        key: &PullRequestKey,
        row: PullRequestSummary,
        by: DetailBy,
        asked: WallTime,
    ) {
        self.store.learn_row(key, row, by, asked);
    }

    /// Who read the copy of `key` the lists hold, when its last copy is a detail; `None` when a
    /// listing or a unit file brought it.
    pub fn detail_reader(&self, key: &PullRequestKey) -> Option<DetailBy> {
        match self.store.observation(key)?.source {
            Source::Detail(by) => Some(by),
            Source::Listing(_) | Source::Saved => None,
        }
    }

    /// The row of `key` the lists show is the one the pull request page read last: the user saw
    /// it there, so a list does not mark it changed. A read-ahead's detail counts once the page
    /// opened over it ([`Self::seen_on_page`]); the next listing's copy ends it.
    pub fn is_from_page(&self, key: &PullRequestKey) -> bool {
        self.detail_reader(key) == Some(DetailBy::Page)
    }

    /// The pull request page of `key` opened over the read-ahead's fresh detail and asked none of
    /// its own: the lists' copy, when that detail is it, counts as the page's from now on, so a
    /// mark on the row goes as after a read of the page's own (`ListStore::seen_on_page`). Left, by
    /// our own choice: a listing that took the row over since the read-ahead (one that answered
    /// inside the page cache's freshness window) ends it, and the mark stays on Back although the
    /// page showed the change.
    pub fn seen_on_page(&self, key: &PullRequestKey) {
        self.store.seen_on_page(key);
    }

    /// The owner reloaded by hand: every row takes the host's word.
    pub fn retire_overlays(&self) {
        self.store.retire_overlays();
    }

    /// The journal's last lines in memory, oldest first.
    pub fn journal(&self) -> impl Iterator<Item = &str> + '_ {
        self.journal.lines()
    }

    /// No list load in flight.
    pub fn quiet(&self) -> bool {
        self.engine.quiet()
    }

    /// A load of a unit of the list of `key` runs now ([`Self::activity`] for a card).
    pub fn is_loading(&self, key: &ListKey) -> bool {
        self.engine.is_any_in_flight(&self.units_of(key))
    }

    /// The lists `keys` have nothing left to do: the saved units are in, each list has its recipe,
    /// and no unit of theirs flies, waits for a want, or has neither an answer nor an error. What a
    /// page's test waits for; `quiet` is true before the restore and before a wanted load started.
    #[cfg(any(test, feature = "test-support"))]
    pub fn is_settled(&self, keys: &[ListKey]) -> bool {
        // A list without a recipe has no units yet: nothing over nothing is not settled.
        if self.restore.is_some() || keys.iter().any(|key| self.store.version(key) == 0) {
            return false;
        }
        let units: Vec<_> = keys.iter().flat_map(|key| self.store.units_of(key).to_vec()).collect();
        if units.iter().any(|unit| self.engine.is_in_flight(unit)) {
            return false;
        }
        self.store.facts().iter().filter(|facts| units.contains(&facts.key)).all(|facts| {
            facts.pending.is_none() && (facts.answered_at.is_some() || facts.error.is_some())
        })
    }

    /// The rank the store's facts give each unit of the list of `key`, as the policy reads it: a
    /// unit a lease names counts as `Named` while that lease holds (`ListStore::facts`).
    #[cfg(any(test, feature = "test-support"))]
    pub fn ranks_for_test(&self, key: &ListKey) -> Vec<review_core::listing::Rank> {
        let units = self.store.units_of(key);
        let facts = self.store.facts();
        let rank =
            |unit| facts.iter().find(|facts| &facts.key == unit).map(|facts| facts.unit.rank);
        units.iter().filter_map(rank).collect()
    }

    /// Connection `connection_id` is held ([`Self::hold`]).
    #[cfg(any(test, feature = "test-support"))]
    pub fn is_held(&self, connection_id: &str) -> bool {
        self.hosts.is_held(connection_id)
    }

    /// The window as the schedule reads it: visible (`cv_base::platform::is_window_visible`) and
    /// focused, unknown counting as both, and the owner's last input, noted when a pass not read
    /// before has some, or when the window became visible or focused again. Reads the clock: never
    /// inside an egui closure.
    ///
    /// A return counts from a known `false` to a known `true` only: the first reading only records
    /// the state, and a pass that names none (egui's viewport info is unknown) keeps the last known
    /// one, so neither counts as the owner's return.
    ///
    /// Each pass's events count once. A tick without a pass (`App::logic` of a minimized window,
    /// egui's `Context::run_logic`) sees the window state of the new input but the events and the
    /// time of the last pass (source: egui 0.37 `run_logic`); read again, a click on the minimize
    /// button would keep the owner present for as long as the window stays minimized. A pass is
    /// told by its input time, which moves at every pass and stays between them (the pass count
    /// does not: it moves at a pass's end, so a tick after pass N and pass N+1 read the same).
    pub fn presence(&mut self, ctx: &egui::Context) -> Presence {
        let (visible, focused, known, pass, has_input) = ctx.input(|input| {
            let viewport = input.viewport();
            let has_input = input.events.iter().any(is_owner_input);
            let pass = input.time.to_bits();
            let known = (known_visibility(viewport), viewport.focused);
            (is_window_visible(viewport), viewport.focused.unwrap_or(true), known, pass, has_input)
        });
        let is_new_pass = self.read_pass.replace(pass) != Some(pass);
        let has_returned =
            has_come_back(&mut self.window.0, known.0) | has_come_back(&mut self.window.1, known.1);
        if (is_new_pass && has_input) || has_returned {
            self.last_input = self.clock.mono();
        }
        Presence { visible, focused, last_input: self.last_input }
    }

    /// Once per frame: takes in the saved units once they are read, starts what is due, saves
    /// what changed and journals what the engine reports. Until the saved units are in, it only
    /// looks for them (module doc).
    pub fn tick(&mut self, ctx: &egui::Context, presence: Presence) {
        self.end_unrenewed_leases();
        if !self.adopt_restored() {
            return;
        }
        let lines = self.engine.tick(presence, ctx).journal;
        let changes = self.store.changes();
        if changes != self.saved {
            self.saved = changes;
            self.store.save(&self.cold);
        }
        let texts = lines
            .iter()
            .map(|line| {
                let name = self.hosts.name(&line.connection);
                journal::text(line, name.as_deref().unwrap_or(&line.connection))
            })
            .collect();
        self.journal.write(texts);
    }

    /// Ends the lease set of every holder that did not set it since the last tick.
    fn end_unrenewed_leases(&mut self) {
        let renewed = std::mem::take(&mut self.renewed);
        for holder in self.holders.difference(&renewed) {
            self.store.set_leases(holder, Vec::new());
        }
        self.holders = renewed;
    }

    /// Takes in the saved units once they are read; false while the read is still running.
    fn adopt_restored(&mut self) -> bool {
        let Some(task) = &mut self.restore else {
            return true;
        };
        match task.poll() {
            TaskPoll::Pending => return false,
            TaskPoll::Done(Some(restored)) => self.store.adopt(restored),
            // The read failed: the lists load from the hosts.
            TaskPoll::Done(None) | TaskPoll::Lost => {}
        }
        self.restore = None;
        true
    }
}

/// Input from the owner's hands; window and clipboard notices are not.
fn is_owner_input(event: &Event) -> bool {
    matches!(
        event,
        Event::PointerMoved(_)
            | Event::PointerButton { .. }
            | Event::MouseWheel { .. }
            | Event::Key { .. }
            | Event::Text(_)
            | Event::Touch { .. }
            | Event::Zoom(_)
            | Event::Paste(_)
    )
}

impl Drop for Lists {
    /// The app exits: what changed goes to the disk tier, which gets [`EXIT_FLUSH`] to write it.
    /// Before the saved units were read nothing loaded, and a save would only overwrite them.
    fn drop(&mut self) {
        if self.restore.is_some() {
            return;
        }
        self.store.save(&self.cold);
        if self.cold.flush_within(self.exit_flush) {
            return;
        }
        let line = journal::skipped_flush(self.clock.wall(), self.store.unwritten());
        self.journal.write(vec![line]);
    }
}

#[cfg(test)]
mod tests;

/// The window's visibility as far as egui knows it, read as `is_window_visible` reads it: hidden
/// when minimized or occluded, visible when known not minimized (an unknown `occluded` counts as not
/// covered: Windows and Wayland never send it, `cv_base::platform::is_window_visible`), else
/// unknown. egui's own `ViewportInfo::visible` needs both known, so it never says visible there.
fn known_visibility(viewport: &egui::ViewportInfo) -> Option<bool> {
    if viewport.minimized == Some(true) || viewport.occluded == Some(true) {
        Some(false)
    } else if viewport.minimized == Some(false) {
        Some(true)
    } else {
        None
    }
}

/// Takes `reading` into the `last` known state: whether it went from a known `false` to `true`. An
/// unknown reading keeps the last known state.
fn has_come_back(last: &mut Option<bool>, reading: Option<bool>) -> bool {
    let Some(now) = reading else {
        return false;
    };
    last.replace(now) == Some(false) && now
}
