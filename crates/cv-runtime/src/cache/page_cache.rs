//! Stale-while-revalidate memory for pages: the last answer of every list and pull request part a
//! page showed, so revisiting it (or a page that was dropped to free memory) paints that answer at
//! once while a background refresh brings the current one.
//!
//! A [`BoundedCache`] of an estimated byte budget, evicted least recently used first; values are
//! weighed by [`memory::debug_weight`].
//!
//! Lists, overviews and threads ([`PageValue::to_cold`]) also go to the disk tier
//! ([`ColdTier`]) as they arrive, so after a restart a page paints the last answer at once and
//! refreshes in place (it counts as stale, so the refresh starts and the page shows it is
//! refreshing). The answers saved last are read once at start, the most recently written first,
//! up to `SAVED_BYTES`, and decoded when a page first asks. Pipelines, file lists and commits
//! stay in memory: rarely revisited, or listed again by the mirror in milliseconds.
//!
//! Keys name a route part ([`list_part`], [`pull_request_part`]).
//!
//! Every answer is stamped with the time it was asked for as well as the time it arrived, and
//! [`PageCache::put_answer`] never lets an answer replace one that was asked for later. A warm-up
//! from the list fetches a detail before its git work and finishes long after; without the stamp
//! it would overwrite the newer detail its page wrote meanwhile (one after a merge, say) and count
//! as fresh. Freshness counts from the arrival, as a revisit sees it.
//!
//! Each answer also carries the wall-clock time it arrived ([`PageCache::answered_wall`], read
//! from the cache's [`Clock`]), which is saved with it: an age read after a restart is still true,
//! and a restored answer says it is a saved copy ([`PageCache::is_saved`]).
//!
//! The user's own writes (`cv_services::writes`) change remembered answers in place
//! ([`PageCache::update`]) and mark them outdated ([`PageCache::mark_outdated`]): they show what
//! the write did at once, and the next visit still asks the host for what the write did not model.
//!
//! A row two lists share is one pull request: an answer for one list patches the row in the
//! others ([`PageCache::patch`], `pull_request_list::spread`) without changing their age. A list
//! answer asked for before such a patch or a write lands row by row ([`PageValue::reconcile`]): the
//! rows they changed or moved out stay as they made them, the rest is the answer's. Every change
//! of a key moves its [`PageCache::revision`], which tells the views showing a copy to read it
//! again.

use std::any::Any;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use review_core::{Clock, PullRequestScope, StateFilter, SystemClock, WallTime};

use self::stamps::{Stamps, envelope, open_envelope};
pub use self::value::{PageValue, is_older};
use super::cold::ColdTier;
use super::memory::{self, BoundedCache, Holder};

mod stamps;
mod value;

/// A few MB for everything remembered; the app aims for a small memory footprint.
const BUDGET_BYTES: usize = 4 * 1024 * 1024;
/// A revisit within this time shows the remembered answer without asking the host again.
pub const REVISIT_FRESH: Duration = Duration::from_secs(20);
/// The saved answers read at start: our number, as much as the memory tier holds.
const SAVED_BYTES: u64 = BUDGET_BYTES as u64;
/// The disk tier's kind for page answers, and the version of their format; a change to a stored
/// type that old files cannot decode into only costs one miss each. Version 2 put the wall-clock
/// answer time in front of every value ([`envelope`]): the update drops every saved kind once
/// (lists, details, threads, repositories), and each costs one miss.
const COLD_KIND: &str = "page";
const COLD_VERSION: u32 = 2;

/// What [`PageCache::put_answer`] did with an answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stored {
    /// It is the answer held now.
    Kept,
    /// It was asked for before a write or another list's answer changed the held one: what those
    /// changed stays, the rest is the answer's ([`PageValue::reconcile`]).
    Reconciled,
    /// An answer asked for later is held (or the kind cannot be reconciled): it was refused.
    Dropped,
}

/// The key of one part (`detail`, `threads`, `files`, …) of the pull request whose storage key is
/// `storage_key`: what its page shows and what the list's line counting prepares for it.
pub fn pull_request_part(storage_key: &str, part: &str) -> String {
    format!("pr|{storage_key}|{part}")
}

