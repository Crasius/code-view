//! Leases: who wants which lists kept current, and how urgently.
//!
//! A holder (a page, the favorites lane, the shell, the open pull request) replaces its whole lease
//! set each frame it is shown or kept, so a list it stopped naming loses its lease without a
//! separate release. A lease carries a request class (0 the most urgent, the store's [`Want`]
//! numbering) and may name repositories the holder shows on its own (a repository filter, an
//! expanded section), whose units load first. Units no lease reaches are never loaded and are
//! the first to leave memory.
//!
//! [`Want`]: super::Want

use std::collections::HashMap;

use super::entry::ListKey;

/// One list a holder wants kept current.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lease {
    pub key: ListKey,
    pub class: u8,
    /// Repositories the holder shows on its own.
    pub repositories: Vec<String>,
}

/// Every holder's lease set.
#[derive(Default)]
pub(crate) struct Leases {
    by_holder: HashMap<String, Vec<Lease>>,
}

impl Leases {
    /// Replaces `holder`'s leases; true when they changed.
    pub(crate) fn set(&mut self, holder: &str, leases: Vec<Lease>) -> bool {
        if leases.is_empty() {
            return self.by_holder.remove(holder).is_some();
        }
        if self.by_holder.get(holder) == Some(&leases) {
            return false;
        }
        self.by_holder.insert(holder.to_owned(), leases);
        true
    }

    /// Every lease of every holder.
    pub(crate) fn iter(&self) -> impl Iterator<Item = &Lease> + '_ {
        self.by_holder.values().flatten()
    }

    pub(crate) fn is_leased(&self, key: &ListKey) -> bool {
        self.iter().any(|lease| lease.key == *key)
    }

    /// Drops the leases on lists `keep` refuses (a connection that left).
    pub(crate) fn retain(&mut self, keep: impl Fn(&ListKey) -> bool) {
        for leases in self.by_holder.values_mut() {
            leases.retain(|lease| keep(&lease.key));
        }
        self.by_holder.retain(|_, leases| !leases.is_empty());
    }
}

#[cfg(test)]
mod tests {
    use review_core::StateFilter;

    use super::Lease;
    use crate::lists::fixture::{key, planned, store, unit_key};

    /// A holder's new set replaces its old one whole; another holder's lease on the same list keeps
    /// it leased, and the most urgent class wins.
    #[test]
    fn a_holder_replaces_its_whole_lease_set() {
        let (store, _clock) = store();
        let (open, merged) = (key(StateFilter::Open), key(StateFilter::Merged));
        planned(&store, &open, &["repo:a"]);
        planned(&store, &merged, &["repo:b"]);
        let lease = |key, class| Lease { key, class, repositories: Vec::new() };
        let class_of = |id: &str| {
            store.facts().into_iter().find(|facts| facts.key == unit_key(id)).and_then(|f| f.class)
        };

        store.set_leases("page", vec![lease(open, 1), lease(merged.clone(), 3)]);
        assert_eq!((class_of("repo:a"), class_of("repo:b")), (Some(1), Some(3)));

        store.set_leases("shell", vec![lease(merged.clone(), 2)]);
        store.set_leases("page", vec![lease(merged, 3)]);
        assert_eq!(class_of("repo:a"), None, "the page no longer names the open list");
        assert_eq!(class_of("repo:b"), Some(2), "the shell's lease is the more urgent");

        store.set_leases("shell", Vec::new());
        assert_eq!(class_of("repo:b"), Some(3));
    }
}
