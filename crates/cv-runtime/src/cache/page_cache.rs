//! Stale-while-revalidate memory for pages: the last answer of every pull request part and
//! repository list a page showed, so revisiting it (or a page that was dropped to free memory)
//! paints that answer at once while a background refresh brings the current one.
//!
//! A [`BoundedCache`] of an estimated byte budget, evicted least recently used first; values are
//! weighed by [`memory::debug_weight`].
//!
//! Details, threads and repositories ([`PageValue::to_cold`]) also go to the disk tier
//! ([`ColdTier`]) as they arrive, so after a restart a page paints the last answer at once and
//! refreshes in place (it counts as stale, so the refresh starts and the page shows it is
//! refreshing). The answers saved last are read once at start, the most recently written first,
//! up to `SAVED_BYTES`, and decoded when a page first asks. Pipelines, file lists and commits
//! stay in memory: rarely revisited, or listed again by the mirror in milliseconds.
//!
//! Keys name a route part ([`pull_request_part`]). The pull request lists keep their rows in the
//! lists' store (`cv_runtime::lists`), not here.
//!
//! Every answer is stamped with the time it was asked for as well as the time it arrived, and
//! [`PageCache::put_answer`] never lets an answer replace one that was asked for later. A warm-up
//! from the list fetches a detail before its git work and finishes long after; without the stamp
//! it would overwrite the newer detail its page wrote meanwhile (one after a merge, say) and count
//! as fresh. Freshness counts from the arrival, as a revisit sees it.
//!
//! Each answer is saved with the wall-clock time it arrived (read from the cache's [`Clock`]),
//! the disk form's `envelope`.
//!
//! The user's own writes (`cv_services::writes`) change remembered answers in place
//! ([`PageCache::update`]) and mark them outdated ([`PageCache::mark_outdated`]): they show what
//! the write did at once, and the next visit still asks the host for what the write did not model.
//! An answer asked for before such a write cannot show it and is dropped.

use std::any::Any;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use review_core::{Clock, SystemClock};

use self::stamps::{Stamps, envelope, open_envelope};
pub use self::value::PageValue;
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
/// answer time in front of every value ([`envelope`]). Version 3 ends the pull request lists'
/// answers here: the lists start from the store's own files, and the start no longer reads the
/// list files of version 2 (the disk tier drops other versions' files); details, threads and
/// repositories miss once.
const COLD_KIND: &str = "page";
const COLD_VERSION: u32 = 3;

/// What [`PageCache::put_answer`] did with an answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stored {
    /// It is the answer held now.
    Kept,
    /// An answer asked for later is held, or a write changed the held one after it was asked for:
    /// it was refused.
    Dropped,
}

/// The key of one part (`detail`, `threads`, `files`, …) of the pull request whose storage key is
/// `storage_key`: what its page shows and what the list's line counting prepares for it.
pub fn pull_request_part(storage_key: &str, part: &str) -> String {
    format!("pr|{storage_key}|{part}")
}

pub struct PageCache {
    entries: BoundedCache<String, Entry>,
    /// Answers saved by an earlier run, as stored ([`envelope`]), until a page asks for them.
    saved: HashMap<String, Vec<u8>>,
    cold: Option<ColdTier>,
    /// The wall clock answers are stamped with.
    clock: Arc<dyn Clock>,
}

/// A value held, and how it came.
struct Entry {
    value: Arc<dyn Any + Send + Sync>,
    stamps: Stamps,
}

impl Default for PageCache {
    fn default() -> Self {
        Self {
            entries: BoundedCache::new(Holder::PageAnswers, BUDGET_BYTES),
            saved: HashMap::new(),
            cold: None,
            clock: Arc::new(SystemClock::new()),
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
    /// disk form. An answer asked for before the one held, or before a write changed the held one,
    /// is dropped (see the module doc). Values larger than half the budget are not kept in memory:
    /// they would push out everything else.
    pub fn put_answer<T: PageValue>(
        &mut self,
        key: &str,
        value: T,
        asked_at: f64,
        now: f64,
    ) -> Stored {
        let held = self.entries.peek(key).map(|entry| entry.stamps);
        if held.is_some_and(|held| held.asked_at.max(held.written_at) > asked_at) {
            return Stored::Dropped;
        }
        self.keep(key, value, Stamps::answer(asked_at, now, self.clock.wall()));
        Stored::Kept
    }

    fn keep<T: PageValue>(&mut self, key: &str, value: T, stamps: Stamps) {
        let weight = memory::debug_weight(&value);
        let value = Arc::new(value);
        self.saved.remove(key);
        if let Some(cold) = &self.cold {
            let saved = value.clone();
            let encode = move || saved.to_cold().map(|bytes| envelope(stamps.answered, &bytes));
            cold.write(COLD_KIND, COLD_VERSION, key.to_owned(), encode);
        }
        self.entries.insert(key.to_owned(), Entry { value, stamps }, weight);
    }

    /// A copy of the remembered answer for `key`, marked as recently used; an answer saved by an
    /// earlier run is decoded now and counts as stale.
    pub fn get<T: PageValue>(&mut self, key: &str) -> Option<T> {
        self.read(key, T::clone)
    }

    /// What `read` makes of the remembered answer for `key`, which it borrows: no copy of the
    /// answer. Marks it as recently used and decodes one saved by an earlier run, as [`Self::get`].
    pub fn read<T: PageValue, R>(&mut self, key: &str, read: impl FnOnce(&T) -> R) -> Option<R> {
        if let Some(bytes) = self.saved.remove(key) {
            let (answered, bytes) = open_envelope(&bytes)?;
            let value = Arc::new(T::from_cold(bytes)?);
            let weight = memory::debug_weight(&*value);
            let made = read(&value);
            let entry = Entry { value, stamps: Stamps::saved(answered) };
            self.entries.insert(key.to_owned(), entry, weight);
            return Some(made);
        }
        self.entries.get(key)?.value.downcast_ref::<T>().map(read)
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
    /// for before the write cannot show it and is dropped ([`Self::put_answer`]). True when it
    /// changed.
    pub fn update<T: PageValue>(
        &mut self,
        key: &str,
        written_at: f64,
        change: impl FnOnce(&mut T) -> bool,
    ) -> bool {
        let Some(held) = self.stamps(key) else {
            return false;
        };
        let Some(mut value) = self.get::<T>(key) else {
            return false;
        };
        if !change(&mut value) {
            return false;
        }
        let written_at = held.written_at.max(written_at);
        self.keep(key, value, Stamps { written_at, is_outdated: true, ..held });
        true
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