/// The key of a pull request list of the connection `stamp` names (its id first): `listed` says
/// what it lists (a repository, `*` for all, the favorites it asks together), then its role and
/// state filter.
pub fn list_part(stamp: &str, listed: &str, scope: PullRequestScope, state: StateFilter) -> String {
    format!("pulls|{stamp}|{listed}|{scope:?}|{state:?}")
}

/// The start of every [`list_part`] key of the connection `connection_id`.
pub fn lists_of(connection_id: &str) -> String {
    format!("pulls|{connection_id}|")
}

/// The state filter of the list a [`list_part`] key names.
pub fn list_state(key: &str) -> Option<StateFilter> {
    match key.rsplit_once('|')?.1 {
        "Open" => Some(StateFilter::Open),
        "Merged" => Some(StateFilter::Merged),
        "Closed" => Some(StateFilter::Closed),
        "All" => Some(StateFilter::All),
        _ => None,
    }
}

pub struct PageCache {
    entries: BoundedCache<String, Entry>,
    /// Answers saved by an earlier run, as stored ([`envelope`]), until a page asks for them.
    saved: HashMap<String, Vec<u8>>,
    cold: Option<ColdTier>,
    /// The wall clock answers are stamped with.
    clock: Arc<dyn Clock>,
    /// The last [`Self::revision`] handed out.
    revisions: u64,
}

/// A value held, how it came, and what an older answer must not take back.
struct Entry {
    value: Arc<dyn Any + Send + Sync>,
    stamps: Stamps,
    /// The value as its last answer had it, while writes or patches changed it since (kinds that
    /// reconcile only, [`PageValue::RECONCILES`]); an answer asked for before them reconciles
    /// with both.
    answered: Option<Arc<dyn Any + Send + Sync>>,
    /// See [`PageCache::revision`].
    revision: u64,
}

impl Default for PageCache {
    fn default() -> Self {
        Self {
            entries: BoundedCache::new(Holder::PageAnswers, BUDGET_BYTES),
            saved: HashMap::new(),
            cold: None,
            clock: Arc::new(SystemClock::new()),
            revisions: 0,
        }
    }
}

impl PageCache {
    /// The page cache with its disk tier, holding the answers saved by an earlier run. Reads the
    /// disk once, at start, like the settings.
    pub fn with_cold(cold: ColdTier) -> Self {
        let saved = cold.read_all(COLD_KIND, COLD_VERSION, SAVED_BYTES).into_iter().collect();
        Self { saved, cold: Some(cold), ..Self::default() }
    }

    /// Stamps answers with `clock`'s wall time from now on (the app's one clock).
    pub fn set_clock(&mut self, clock: Arc<dyn Clock>) {
        self.clock = clock;
    }

    /// Remembers `value` as the answer for `key` that arrived (and, as far as the caller knows,
    /// was asked for) at input time `now`: [`Self::put_answer`].
    pub fn put<T: PageValue>(&mut self, key: &str, value: T, now: f64) {
        self.put_answer(key, value, now, now);
    }

    /// Remembers `value`, asked for at input time `asked_at` and arrived at `now`, as the answer
    /// for `key`, stamps it with the clock's wall time and saves it to the disk tier when it has a
    /// disk form. An answer asked for before the one held is dropped (see the module doc); one
    /// asked for before a write or a patch changed the held one is reconciled with it and with the
    /// value as its last answer had it ([`PageValue::reconcile`]), or dropped when its kind cannot
    /// reconcile. Values larger than half the budget are not kept in memory:
    /// they would push out everything else.
    pub fn put_answer<T: PageValue>(
        &mut self,
        key: &str,
        value: T,
        asked_at: f64,
        now: f64,
    ) -> Stored {
        let answered = Stamps::answer(asked_at, now, self.clock.wall());
        let Some(entry) = self.entries.peek(key) else {
            self.keep(key, value, answered, None);
            return Stored::Kept;
        };
        let held = entry.stamps;
        if held.asked_at > asked_at {
            return Stored::Dropped;
        }
        let current = entry.value.downcast_ref::<T>();
        let Some(current) = current.filter(|_| held.touched_at() > asked_at) else {
            self.keep(key, value, answered, None);
            return Stored::Kept;
        };
        let before = entry.answered.as_ref().and_then(|before| before.downcast_ref::<T>());
        let raw: Arc<dyn Any + Send + Sync> = Arc::new(value.clone());
        let Some(value) = before.and_then(|before| value.reconcile(before, current)) else {
            return Stored::Dropped;
        };
        let stamps = Stamps {
            written_at: held.written_at,
            patched_at: held.patched_at,
            is_outdated: held.is_outdated,
            ..answered
        };
        // The raw answer is what the next older answer reconciles against.
        self.keep(key, value, stamps, Some(raw));
        Stored::Reconciled
    }

