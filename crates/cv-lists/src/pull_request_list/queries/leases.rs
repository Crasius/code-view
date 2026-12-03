//! What a page's holder leases, and the refreshes it owes ([`Leasing`]).
//!
//! Each frame a page is shown it hands the lists service the keys of its open cards on screen
//! (`Lists::set_leases`, class [`SHOWN`]); the lease lives for that frame. The lease of the
//! overview's repository filter and of a repository page names its repository, so its units load
//! first within their class (`ListStore::facts`); kept and background leases name none. Every frame, shown or
//! not, it also sets the lists it keeps current under a holder of their own ([`Leasing::keep`]):
//! the cards it leased when last shown (or a repository page's lists used last) in class [`KEPT`],
//! and the cards of the last-used other state filter in class [`BACKGROUND`] (D9, D28).
//!
//! The owner's refresh (F5, Refresh, Retry) asks the leased cards at once and owes it to the
//! others: a want in the store is a fact of the unit, shared with every list that names it, so a
//! want on a card nobody shows would wait for days and then say "Checking" on another page. An
//! owed card is asked by the owner when its lease appears; the debt goes with the cards it was
//! owed to.
//!
//! - **An ask that did not land**: the store takes the owner's want back from a unit no lease
//!   reaches any more (its refresh could not start while the page showed: a pause, a hold, the
//!   bound of loads in flight). The holder remembers what it asked and has not seen served; when
//!   the card is in its lease set without a want of the owner's on it (it left the set and came
//!   back, or the store took the want back), the ask is owed again and asked at once. A load that
//!   still flies while its card is off the set serves the ask when it lands: the card that comes
//!   back is not asked a second time.
//! - **A repository page the owner opened**: its lists without an answer of their own in this run
//!   are owed as by the owner's refresh, so the first frame that leases them asks them by the owner;
//!   one whose load flies (the Favorites lane's, or the page's own before the owner left and came
//!   back) is not asked again, its load answers it. When that load ends and the list still has no
//!   answer of this run (it failed), the owner's ask is owed then and goes out at once, in class
//!   `User`, not at the retry step. The rows other lists brought show meanwhile
//!   (`Lists::view`, known rows). Opened by hand means
//!   the shown page built its cards for the first time (a navigation: the menu, a row's or a
//!   section's arrow, a footer, back and forward) or for a state the owner switched to on it
//!   (`listing::Asked::ByOwner`). A first build without a list (no stamp of the connection yet)
//!   opens nothing; the owner's first build that has one does. A rebuild the app makes asks in the
//!   class its lease gives: a connection or token change, the lists' epoch, a read-ahead (`warm`,
//!   also of a state switched elsewhere), a page kept or caught up while another shows. A page is
//!   shown before a read-ahead builds it: a read-ahead warms the pages the owner left.
//! - **A card or the Favorites lane the owner expanded**: its cards without a fresh answer are
//!   owed the owner's ask as by the refresh, by the same rule for a load that flies: such a card is
//!   not asked again, its load answers it, and when that load ends without an answer of this run
//!   the owner's ask goes out at once ([`Leasing::ask_unless_flying`], the one place of the rule).
//!   A card with an earlier answer of this run whose flying load fails keeps that answer and is
//!   not asked; the retry step asks it. The flight and the answer are the list's, not a unit's: a
//!   load of any of its units flying keeps the owner's ask from all of them, and an answer of any
//!   of its units in this run ends the wait. A card of several units (GitHub's "All", a GitLab
//!   card of several listings) whose other units are due loads them in its lease's class meanwhile,
//!   not the owner's: asking those units alone would need each unit's flight, which `Lists` does
//!   not read out.
//! - **The page's Retry of failed cards**: a failed card collapsed or below the fold is what the
//!   header's "Not updated" speaks of. The page's Retry leases it with the shown ones until its
//!   load landed, answered or failed, and asks it by the owner; a healthy card off screen is still
//!   only owed.

use std::collections::{HashMap, HashSet};

use cv_runtime::lists::policy::{BACKGROUND, KEPT, SHOWN};
use cv_runtime::lists::{ConnectionStamp, Lease, ListKey, Origin, UnitNote, Want};
use cv_services::Services;
use cv_services::lists::Lists;
use review_core::WallTime;

use super::card::is_stale;
use super::listing::Asked;

/// The owner's refresh and retry.
pub(crate) const BY_USER: Want = Want { by_user: true, class: 0 };

/// What the leases of [`Leasing::set`] name besides their lists.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Names {
    /// Each lease of a repository's list names that repository, whose units then count as `Named`
    /// (the overview's repository filter and the repository page).
    Repository,
    /// None (the Favorites lane).
    Nothing,
}

