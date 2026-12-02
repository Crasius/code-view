//! The pull request lists as a service ([`Lists`], `Services::lists`): the glue between the list
//! store and engine of `cv_runtime::lists`, the connections' providers, the disk and the journal.
//! Pages declare what they show (leases, recipes), read views and ask for refreshes here; they
//! never load a list themselves.
//!
//! - **The tick**: `Services::end_frame` ticks the engine once per frame with the window's
//!   [`Presence`]: visible or not (minimized, or covered where the system says so;
//!   `cv_base::platform::is_window_visible`), focused or not, and when the owner last gave input.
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
//!   it for a later answer; after the writes' settle window they are asked once more, and the write
//!   shows until one of them takes that answer.
//! - **Holds**: [`Lists::hold`] stops the loads of one connection (a token renewal runs) until
//!   [`Lists::release`]: the policy reads the hold (`ConnectionFacts::is_held`) and journals each
//!   held unit once. The leases stay, so its lists still show and keep what they hold, and the
//!   release loads only what is due. A renewed token keeps the connection's stamp (`fetch.rs`);
//!   [`Lists::connection_saved`] lets the units it refused before load once more.
//! - **Disk**: a background task reads the saved units at start. Until it lands a tick only looks
//!   for it: the engine decides nothing (a shown list would load before its saved answer is known)
//!   and nothing is saved (an early recipe would overwrite the saved one). What changed is saved
//!   after each tick that changed the store; the exit flushes within [`EXIT_FLUSH`] and journals a
//!   flush it had to skip.
//! - **Journal** (`journal.rs`): every load and every held load the owner may ask about, the last
//!   lines in memory and in a file.

mod fetch;
mod journal;
mod overlay;

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use cv_base::platform::is_window_visible;
use cv_runtime::background::{Background, Task, TaskPoll};
use cv_runtime::cache::cold::ColdTier;
use cv_runtime::lists::policy::KEPT;
use cv_runtime::lists::{
    Apply, ConnectionStamp, Engine, Lease, ListKey, ListStore, ListView, Parts, Presence, Reason,
    Restored, Schedule, Source, UnitKey, Want,
};
use cv_runtime::route::PullRequestKey;
use egui::Event;
use review_core::listing::{Listed, Window};
use review_core::{Clock, Connection, Provider, PullRequestSummary, WallTime};

use self::fetch::{Host, Hosts};
use self::journal::Journal;
use crate::writes::SETTLE_WINDOW;

/// How long the app's exit waits for the lists to reach the disk: our number. Past it the exit
/// goes on and the journal says how many units were not written.
pub const EXIT_FLUSH: Duration = Duration::from_millis(500);

