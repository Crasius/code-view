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
//! answer asked for before such a patch or a write lands row by row ([`PageValue::reconcile`]), so
//! it never takes back what the later one showed. Every change of a key moves its
//! [`PageCache::revision`], which tells the views showing a copy to read it again.

use std::any::Any;
use std::collections::HashMap;
use std::fmt::Debug;
use std::sync::Arc;
use std::time::Duration;

use review_core::{
    Clock, PipelineRun, PullRequestDetail, PullRequestScope, PullRequestSummary, RepositoryInfo,
    ReviewThread, StateFilter, SystemClock, WallTime,
};
use review_git::{ChangedFile, CommitInfo};

use super::cold::ColdTier;
use super::memory::{self, BoundedCache, Holder};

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

/// A value the page cache keeps. Those with a disk form say so; the others stay in memory only.
pub trait PageValue: Any + Clone + Send + Sync + Debug {
    /// The value as stored on disk, `None` for one kept in memory only.
    fn to_cold(&self) -> Option<Vec<u8>> {
        None
    }

    /// The value from its disk form; `None` when it does not decode (another layout).
    fn from_cold(_bytes: &[u8]) -> Option<Self> {
        None
    }

    /// `self`, an answer asked for before a write or another list's answer changed `held`, with
    /// what those changed kept. `None` (the default): the kind cannot tell, and the answer is
    /// dropped.
    fn reconcile(self, _held: &Self) -> Option<Self> {
        None
    }
}

/// Overviews, threads and repositories: the pages a person comes back to, whose host answers take
/// a round trip each.
macro_rules! saved_as_json {
    ($($value:ty),* $(,)?) => {$(
        impl PageValue for $value {
            fn to_cold(&self) -> Option<Vec<u8>> {
                serde_json::to_vec(self).ok()
            }

            fn from_cold(bytes: &[u8]) -> Option<Self> {
                serde_json::from_slice(bytes).ok()
            }
        }
    )*};
}

saved_as_json!(PullRequestDetail, Vec<ReviewThread>, Vec<RepositoryInfo>);
impl PageValue for Arc<[PipelineRun]> {}
impl PageValue for Arc<Vec<ChangedFile>> {}
impl PageValue for Vec<CommitInfo> {}
/// The row a pull request was opened from (a list click or the title bar's search), under its
/// `summary` part: the header paints it until the detail is in. Memory only: the detail replaces it
/// within one round trip.
impl PageValue for PullRequestSummary {}

/// A pull request list, saved like the overviews. Its rows reconcile one by one: the answer lists
/// which pull requests are in, and a row the held list changed later stays unless the host says
/// the answer's copy is newer ([`is_older`]).
impl PageValue for Vec<PullRequestSummary> {
    fn to_cold(&self) -> Option<Vec<u8>> {
        serde_json::to_vec(self).ok()
    }

    fn from_cold(bytes: &[u8]) -> Option<Self> {
        serde_json::from_slice(bytes).ok()
    }

    fn reconcile(mut self, held: &Self) -> Option<Self> {
        for row in &mut self {
            let later = held.iter().find(|later| {
                later.number == row.number && later.repository_key == row.repository_key
            });
            if let Some(later) = later.filter(|later| !is_older(later, row)) {
                row.clone_from(later);
            }
        }
        Some(self)
    }
}