/// One holder's last lease set and the refreshes it owes (module doc).
#[derive(Default)]
pub(crate) struct Leasing {
    /// The last lease set, in the order it was set: the kept leases built from it compare equal
    /// from frame to frame, so an unchanged set costs the store nothing (`Lists::set_leases`).
    leased: Vec<ListKey>,
    owed: HashSet<ListKey>,
    /// The keys the owner asked and not seen served yet, with when they were asked.
    asked: HashMap<ListKey, WallTime>,
    /// The lists the owner asked for (a page opened, a card expanded) and that were not asked
    /// because their load flew: once it ended without an answer, the owner's ask is owed (module
    /// doc, [`Self::ask_unless_flying`]).
    waiting: HashSet<ListKey>,
    /// Failed cards the page's Retry leases until their load landed.
    retrying: HashSet<ListKey>,
    /// The cards of the last-used other state filter, kept current in the background.
    other: Vec<ListKey>,
    /// The cards were built by the owner's hand with a list (`Asked::ByOwner`, a key): a later
    /// rebuild is no opening of the page. A build by the app or one without a key (no stamp of
    /// the connection yet) leaves it, so the owner's first build that has a list opens the page.
    is_built: bool,
    /// The state filter switched: set by [`Self::switch_state`] and consumed by the
    /// [`Self::rebuilt`] of the same rebuild, which opens the page only when the shown page
    /// follows the owner (`Asked::ByOwner`); a switch a read-ahead follows opens nothing, and the
    /// page shown later has its cards already.
    is_switched: bool,
}

impl Leasing {
    /// Sets `holder`'s lease set for this frame to `keys` and the failed cards being retried; an
    /// owed key among them is asked now. An owner's ask that left the set, or whose want the store
    /// took back meanwhile, is owed again (module doc). `names` says what each lease names.
    pub(crate) fn set(
        &mut self,
        services: &mut Services,
        holder: &str,
        mut keys: Vec<ListKey>,
        names: Names,
    ) {
        let retrying: Vec<ListKey> =
            self.retrying.iter().filter(|key| !keys.contains(key)).cloned().collect();
        keys.extend(retrying);
        self.follow_asks(services, &keys);
        let appeared: Vec<ListKey> =
            keys.iter().filter(|key| self.owed.remove(*key)).cloned().collect();
        let leases = keys
            .iter()
            .map(|key| {
                let named = key.repository.clone().filter(|_| names == Names::Repository);
                Lease { key: key.clone(), class: SHOWN, repositories: named.into_iter().collect() }
            })
            .collect();
        services.lists.set_leases(holder, leases);
        if !appeared.is_empty() {
            self.ask(services, appeared);
        }
        self.leased = keys;
    }

    /// The last lease set holds `key`.
    pub(crate) fn is_leased(&self, key: &ListKey) -> bool {
        self.leased.contains(key)
    }

    /// The owner refreshes `keys`: the leased ones load now, the others when their lease appears.
    pub(crate) fn refresh(&mut self, services: &Services, keys: impl IntoIterator<Item = ListKey>) {
        let (now, owed): (Vec<ListKey>, Vec<ListKey>) =
            keys.into_iter().partition(|key| self.leased.contains(key));
        if !now.is_empty() {
            self.ask(services, now);
        }
        self.owed.extend(owed);
    }

    /// The page's Retry reaches the failed cards `keys`: they are leased from the next frame on
    /// until their load landed, and asked by the owner then (module doc).
    pub(crate) fn retry(&mut self, keys: impl IntoIterator<Item = ListKey>) {
        for key in keys {
            if !self.leased.contains(&key) {
                self.owed.insert(key.clone());
                self.retrying.insert(key);
            }
        }
    }