/// The lists service (module doc).
pub struct Lists {
    store: ListStore,
    engine: Engine,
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
            seed: now.unix_millis().unsigned_abs(),
        });
        let saved = cold.clone();
        let restore = background.spawn(async move {
            tokio::task::spawn_blocking(move || cv_runtime::lists::restore(&saved, now)).await.ok()
        });
        Self {
            saved: store.changes(),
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

    /// The stamp lists of the stored connection `connection_id` carry now.
    pub fn stamp(&self, connection_id: &str) -> Option<ConnectionStamp> {
        self.hosts.stamp(connection_id)
    }

    /// The units `listed` plans for `key`, asked within `window` (`ListStore::set_recipe`).
    pub fn set_recipe(&self, key: &ListKey, listed: Listed, window: Option<Window>) {
        self.store.set_recipe(key, listed, window);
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

    /// The sign-in of connection `connection_id` was saved again (a new token, a renewal that
    /// landed): its units refused with 401 or 403 lose that failure and load once more, at the next
    /// tick when a lease reaches them, when their lease appears otherwise. The want is not the
    /// owner's: the list does not say it is checking. A unit whose fetch with the old token still
    /// runs loads once more after it as well, so a refusal it lands late does not stay. A new token
    /// keeps the stamp (`fetch.rs`), so nothing else of the lists notices.
    pub fn connection_saved(&self, connection_id: &str) {
        let Some(stamp) = self.hosts.stamp(connection_id) else {
            return;
        };
        // Collected before the store is asked: no load starts outside a tick on this thread.
        let flying: Vec<UnitKey> = self
            .store
            .facts()
            .into_iter()
            .map(|facts| facts.key)
            .filter(|key| key.connection == stamp && self.engine.is_in_flight(key))
            .collect();
        self.store.forget_refusals(&stamp, &flying, Want { by_user: false, class: KEPT });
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

    /// The earliest retry the engine planned among the units of the list of `key`: a failed list
    /// says when it tries again. A planned wait moves no view, so a page reads this every frame.
    pub fn next_try(&self, key: &ListKey) -> Option<WallTime> {
        self.waits(key, Reason::RetryAt)
    }

    /// Until when our quota guard holds a unit of the list of `key` (`Reason::Slowed`): the list
    /// says "slowed". Read every frame, as [`Self::next_try`].
    pub fn slowed_until(&self, key: &ListKey) -> Option<WallTime> {
        self.waits(key, Reason::Slowed)
    }

    /// The earliest wait for `reason` the engine planned among the units of the list of `key`.
    fn waits(&self, key: &ListKey, reason: Reason) -> Option<WallTime> {
        let units = self.store.units_of(key);
        let waits = units.iter().filter_map(|unit| self.engine.waiting(unit));
        waits.filter(|(_, why)| *why == reason).map(|(at, _)| at).min()
    }

    /// An own write that succeeded at `written`: `change` shows on the row of `key` in every list
    /// at once and asks the units that list it for a later answer; it shows until one of them takes
    /// an answer asked after the writes' settle window (`overlay.rs`).
    pub fn apply_write(&self, key: PullRequestKey, written: WallTime, change: Apply) {
        let overlay = overlay::of_write(key, change, written, SETTLE_WINDOW);
        self.store.overlay(overlay, overlay::AFTER_A_WRITE);
    }

    /// A row the pull request page read, asked for at `asked`: over a held row it changes only what
    /// a detail owns, and the units that list the row are saved again (`ListStore::learn_row`).
    /// Only the page the user has open calls this: a row learned here counts as seen
    /// ([`Self::is_from_page`]), so a read the user did not see (a warm-up ahead of a click) must
    /// not come through here.
    pub fn learn_detail(&self, key: &PullRequestKey, row: PullRequestSummary, asked: WallTime) {
        self.store.learn_row(key, row, asked);
    }

    /// The row of `key` the lists show is the one the pull request page read last: the user saw
    /// it there, so a list does not mark it changed. It holds because only the open page calls
    /// [`Self::learn_detail`]; the next listing's copy ends it.
    pub fn is_from_page(&self, key: &PullRequestKey) -> bool {
        self.store.observation(key).is_some_and(|seen| seen.source == Source::Detail)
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

    /// A load of a unit of the list of `key` runs now. A load that starts touches no view, so a
    /// page reads this every frame.
    pub fn is_loading(&self, key: &ListKey) -> bool {
        self.store.units_of(key).iter().any(|unit| self.engine.is_in_flight(unit))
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
        let units: Vec<_> = keys.iter().flat_map(|key| self.store.units_of(key)).collect();
        if units.iter().any(|unit| self.engine.is_in_flight(unit)) {
            return false;
        }
        self.store.facts().iter().filter(|facts| units.contains(&facts.key)).all(|facts| {
            facts.pending.is_none() && (facts.answered_at.is_some() || facts.error.is_some())
        })
    }

    /// Connection `connection_id` is held ([`Self::hold`]).
    #[cfg(any(test, feature = "test-support"))]
    pub fn is_held(&self, connection_id: &str) -> bool {
        self.hosts.is_held(connection_id)
    }

    /// The window as the schedule reads it: visible (`cv_base::platform::is_window_visible`) and
    /// focused, unknown counting as both, and the owner's last input, noted when a pass not read
    /// before has some. Reads the clock: never inside an egui closure.
    ///
    /// Each pass's events count once. A tick without a pass (`App::logic` of a minimized window,
    /// egui's `Context::run_logic`) sees the window state of the new input but the events and the
    /// time of the last pass [docs: egui 0.37 `run_logic`]; read again, a click on the minimize
    /// button would keep the owner present for as long as the window stays minimized. A pass is
    /// told by its input time, which moves at every pass and stays between them (the pass count
    /// does not: it moves at a pass's end, so a tick after pass N and pass N+1 read the same).
    pub fn presence(&mut self, ctx: &egui::Context) -> Presence {
        let (visible, focused, pass, has_input) = ctx.input(|input| {
            let viewport = input.viewport();
            let has_input = input.events.iter().any(is_owner_input);
            let pass = input.time.to_bits();
            (is_window_visible(viewport), viewport.focused.unwrap_or(true), pass, has_input)
        });
        if self.read_pass.replace(pass) != Some(pass) && has_input {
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
