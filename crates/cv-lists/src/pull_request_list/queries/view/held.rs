//! A card's copy of the statuses of its rows and its leaving rows (module doc of `view.rs`, Row
//! statuses).

use std::collections::HashMap;

use cv_runtime::lists::{HeldStatus, Marks};
use cv_runtime::route::PullRequestKey;
use cv_services::Services;
use review_core::PullRequestSummary;

use super::super::key_of;

/// A card's copy of the statuses of its rows and its leaving rows (module doc).
#[derive(Debug, Default)]
pub(crate) struct HeldStatuses {
    /// The card's rows, then its leaving rows.
    keys: Vec<PullRequestKey>,
    /// Storage key to place in `keys` and `held`.
    places: HashMap<String, usize>,
    /// As last read.
    held: Vec<Option<HeldStatus>>,
    /// The marks the last read was taken at; `None` before one, or since the keys changed.
    read_at: Option<Marks>,
}

impl HeldStatuses {
    /// Keys for `rows` of connection `connection_id`, read anew at the next sync.
    pub(super) fn rebuild<'a>(
        &mut self,
        connection_id: &str,
        rows: impl Iterator<Item = &'a PullRequestSummary>,
    ) {
        self.keys = rows.map(|row| key_of(connection_id, row)).collect();
        self.places =
            self.keys.iter().enumerate().map(|(at, key)| (key.storage_key(), at)).collect();
        self.held.clear();
        self.read_at = None;
    }

    /// Reads the statuses of the keys again when the lists' `marks` moved since the last read.
    pub(super) fn read(&mut self, services: &Services, marks: Marks) {
        if self.read_at == Some(marks) {
            return;
        }
        if self.keys.is_empty() {
            self.read_at = Some(marks);
            return;
        }
        let (at, held) = services.lists.statuses(&self.keys);
        self.held = held;
        self.read_at = Some(at);
    }

    /// The status of the row stored under `storage_key`, as last read.
    pub(in crate::pull_request_list::queries) fn get(
        &self,
        storage_key: &str,
    ) -> Option<&HeldStatus> {
        self.held.get(*self.places.get(storage_key)?)?.as_ref()
    }

    /// The card lists the row stored under `storage_key`, or it leaves the card.
    pub(in crate::pull_request_list::queries) fn lists(&self, storage_key: &str) -> bool {
        self.places.contains_key(storage_key)
    }
}