    /// Sets `holder`'s kept lists for this frame: `kept` in class [`KEPT`] and `background` (the
    /// last-used other state's cards, [`Self::other`] on the overview) in class [`BACKGROUND`]
    /// (module doc), both in a stable order. A key of a connection whose stamp changed since is
    /// left out: its lists are not the connection's now. Runs for every page every frame, so it
    /// looks up each connection's stamp once, finds a kept key by hash and copies each key once,
    /// into its lease.
    pub(crate) fn keep<'a>(
        lists: &mut Lists,
        holder: &str,
        kept: impl IntoIterator<Item = &'a ListKey>,
        background: impl IntoIterator<Item = &'a ListKey>,
    ) {
        let leases = Self::kept_leases(lists, kept, background);
        lists.set_leases(holder, leases);
    }

    /// The leases [`Self::keep`] sets: `kept` in [`KEPT`], then the `background` keys not kept in
    /// [`BACKGROUND`], each of a connection whose stamp is current.
    pub(super) fn kept_leases<'a>(
        lists: &Lists,
        kept: impl IntoIterator<Item = &'a ListKey>,
        background: impl IntoIterator<Item = &'a ListKey>,
    ) -> Vec<Lease> {
        let mut stamps: HashMap<&str, Option<ConnectionStamp>> = HashMap::new();
        // `is_current`, with one lookup per connection.
        let mut is_current = |key: &'a ListKey| {
            let connection = &key.connection;
            let stamp =
                stamps.entry(connection.id.as_str()).or_insert_with(|| lists.stamp(&connection.id));
            stamp.as_ref() == Some(connection)
        };
        let lease =
            |key: &ListKey, class| Lease { key: key.clone(), class, repositories: Vec::new() };
        let mut is_kept = HashSet::new();
        let mut leases = Vec::new();
        for key in kept.into_iter().filter(|&key| is_current(key)) {
            is_kept.insert(key);
            leases.push(lease(key, KEPT));
        }
        for key in background.into_iter().filter(|&key| !is_kept.contains(key) && is_current(key)) {
            leases.push(lease(key, BACKGROUND));
        }
        leases
    }

    /// The cards of the last-used other state filter.
    pub(crate) fn other(&self) -> &[ListKey] {
        &self.other
    }

    /// The page switched to another state filter: the cards leased last become the other state's,
    /// kept current in the background, unless none was leased.
    pub(crate) fn switch_state(&mut self) {
        self.is_switched = true;
        if !self.leased.is_empty() {
            self.other = std::mem::take(&mut self.leased);
        }
    }

    /// The overview's repository filter left `repository` of the connection `connection_id`: the
    /// holder neither keeps its lists in the other state's background nor owes, asks or retries
    /// them any more, in any state. The next lease set drops it from the shown ones.
    pub(crate) fn forget_repository(&mut self, (connection_id, repository): &(String, String)) {
        let is_of = |key: &ListKey| {
            key.connection.id == *connection_id && key.repository.as_ref() == Some(repository)
        };
        self.other.retain(|key| !is_of(key));
        self.owed.retain(|key| !is_of(key));
        self.asked.retain(|key, _| !is_of(key));
        self.waiting.retain(|key| !is_of(key));
        self.retrying.retain(|key| !is_of(key));
    }

    /// The keys of the last lease set.
    pub(crate) fn leased(&self) -> impl Iterator<Item = &ListKey> + '_ {
        self.leased.iter()
    }

    /// A load of the leased cards that is not the owner's, as the schedule's own loads are: what
    /// a test needs to see the host's next answer.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn relist_for_test(&self, services: &Services) {
        services.lists.refresh(&self.leased, Want { by_user: false, class: SHOWN });
    }

    /// The cards were rebuilt for `keys`: only the debts to cards that are still there stay. A
    /// repository page the owner opened (`Asked::ByOwner`: the shown page, on its first build with
    /// a list or the owner's state switch) owes its lists without an answer of their own in this
    /// run the owner's ask, by the rule for a load that flies ([`Self::ask_unless_flying`], which
    /// reads the flight before the view, as `Engine::decide` reads them). A rebuild the app makes
    /// (a connection changed, a read-ahead, the overview's, whose groups ask when expanded) asks
    /// nothing (module doc).
    pub(super) fn rebuilt(&mut self, services: &Services, keys: &HashSet<&ListKey>, asked: Asked) {
        let is_switch = std::mem::take(&mut self.is_switched);
        let by_hand = asked == Asked::ByOwner && !keys.is_empty();
        let is_first = by_hand && !self.is_built;
        self.is_built |= by_hand;
        self.keep_owed(keys);
        if by_hand && (is_first || is_switch) {
            let keys = keys.iter().map(|&key| key.clone());
            self.ask_unless_flying(services, keys, is_answered);
        }
    }

    /// The owner asks for `keys` (a repository page opened, a card or the Favorites lane
    /// expanded), each unless `is_done` says it needs nothing. A key whose load flies is not asked
    /// again: a second request would ask the host the same, and an ask dated after the flying one
    /// would not be served by its answer. It waits for that load; when the load ends without an
    /// answer of this run, the owner's ask is owed then and goes out at once ([`Self::follow_asks`]).
    /// The others are refreshed ([`Self::refresh`]). The flight is read before `is_done`: a landing
    /// writes the store before it leaves the flight, so a load that lands between the two reads
    /// shows as done. That holds only for what `is_done` reads from the store it is handed: a
    /// caller that chose `keys` from an older copy (an expand, from the frame's sync) passes a
    /// live read ([`is_fresh`]).
    pub(crate) fn ask_unless_flying(
        &mut self,
        services: &Services,
        keys: impl IntoIterator<Item = ListKey>,
        is_done: impl Fn(&Lists, &ListKey) -> bool,
    ) {
        let mut asked = Vec::new();
        for key in keys {
            let is_flying = services.lists.is_loading(&key);
            if is_done(&services.lists, &key) {
                continue;
            }
            if is_flying {
                self.waiting.insert(key);
            } else {
                asked.push(key);
            }
        }
        self.refresh(services, asked);
    }

    /// The cards were rebuilt: only the debts to cards that are still there stay.
    pub(crate) fn keep_owed(&mut self, keys: &HashSet<&ListKey>) {
        self.owed.retain(|key| keys.contains(key));
        self.asked.retain(|key, _| keys.contains(key));
        self.waiting.retain(|key| keys.contains(key));
        self.retrying.retain(|key| keys.contains(key));
    }

    /// Asks `keys` by the owner now and remembers it until it is served.
    fn ask(&mut self, services: &Services, keys: Vec<ListKey>) {
        let now = services.wall_now();
        services.lists.refresh(&keys, BY_USER);
        self.asked.extend(keys.into_iter().map(|key| (key, now)));
    }

    /// Before the lease set `keys` is set: an ask that was served is done (a retried card leaves
    /// the set with it); one whose card is in the set without the owner's want on it and without a
    /// load in flight is owed again. A card off the set keeps its ask, and so does one whose load
    /// flies: that load may still serve it (module doc). A card that left the set while its load
    /// flew lost the owner's want there, and came back before the load landed: it waits for it.
    /// A list the owner's ask left to its flying load ([`Self::ask_unless_flying`]) is done once that load
    /// ended with an answer of this run, whether its card is in the set or not: nothing is asked.
    /// Ended without one, it is done when its card is in the set: without the owner's want on it,
    /// the owner's ask is owed. A card off the set keeps waiting; one whose answer this holder did
    /// not see (it was not set while the answer lasted) is asked by the owner when it comes back
    /// unanswered. The flight is read first, as there.
    fn follow_asks(&mut self, services: &Services, keys: &[ListKey]) {
        let lists = &services.lists;
        let mut served = Vec::new();
        let mut owed = Vec::new();
        for (key, at) in &self.asked {
            // A landing writes the store before it leaves the flight: read in the other order, a
            // load that lands between the reads shows as neither served nor flying and the card's
            // ask is owed a second time. Only a key in the set reads the flight (no lock for one
            // off it, which is never owed here).
            let is_leased = keys.contains(key);
            let is_flying = is_leased && lists.is_loading(key);
            if lists.is_served(key, *at) {
                served.push(key.clone());
            } else if is_leased && !is_flying && !lists.is_checking(key) {
                owed.push(key.clone());
            }
        }
        let mut landed = Vec::new();
        self.waiting.retain(|key| {
            if lists.is_loading(key) {
                return true;
            }
            if is_answered(lists, key) {
                return false;
            }
            if !keys.contains(key) {
                return true;
            }
            landed.push(key.clone());
            false
        });
        owed.extend(landed.into_iter().filter(|key| !lists.is_checking(key)));
        for key in served.iter().chain(&owed) {
            self.asked.remove(key);
        }
        for key in &served {
            self.retrying.remove(key);
        }
        self.owed.extend(owed);
    }
}

/// A unit of the list of `key` answered in this run.
fn is_answered(lists: &Lists, key: &ListKey) -> bool {
    let answered = |note: &UnitNote| note.origin == Some(Origin::Answered);
    lists.view(key).is_some_and(|view| view.units.iter().any(answered))
}

/// The list of `key` shows a fresh answer now: not stale by the rule a card's `is_due` reads
/// ([`is_stale`]), here on the live view rather than the card as the frame's sync copied it. An
/// expand passes this as its `is_done` ([`Leasing::ask_unless_flying`]), so a load that landed
/// after that sync, or lands between the flight's read and this one, is not asked again.
pub(crate) fn is_fresh(lists: &Lists, key: &ListKey, now: WallTime) -> bool {
    lists.view(key).is_some_and(|view| {
        let is_saved = view.known == Some(Origin::Restored)
            || view.units.iter().any(|note| note.origin == Some(Origin::Restored));
        !is_stale(is_saved, view.age, now)
    })
}

/// `key` names its connection as it is configured now.
pub(crate) fn is_current(services: &Services, key: &ListKey) -> bool {
    services.lists.stamp(&key.connection.id).as_ref() == Some(&key.connection)
}
