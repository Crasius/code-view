//! What a page's holder leases, and the refreshes it owes ([`Leasing`]).
//!
//! Each frame a page is shown it hands the lists service the keys of its open cards on screen
//! (`Lists::set_leases`, class [`SHOWN`]); the lease lives for that frame. The owner's refresh
//! (F5, Refresh, Retry) asks the leased cards at once and owes it to the others: a want in the
//! store is a fact of the unit, shared with every list that names it, so a want on a card nobody
//! shows would wait for days and then say "Checking" on another page. An owed card is asked by
//! the owner when its lease appears; the debt goes with the cards it was owed to.

use std::collections::HashSet;

use cv_runtime::lists::policy::SHOWN;
use cv_runtime::lists::{Lease, ListKey, Want};
use cv_services::Services;

/// The owner's refresh and retry.
pub(crate) const BY_USER: Want = Want { by_user: true, class: 0 };

/// One holder's last lease set and the refreshes it owes (module doc).
#[derive(Default)]
pub(crate) struct Leasing {
    leased: HashSet<ListKey>,
    owed: HashSet<ListKey>,
}

impl Leasing {
    /// Sets `holder`'s lease set for this frame to `keys`; an owed key among them is asked now.
    pub(crate) fn set(&mut self, services: &mut Services, holder: &str, keys: Vec<ListKey>) {
        let appeared: Vec<ListKey> =
            keys.iter().filter(|key| self.owed.remove(*key)).cloned().collect();
        let leases = keys
            .iter()
            .map(|key| Lease { key: key.clone(), class: SHOWN, repositories: Vec::new() })
            .collect();
        services.lists.set_leases(holder, leases);
        if !appeared.is_empty() {
            services.lists.refresh(&appeared, BY_USER);
        }
        self.leased = keys.into_iter().collect();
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
            services.lists.refresh(&now, BY_USER);
        }
        self.owed.extend(owed);
    }

    /// The return to the window: the leased lists load now, as the schedule's own loads do.
    pub(crate) fn refresh_on_return(&self, services: &Services) {
        let keys: Vec<ListKey> = self.leased.iter().cloned().collect();
        if !keys.is_empty() {
            services.lists.refresh(&keys, Want { by_user: false, class: SHOWN });
        }
    }

    /// The keys of the last lease set.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn leased(&self) -> impl Iterator<Item = &ListKey> + '_ {
        self.leased.iter()
    }

    /// The cards were rebuilt: only the debts to cards that are still there stay.
    pub(crate) fn keep_owed(&mut self, keys: &HashSet<&ListKey>) {
        self.owed.retain(|key| keys.contains(key));
    }
}