    fn keep<T: PageValue>(
        &mut self,
        key: &str,
        value: T,
        stamps: Stamps,
        answered: Option<Arc<dyn Any + Send + Sync>>,
    ) {
        // The answer kept beside the value weighs about as much.
        let copies = if answered.is_some() { 2 } else { 1 };
        let weight = memory::debug_weight(&value) * copies;
        let value = Arc::new(value);
        self.saved.remove(key);
        if let Some(cold) = &self.cold {
            let saved = value.clone();
            let encode = move || saved.to_cold().map(|bytes| envelope(stamps.answered, &bytes));
            cold.write(COLD_KIND, COLD_VERSION, key.to_owned(), encode);
        }
        self.revisions += 1;
        let entry = Entry { value, stamps, answered, revision: self.revisions };
        self.entries.insert(key.to_owned(), entry, weight);
    }

    /// A copy of the remembered answer for `key`, marked as recently used; an answer saved by an
    /// earlier run is decoded now and counts as stale.
    pub fn get<T: PageValue>(&mut self, key: &str) -> Option<T> {
        if let Some(bytes) = self.saved.remove(key) {
            let (answered, bytes) = open_envelope(&bytes)?;
            let value = T::from_cold(bytes)?;
            let weight = memory::debug_weight(&value);
            let stamps = Stamps::saved(answered);
            // Restored, not changed: a view seeded before the decode holds the same revision.
            let value_held = Arc::new(value.clone());
            let entry = Entry { value: value_held, stamps, answered: None, revision: 0 };
            self.entries.insert(key.to_owned(), entry, weight);
            return Some(value);
        }
        self.entries.get(key)?.value.downcast_ref::<T>().cloned()
    }

    /// The stamps of the answer held for `key`, also of one saved by an earlier run that the
    /// memory tier does not hold (too large for it); `None` when none is held.
    fn stamps(&self, key: &str) -> Option<Stamps> {
        if let Some(entry) = self.entries.peek(key) {
            return Some(entry.stamps);
        }
        let (answered, _) = open_envelope(self.saved.get(key)?)?;
        Some(Stamps::saved(answered))
    }

    /// Changes the remembered answer for `key` with `change`, which says whether it changed
    /// anything, after a write of the user's that succeeded at input time `written_at`. A changed
    /// answer goes to the disk tier too, keeps its answer times and is outdated; an answer asked
    /// for before the write cannot show it and is reconciled with it ([`Self::put_answer`]). True
    /// when it changed.
    pub fn update<T: PageValue>(
        &mut self,
        key: &str,
        written_at: f64,
        change: impl FnOnce(&mut T) -> bool,
    ) -> bool {
        let Some(held) = self.stamps(key) else {
            return false;
        };
        let written_at = held.written_at.max(written_at);
        self.rewrite(key, change, Stamps { written_at, is_outdated: true, ..held })
    }

