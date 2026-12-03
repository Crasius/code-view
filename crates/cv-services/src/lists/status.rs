//! Row status requests across pages ([`StatusFeed`]): one request per row at a time, whichever page
//! asked, and the answer into the store from the request's own task.
//!
//! - A page asks [`StatusFeed::begin`] for the rows of one request. It grants all of them or none:
//!   a row another request holds makes the page wait for that request ([`Begun::Held`]), so two
//!   pages never ask for one row at once; a row whose held status moved since the page read it, or
//!   that the table no longer holds, makes the page read again first ([`Begun::Moved`]), so no
//!   request leaves over a status the page has not seen.
//! - The request's task writes the answer with [`StatusFeed::learn`] and then drops its [`Asking`],
//!   which frees the rows and ends the flight. So the answer reaches every list whatever became of
//!   the page that asked, and a page that waits on the flight finds the status in the store once
//!   the flight ended.
//!
//! The registry is an `Arc<Mutex<..>>`: the UI thread begins requests and the request tasks free
//! their rows when they end. Its lock is taken before the store's, and a task takes them one at a
//! time (learn, then the drop), so the two never wait on each other.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use cv_runtime::lists::{ListStore, StatusPart};
use cv_runtime::route::PullRequestKey;
use review_core::WallTime;

type Registry = Arc<Mutex<HashMap<PullRequestKey, Flight>>>;

/// The row status requests of every page (module doc).
#[derive(Clone)]
pub struct StatusFeed {
    store: ListStore,
    asking: Registry,
    /// Counts the requests granted (`Self::requests`).
    #[cfg(any(test, feature = "test-support"))]
    requests: Arc<std::sync::atomic::AtomicU64>,
}

/// One request's run, shared by every page that waits for it.
#[derive(Clone, Debug, Default)]
pub struct Flight(Arc<AtomicBool>);

impl Flight {
    /// The request ended, answered or not; its answer, if any, is in the store.
    pub fn has_ended(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    /// Ends the flight as its request's end would, for a page's test that waits on one.
    #[cfg(any(test, feature = "test-support"))]
    pub fn end_for_test(&self) {
        self.0.store(true, Ordering::Release);
    }
}

/// A granted request's hold on its rows: dropped, it frees them and ends its flight.
pub struct Asking {
    registry: Registry,
    keys: Vec<PullRequestKey>,
    flight: Flight,
}

impl Drop for Asking {
    fn drop(&mut self) {
        let mut asking = lock(&self.registry);
        for key in &self.keys {
            if asking.get(key).is_some_and(|flight| Arc::ptr_eq(&flight.0, &self.flight.0)) {
                asking.remove(key);
            }
        }
        drop(asking);
        self.flight.0.store(true, Ordering::Release);
    }
}

/// What [`StatusFeed::begin`] decided.
pub enum Begun {
    /// The rows are this request's until `asking` drops; `heads[i]` is the table's head commit of
    /// row `i`.
    Granted { asking: Asking, heads: Vec<Option<String>> },
    /// Another request holds one of the rows.
    Held(Flight),
    /// The table holds another status than the caller read, or not the row: read again.
    Moved,
}

impl StatusFeed {
    pub(crate) fn new(store: ListStore) -> Self {
        Self {
            store,
            asking: Registry::default(),
            #[cfg(any(test, feature = "test-support"))]
            requests: Arc::default(),
        }
    }

    /// A request for the rows of `asks`, each with the ask time of the status the caller read
    /// (`None`: none): granted for all of them or for none (module doc).
    pub fn begin(&self, asks: Vec<(PullRequestKey, Option<WallTime>)>) -> Begun {
        let mut asking = lock(&self.asking);
        if let Some(flight) = asks.iter().find_map(|(key, _)| asking.get(key)) {
            return Begun::Held(flight.clone());
        }
        let (keys, seen): (Vec<PullRequestKey>, Vec<Option<WallTime>>) = asks.into_iter().unzip();
        let mut heads = Vec::with_capacity(keys.len());
        for (held, seen) in self.store.status_asks(&keys).into_iter().zip(seen) {
            match held {
                Some(held) if held.held_asked == seen => heads.push(held.head),
                Some(_) | None => return Begun::Moved,
            }
        }
        let flight = Flight::default();
        for key in &keys {
            asking.insert(key.clone(), flight.clone());
        }
        drop(asking);
        #[cfg(any(test, feature = "test-support"))]
        self.requests.fetch_add(1, Ordering::Relaxed);
        let registry = Arc::clone(&self.asking);
        Begun::Granted { asking: Asking { registry, keys, flight }, heads }
    }

    /// Takes in one answer: the part of each row it asked for (`ListStore::learn_status`).
    pub fn learn(&self, parts: Vec<(PullRequestKey, StatusPart)>) {
        self.store.learn_status(parts);
    }

    /// How many requests were granted: what a page's test counts.
    #[cfg(any(test, feature = "test-support"))]
    pub fn requests(&self) -> u64 {
        self.requests.load(Ordering::Relaxed)
    }
}

fn lock(registry: &Registry) -> MutexGuard<'_, HashMap<PullRequestKey, Flight>> {
    registry.lock().unwrap_or_else(PoisonError::into_inner)
}