/// The host updated `than` after it answered `row`: both carry an update time, and `row`'s is
/// earlier. Rows without one (Azure DevOps lists) are never older by this rule.
pub fn is_older(row: &PullRequestSummary, than: &PullRequestSummary) -> bool {
    matches!((row.updated_at, than.updated_at), (Some(row), Some(than)) if row < than)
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

struct Entry {
    value: Arc<dyn Any + Send + Sync>,
    stamps: Stamps,
    /// See [`PageCache::revision`].
    revision: u64,
}

/// When an answer was asked for and arrived, what changed it since, and whether a write outdated
/// it.
#[derive(Clone, Copy)]
struct Stamps {
    /// Input time (seconds) the answer was asked for from the host: no answer asked for earlier
    /// replaces it.
    asked_at: f64,
    /// Input time (seconds) the value arrived, which its freshness counts from.
    stored_at: f64,
    /// Input time (seconds) of the last write of the user's that changed it.
    written_at: f64,
    /// Input time (seconds) the last answer that patched it was asked for ([`PageCache::patch`]).
    patched_at: f64,
    /// Wall-clock time the answer arrived, also in this run's absence (saved with it).
    answered: WallTime,
    /// Restored from an earlier run and not answered in this one.
    is_saved: bool,
    /// A write of the user's changed what the host would answer now: stale whatever its age.
    is_outdated: bool,
}

impl Stamps {
    /// An answer asked for at `asked_at` that arrived at `now`, at `answered` on the wall clock.
    fn answer(asked_at: f64, now: f64, answered: WallTime) -> Self {
        Self {
            asked_at,
            stored_at: now,
            written_at: f64::NEG_INFINITY,
            patched_at: f64::NEG_INFINITY,
            answered,
            is_saved: false,
            is_outdated: false,
        }
    }

    /// An answer saved by an earlier run at `answered`: stale, and replaced by any answer.
    fn saved(answered: WallTime) -> Self {
        let never = f64::NEG_INFINITY;
        Self { is_saved: true, ..Self::answer(never, never, answered) }
    }

    /// When a write or another list's answer last changed the value.
    fn touched_at(self) -> f64 {
        self.written_at.max(self.patched_at)
    }
}

/// The disk form of an answer: its wall-clock answer time in Unix milliseconds (8 bytes, little
/// endian), then the value's own bytes.
fn envelope(answered: WallTime, value: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(8 + value.len());
    bytes.extend_from_slice(&answered.unix_millis().to_le_bytes());
    bytes.extend_from_slice(value);
    bytes
}

/// The answer time and the value's bytes of an [`envelope`]; `None` for a damaged one.
fn open_envelope(bytes: &[u8]) -> Option<(WallTime, &[u8])> {
    let (head, value) = bytes.split_first_chunk::<8>()?;
    Some((WallTime::from_unix_millis(i64::from_le_bytes(*head)), value))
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
    /// asked for before a write or a patch changed the held one is reconciled with it, or dropped
    /// when its kind cannot reconcile. Values larger than half the budget are not kept in memory:
    /// they would push out everything else.
    pub fn put_answer<T: PageValue>(
        &mut self,
        key: &str,
        value: T,
        asked_at: f64,
        now: f64,
    ) -> Stored {
        let answered = Stamps::answer(asked_at, now, self.clock.wall());
        let Some(held) = self.entries.peek(key).map(|entry| entry.stamps) else {
            self.keep(key, value, answered);
            return Stored::Kept;
        };
        if held.asked_at > asked_at {
            return Stored::Dropped;
        }
        let current = self.entries.peek(key).and_then(|entry| entry.value.downcast_ref::<T>());
        let Some(current) = current.filter(|_| held.touched_at() > asked_at) else {
            self.keep(key, value, answered);
            return Stored::Kept;
        };
        let Some(value) = value.reconcile(current) else {
            return Stored::Dropped;
        };
        let stamps = Stamps {
            written_at: held.written_at,
            patched_at: held.patched_at,
            is_outdated: held.is_outdated,
            ..answered
        };
        self.keep(key, value, stamps);
        Stored::Reconciled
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
        self.revisions += 1;
        let entry = Entry { value, stamps, revision: self.revisions };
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
            let entry = Entry { value: Arc::new(value.clone()), stamps, revision: 0 };
            self.entries.insert(key.to_owned(), entry, weight);
            return Some(value);
        }
        self.entries.get(key)?.value.downcast_ref::<T>().cloned()
    }

    /// The stamps of the answer held for `key`; for one too large to stay in memory, an answer of
    /// unknown time.
    fn held(&self, key: &str) -> Stamps {
        let never = f64::NEG_INFINITY;
        self.entries
            .peek(key)
            .map_or_else(|| Stamps::answer(never, never, self.clock.wall()), |entry| entry.stamps)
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
        let Some(mut value) = self.get::<T>(key) else {
            return false;
        };
        if !change(&mut value) {
            return false;
        }
        let held = self.held(key);
        let written_at = held.written_at.max(written_at);
        self.keep(key, value, Stamps { written_at, is_outdated: true, ..held });
        true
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
        let Some(mut value) = self.get::<T>(key) else {
            return false;
        };
        let held = self.held(key);
        if held.asked_at.max(held.written_at) >= asked_at || !change(&mut value) {
            return false;
        }
        let patched_at = held.patched_at.max(asked_at);
        self.keep(key, value, Stamps { patched_at, ..held });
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