    /// Changes the remembered answer for `key` with `change`, which says whether it changed
    /// anything, from what an answer for another key asked for at input time `asked_at` showed (a
    /// row two lists share). Skipped when the held answer, or a write on it, came at or after
    /// `asked_at`; a changed answer keeps its answer times, so it neither turns fresh nor stale,
    /// and goes to the disk tier too. True when it changed.
    pub fn patch<T: PageValue>(
        &mut self,
        key: &str,
        asked_at: f64,
        change: impl FnOnce(&mut T) -> bool,
    ) -> bool {
        let Some(held) = self.stamps(key) else {
            return false;
        };
        if held.asked_at.max(held.written_at) >= asked_at {
            return false;
        }
        let patched_at = held.patched_at.max(asked_at);
        self.rewrite(key, change, Stamps { patched_at, ..held })
    }

    /// Changes the value held for `key` with `change` and keeps it with `stamps`, beside the value
    /// as its last answer had it ([`Entry::answered`]). True when it changed.
    fn rewrite<T: PageValue>(
        &mut self,
        key: &str,
        change: impl FnOnce(&mut T) -> bool,
        stamps: Stamps,
    ) -> bool {
        let Some(mut value) = self.get::<T>(key) else {
            return false;
        };
        let answered = self.entries.peek(key).and_then(|entry| entry.answered.clone());
        let answered = answered.or_else(|| {
            T::RECONCILES.then(|| Arc::new(value.clone()) as Arc<dyn Any + Send + Sync>)
        });
        if !change(&mut value) {
            return false;
        }
        self.keep(key, value, stamps, answered);
        true
    }

    /// Moves with every change of the answer held for `key` (an answer kept or reconciled, a
    /// write, another list's patch) and with no other key's: a view showing a copy reads it again
    /// once this moves. 0 while nothing changed it in this run.
    pub fn revision(&self, key: &str) -> u64 {
        self.entries.peek(key).map_or(0, |entry| entry.revision)
    }

    /// The wall-clock time the answer held for `key` arrived, also for one saved by an earlier run
    /// (without decoding it); `None` when none is held.
    pub fn answered_wall(&self, key: &str) -> Option<WallTime> {
        match self.entries.peek(key) {
            Some(entry) => Some(entry.stamps.answered),
            None => self.saved.get(key).and_then(|bytes| open_envelope(bytes)).map(|(at, _)| at),
        }
    }

    /// The answer held for `key` was restored from an earlier run and nothing answered it in this
    /// one (writes and patches keep it saved). Decodes nothing.
    pub fn is_saved(&self, key: &str) -> bool {
        self.entries
            .peek(key)
            .map_or_else(|| self.saved.contains_key(key), |entry| entry.stamps.is_saved)
    }

    /// Marks every answer whose key starts with `prefix` as outdated, so the next visit asks the
    /// host again however young the answer is. Answers saved by an earlier run are stale already.
    pub fn mark_outdated(&mut self, prefix: &str) {
        let keys: Vec<String> =
            self.entries.keys().filter(|key| key.starts_with(prefix)).cloned().collect();
        for key in keys {
            if let Some(entry) = self.entries.peek_mut(key.as_str()) {
                entry.stamps.is_outdated = true;
            }
        }
    }

    /// The keys of the answers held that start with `prefix`, also those saved by an earlier run.
    pub fn keys_with_prefix(&self, prefix: &str) -> Vec<String> {
        let held = self.entries.keys().chain(self.saved.keys());
        held.filter(|key| key.starts_with(prefix)).cloned().collect()
    }

    /// True when the answer for `key` is missing, outdated by a write or arrived
    /// [`REVISIT_FRESH`] or longer ago.
    pub fn is_stale(&self, key: &str, now: f64) -> bool {
        self.entries.peek(key).is_none_or(|entry| {
            let Stamps { stored_at, is_outdated, .. } = entry.stamps;
            is_outdated || now - stored_at >= REVISIT_FRESH.as_secs_f64()
        })
    }

    /// The input time the answer held for `key` arrived at; `None` when none is held, or only one
    /// saved by an earlier run.
    #[cfg(any(test, feature = "test-support"))]
    pub fn stored_at(&self, key: &str) -> Option<f64> {
        self.entries.peek(key).map(|entry| entry.stamps.stored_at).filter(|at| at.is_finite())
    }
}

#[cfg(test)]
#[path = "page_cache_tests.rs"]
mod tests;
