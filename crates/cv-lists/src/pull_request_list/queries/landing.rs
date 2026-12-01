//! How answers land on a card. A card's own answer goes into the page cache first, and the card
//! shows what the cache holds after it ([`Stored`]): the answer when it was kept, the cache's rows
//! when it was reconciled with a later write or patch or refused as older than the answer held.
//! Only a kept or reconciled answer moves the card's answer times. Rows that changed another way (a
//! patch from another list's answer, a write of the user's) show through [`Live::patch`]: they
//! neither clear the card's failure nor move its answer times.
//!
//! [`Live::patch`]: cv_runtime::load::Live::patch

use cv_runtime::cache::page_cache::{PageCache, Stored};
use cv_services::Services;
use review_core::{PullRequestState, PullRequestSummary, WallTime};

use super::{ConnectionResult, LEAVE_SECONDS, Leaving, key_of};
use crate::pull_request_list::spread::spread;

/// The wall-clock time of the answer a card shows, and whether it is a saved copy of an earlier
/// run.
#[derive(Clone, Copy, Debug)]
pub(super) struct Answered {
    pub(super) at: WallTime,
    pub(super) is_saved: bool,
}

impl Answered {
    /// What the page cache holds for `key`, for a card seeded from it.
    pub(super) fn of(cache: &PageCache, key: &str) -> Option<Self> {
        let at = cache.answered_wall(key)?;
        Some(Self { at, is_saved: cache.is_saved(key) })
    }
}

/// Moves arrived answers on screen and into the page cache, each with the user's writes the host
/// may not show yet applied, and shows the writes logged since the rows last caught up. Rows the
/// page cache holds newer than a card shows (another list's patch, the same list answered for
/// another page) replace the shown ones too.
pub(in crate::pull_request_list) fn poll_results(
    results: &mut [ConnectionResult],
    services: &mut Services,
) {
    let now = services.now();
    for result in results {
        result.leaving.retain(|leaving| now - leaving.since < f64::from(LEAVE_SECONDS));
        catch_up(result, &mut services.cache);
        let is_answered = result.load.poll();
        let is_behind = result.writes_seen != services.writes.last();
        result.writes_seen = services.writes.last();
        if !is_answered && !is_behind {
            continue;
        }
        let Some(mut rows) = result.load.ready().cloned() else {
            continue;
        };
        let mut dropped = Vec::new();
        let writes = &services.writes;
        let is_changed =
            writes.settle_rows(&result.connection_id, result.state(), &mut rows, &mut dropped, now);
        // Where the rows on screen had them.
        leave(result, dropped, now);
        if is_answered {
            land(result, services, rows, now);
            continue;
        }
        if is_changed {
            result.load.patch(rows.clone());
        }
        // The page cache had the writes applied when they were logged.
        result.changes.follow(&rows);
    }
}

/// `result`'s own answer `rows` (the writes applied) arrived at input time `now`: stores it and
/// shows what the page cache holds after that (see the module doc).
fn land(
    result: &mut ConnectionResult,
    services: &mut Services,
    rows: Vec<PullRequestSummary>,
    now: f64,
) {
    for key in finished_keys(&result.connection_id, &rows) {
        services.retention.pull_request_finished(&result.connection_id, &key);
    }
    let answered = services.wall_now();
    let cache = &mut services.cache;
    let stored = cache.put_answer(&result.cache_key, rows.clone(), result.asked_at, now);
    result.revision_seen = cache.revision(&result.cache_key);
    let shown = match stored {
        Stored::Kept => rows,
        Stored::Reconciled | Stored::Dropped => cache.get(&result.cache_key).unwrap_or(rows),
    };
    if result.load.ready() != Some(&shown) {
        result.load.patch(shown.clone());
    }
    if stored == Stored::Dropped {
        result.changes.follow(&shown);
        return;
    }
    result.changes.answered(&shown);
    result.answered_at = now;
    result.answered = Some(Answered { at: answered, is_saved: false });
    spread(cache, &result.connection_id, &result.cache_key, &shown, result.asked_at);
}

/// Shows the page cache's rows on `result`'s card when they changed since it last looked: another
/// list's answer patched them, or another page answered the same list. A change the host made
/// counts as one (`RowChanges::answered`). The card's failure stays; its answer time moves only to
/// a later answer for its own key.
pub(super) fn catch_up(result: &mut ConnectionResult, cache: &mut PageCache) {
    let revision = cache.revision(&result.cache_key);
    if result.revision_seen == revision {
        return;
    }
    result.revision_seen = revision;
    let Some(rows) = cache.get::<Vec<PullRequestSummary>>(&result.cache_key) else {
        return;
    };
    let own = result.answered_wall();
    let held = Answered::of(cache, &result.cache_key);
    if let Some(held) = held.filter(|held| own.is_none_or(|own| held.at > own)) {
        result.answered = Some(held);
    }
    if result.load.ready() != Some(&rows) {
        result.changes.answered(&rows);
        result.load.patch(rows);
    }
}

/// The `dropped` rows that were on `result`'s screen start to leave; a row it never showed just
/// stays out.
fn leave(result: &mut ConnectionResult, dropped: Vec<PullRequestSummary>, now: f64) {
    let Some(shown) = result.load.ready() else {
        return;
    };
    for row in dropped {
        let place = shown
            .iter()
            .position(|old| old.number == row.number && old.repository_key == row.repository_key);
        if let Some(index) = place {
            result.leaving.push(Leaving { row, index, since: now });
        }
    }
}

/// Storage keys of the merged and closed rows: their local data goes now (retention keeps an
/// open page's data until it closes).
fn finished_keys(connection_id: &str, rows: &[PullRequestSummary]) -> Vec<String> {
    rows.iter()
        .filter(|row| row.state != PullRequestState::Open)
        .map(|row| key_of(connection_id, row).storage_key())
        .collect()
}

#[cfg(test)]
#[path = "landing_tests.rs"]
mod tests;
