//! The pull request lists as a service ([`Lists`], `Services::lists`): the glue between the list
//! store and engine of `cv_runtime::lists`, the connections' providers, the disk and the journal.
//! Pages declare what they show (leases, recipes), read views and ask for refreshes here; they
//! never load a list themselves.
//!
//! - **The tick**: `Services::end_frame` ticks the engine once per frame with the window's
//!   [`Presence`]. While nothing is leased and nothing changed, a tick starts no task and sends
//!   nothing; every load is an ordinary background task (`Background::running`).
//! - **Connections** (`fetch.rs`): units load through `Provider::load_units` of their connection,
//!   inside the provider's request accounting. A connection that is gone fails its units.
//! - **Writes** (`overlay.rs`): an own write shows on its row at once and asks the units that list
//!   it for a later answer; it expires after the writes' settle window.
//! - **Holds**: [`Lists::hold`] stops the loads of one connection (a token renewal runs) by keeping
//!   its leases from the store until [`Lists::release`]; its lists still show what they hold.
//! - **Disk**: a background task reads the saved units at start (until it lands every view shows
//!   its units loading); what changed is saved after each tick that changed the store; the exit
//!   flushes within [`EXIT_FLUSH`] and journals a flush it had to skip.
//! - **Journal** (`journal.rs`): every load and every held load the owner may ask about, the last
//!   lines in memory and in a file.

mod fetch;
mod journal;
mod overlay;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use cv_runtime::background::{Background, Task, TaskPoll};
use cv_runtime::cache::cold::ColdTier;
use cv_runtime::lists::{
    Apply, ConnectionStamp, Engine, Lease, ListKey, ListStore, ListView, Parts, Presence, Restored,
    Schedule, Want,
};
use cv_runtime::route::PullRequestKey;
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
    /// Every holder's whole lease set as it set it; the store holds them without the held
    /// connections' leases.
    leases: HashMap<String, Vec<Lease>>,
    /// Connection ids whose loads stop until released.
    held: HashSet<String>,
    /// The store's change count at the last save.
    saved: u64,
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
        let now = clock.wall();
        let engine = Engine::new(Parts {
            store: store.clone(),
            fetcher: hosts.clone(),
            gates: hosts.clone(),
            spawner: background.spawner(),
            clock: clock.clone(),
            schedule: Schedule::today(),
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
            journal: Journal::new(journal_file, background.spawner()),
            restore: Some(restore),
            leases: HashMap::new(),
            held: HashSet::new(),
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
        self.store.set_connections(&self.hosts.stamps());
    }

    /// The stamp lists of the stored connection `connection_id` carry now.
    pub fn stamp(&self, connection_id: &str) -> Option<ConnectionStamp> {
        self.hosts.stamp(connection_id)
    }

    /// The units `listed` plans for `key`, asked within `window` (`ListStore::set_recipe`).
    pub fn set_recipe(&self, key: &ListKey, listed: Listed, window: Option<Window>) {
        self.store.set_recipe(key, listed, window);
    }

    /// Replaces `holder`'s whole lease set.
    pub fn set_leases(&mut self, holder: &str, leases: Vec<Lease>) {
        if leases.is_empty() {
            self.leases.remove(holder);
        } else {
            self.leases.insert(holder.to_owned(), leases);
        }
        self.lease(holder);
    }

    /// Stops the loads of connection `connection_id` until [`Self::release`]; loads in flight end.
    pub fn hold(&mut self, connection_id: &str) {
        if self.held.insert(connection_id.to_owned()) {
            self.lease_all();
        }
    }

    pub fn release(&mut self, connection_id: &str) {
        if self.held.remove(connection_id) {
            self.lease_all();
        }
    }

    /// What the list of `key` shows now; `None` before its recipe is set.
    pub fn view(&self, key: &ListKey) -> Option<Arc<ListView>> {
        self.store.view(key)
    }

    /// The row of `key` as lists show it.
    pub fn row(&self, key: &PullRequestKey) -> Option<Arc<PullRequestSummary>> {
        self.store.row(key)
    }

    /// Up to `limit` rows whose title contains `text` or whose number is `text`.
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

    /// An own write that succeeded at `written`: `change` shows on the row of `key` in every list
    /// at once and asks the units that list it for a later answer; it expires after the writes'
    /// settle window.
    pub fn apply_write(&self, key: PullRequestKey, written: WallTime, change: Apply) {
        let overlay = overlay::of_write(key, change, written, SETTLE_WINDOW);
        self.store.overlay(overlay, overlay::AFTER_A_WRITE);
    }

    /// A row the pull request page read, asked for at `asked`.
    pub fn learn_detail(&self, key: &PullRequestKey, row: PullRequestSummary, asked: WallTime) {
        self.store.learn_row(key, row, asked);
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

    /// The window as the schedule reads it: focused and visible, unknown counting as both, as
    /// `cv_base::platform::is_window_active` reads it. Reads the clock: never inside an egui
    /// closure.
    pub fn presence(&self, ctx: &egui::Context) -> Presence {
        let (visible, focused) = ctx.input(|input| {
            let viewport = input.viewport();
            (viewport.visible().unwrap_or(true), viewport.focused.unwrap_or(true))
        });
        Presence { visible, focused, last_input: self.clock.mono() }
    }

    /// Once per frame: takes in the saved units once they are read, starts what is due, saves
    /// what changed and journals what the engine reports.
    pub fn tick(&mut self, ctx: &egui::Context, presence: Presence) {
        self.adopt_restored();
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

    fn adopt_restored(&mut self) {
        let Some(task) = &mut self.restore else {
            return;
        };
        match task.poll() {
            TaskPoll::Pending => return,
            TaskPoll::Done(Some(restored)) => self.store.adopt(restored),
            // The read failed: the lists load from the hosts.
            TaskPoll::Done(None) | TaskPoll::Lost => {}
        }
        self.restore = None;
    }

    /// Hands `holder`'s leases to the store, without those of held connections.
    fn lease(&self, holder: &str) {
        let leases = self.leases.get(holder).map_or_else(Vec::new, |leases| {
            let is_held = |lease: &&Lease| self.held.contains(&lease.key.connection.id);
            leases.iter().filter(|lease| !is_held(lease)).cloned().collect()
        });
        self.store.set_leases(holder, leases);
    }

    fn lease_all(&self) {
        for holder in self.leases.keys() {
            self.lease(holder);
        }
    }
}

impl Drop for Lists {
    /// The app exits: what changed goes to the disk tier, which gets [`EXIT_FLUSH`] to write it.
    fn drop(&mut self) {
        self.store.save(&self.cold);
        if self.cold.flush_within(EXIT_FLUSH) {
            return;
        }
        let line = journal::skipped_flush(self.clock.wall(), self.store.unwritten());
        self.journal.write(vec![line]);
    }
}

#[cfg(test)]
mod tests;
