//! A card's copy of what the lists service shows for its key ([`Shown`]), and how each frame brings
//! it up to date ([`sync`]).
//!
//! - **When the view's version moved**: the rows (one clone per change, never per frame), what the
//!   unit notes say (each unit as a source, `sources.rs`; the first failure, the age, a saved copy,
//!   the owner's pending refresh, a unit on its first load, the APIs, the row limit a unit
//!   reached), the rows every unit that names or brings them failed (for a known row a unit of
//!   another list, `ListView::failure`), the changed marks and the leaving
//!   rows, and the retention of the merged and closed rows a new answer lists. A repository's list
//!   whose own units have not answered in this run shows the rows other lists brought
//!   (`ListView::known`): a preview in the card's body. It names no age, since the view's age is
//!   that of the list's own answers; it says it is a saved copy when one of the answers that
//!   brought it is; and the card is no longer on its first load. A header counts only the rows of
//!   the list's own answers, in this run or restored from disk
//!   (`ConnectionResult::has_own_answer`), never a known row: the list that brought them may be
//!   cut or filtered otherwise.
//! - **Every frame, outside that check**: whether a load of the list runs, whether the page's last
//!   lease set holds the card, when the engine retries a failed unit, whether our quota guard holds
//!   one, and which marked rows the pull request page read. None of them moves a view's version: a
//!   load that starts touches only the engine's flight, a planned retry or a guard's hold only the
//!   engine, a read on the page that left the row as it was nothing. A list the guard held says so
//!   until its next answer lands: shown again it loads at once, and its rows are still that old.
//!
//! Changed marks: every move of the view's rows that no own write explains marks the rows it
//! changed, whichever list's answer brought it (a push another list's unit answered first is a
//! change of the host's here too). The rows written since the card last looked
//! ([`cv_services::writes::Writes::keys_since`]) are followed, not marked, also when a write and a
//! host answer meet in one sync, and a row a write moved out of the card's filter leaves eased
//! ([`Leaving`]). A row whose last copy the pull request page read (`Lists::is_from_page`) was
//! seen there: a head, update or state the page read marks nothing, and a mark it carried goes in
//! the next sync, whether or not the read moved the view. A unit whose rows the store evicted, one
//! that comes back after that and a unit's first rows (another unit of the list answered before
//! it) are followed: a reload of unchanged rows marks nothing, and first rows are the baseline. A
//! page syncs its cards every frame, also while it is hidden (`PullRequestListPage::catch_up`, a
//! read that does not count as showing the lists: [`Reader::Kept`]), so a write is followed in its
//! own frame; a card not synced for longer than a row takes to leave lets no row leave.
//!
//! Row statuses ([`HeldStatuses`]): the card keeps the statuses the lists hold for its rows and its
//! leaving rows, read in one call when the lists' marks moved (`Lists::marks`: the change count or
//! the statuses' own), so a frame in which nothing changed reads none and a row's paint looks its
//! status up without a lock. The keys are rebuilt only when the view's version moved. A page kept
//! while another one shows ([`Reader::Kept`]) reads none. When its view moved, it drops them with
//! the keys, since they are placed by key, and reads them again at its next shown sync.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use cv_runtime::route::PullRequestKey;
use cv_services::Services;
use review_core::http::Api;
use review_core::listing::{ErrorKind, Truncated, UnitId};
use review_core::{PullRequestState, PullRequestSummary, WallTime};

use super::super::changes::RowChanges;
use super::sources::Source;
use super::{ConnectionResult, LEAVE_SECONDS, Leaving, key_of};
use cv_runtime::lists::{HeldStatus, ListKey, ListView, Marks, Origin};

/// Who syncs the cards: the shown page, whose read counts as showing its lists, or a page kept while
/// another one shows (`PullRequestListPage::catch_up`), whose read does not
/// (`Lists::view_kept`): the store's eviction order and its saved entries stay those of the page
/// the user last saw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reader {
    Shown,
    Kept,
}

/// The card's copy of its view (module doc).
#[derive(Debug, Default)]
pub(crate) struct Shown {
    /// `Some` once a unit of the list has an origin (answered, or restored from disk), or the
    /// list shows rows other lists brought (`known_rows`).
    pub(super) rows: Option<Vec<PullRequestSummary>>,
    /// The rows other lists brought (module doc), their numbers per repository: a header counts
    /// none of them. Keyed by repository first, so a lookup borrows the row's.
    pub(super) known_rows: HashMap<String, HashSet<u64>>,
    /// A unit of the list has an origin of its own (answered in this run or restored from disk):
    /// the headers count the card's own rows.
    pub(super) has_own_answer: bool,
    /// Per repository and row number, where every unit that names or brings the row failed (for a
    /// known row a unit of another list): "{source}: {failure}".
    pub(super) row_failures: HashMap<String, HashMap<u64, String>>,
    /// The web address of the repository the card lists, where the page cache held it.
    pub(super) web_url: Option<String>,
    /// What the view's unit notes say.
    pub(super) notes: Notes,
    /// A load of a unit of the list runs now.
    pub(super) is_loading: bool,
    /// The page's last lease set holds the card.
    pub(super) is_leased: bool,
    /// The engine's earliest planned retry of a unit of the list.
    pub(super) next_try: Option<WallTime>,
    /// Until when our quota guard held a unit of the list, kept until the next answer (module doc).
    pub(super) slowed: Option<WallTime>,
    /// Set when a unit stopped at its row limit: the list's own rows, known ones aside, and the
    /// host's total only when exactly one unit is cut.
    pub(super) truncated: Option<Truncated>,
    /// Each unit's answer time, in recipe order: a new answer moves one.
    answers: Vec<(UnitId, Option<WallTime>)>,
    /// The units whose rows the store evicted since they answered, until they answer again.
    evicted: HashSet<UnitId>,
    /// The view version this copy was taken at.
    version: u64,
    /// When the card was synced last ([`Services::now`]).
    synced_at: Option<f64>,
    /// The statuses the lists hold for the card's rows (module doc).
    pub(super) statuses: HeldStatuses,
}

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
    fn rebuild<'a>(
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
    fn read(&mut self, services: &Services, marks: Marks) {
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
    pub(super) fn get(&self, storage_key: &str) -> Option<&HeldStatus> {
        self.held.get(*self.places.get(storage_key)?)?.as_ref()
    }

    /// The card lists the row stored under `storage_key`, or it leaves the card.
    pub(super) fn lists(&self, storage_key: &str) -> bool {
        self.places.contains_key(storage_key)
    }
}

/// What a card's unit notes say ([`take_notes`]).
#[derive(Debug, Default)]
pub(crate) struct Notes {
    /// The text of the first unit that failed for a reason other than a host's limit.
    pub(super) failure: Option<String>,
    /// The oldest answer among the list's own units that answered; none for a preview.
    pub(super) age: Option<WallTime>,
    /// A unit's rows are this computer's copy of an earlier run.
    pub(super) is_saved: bool,
    /// The owner asked for a load that has not landed yet.
    pub(super) is_checking: bool,
    /// A unit has neither an origin nor an error: it is on its first load.
    pub(super) is_unanswered: bool,
    /// One per unit of the view, in recipe order.
    pub(super) sources: Vec<Source>,
}

impl Shown {
    /// A new card's copy of `key`'s list: the answers the lists hold already count as seen, so a
    /// card built over a list that answered (a filter switch, a new page) reports no finished rows;
    /// only a later answer does.
    pub(super) fn of_list(services: &Services, key: Option<&ListKey>) -> Self {
        let view = key.and_then(|key| services.lists.view(key));
        Self { answers: view.as_deref().map(answers).unwrap_or_default(), ..Self::default() }
    }

    /// Notes the units whose rows were evicted, come back after that or show for the first time,
    /// against `answers` of the view; true when one did (module doc).
    fn reloads(&mut self, answers: &[(UnitId, Option<WallTime>)]) -> bool {
        let mut is_reload = false;
        for (id, answered) in answers {
            let before = self.answers.iter().find(|(known, _)| known == id);
            let was_answered = before.is_some_and(|(_, at)| at.is_some());
            if answered.is_none() && was_answered {
                is_reload |= self.evicted.insert(id.clone());
            } else if answered.is_some() {
                is_reload |= self.evicted.remove(id) || !was_answered;
            }
        }
        is_reload
    }

    /// A copy holding `rows` of its own, for a card of no list.
    #[cfg(test)]
    pub(super) fn of_rows_for_test(rows: Vec<PullRequestSummary>) -> Self {
        Self { rows: Some(rows), has_own_answer: true, ..Self::default() }
    }
}

#[cfg(test)]
impl ConnectionResult {
    /// The card holds a status for the row stored under `storage_key`, as last read.
    pub(in crate::pull_request_list) fn holds_status_for_test(&self, storage_key: &str) -> bool {
        self.shown.statuses.get(storage_key).is_some()
    }
}

/// Brings `card` up to date with its view (module doc) as `reader` reads it; `is_leased`: the
/// page's last lease set holds it. A card without a key (no stamp, or a test card) keeps what it
/// has.
pub(in crate::pull_request_list) fn sync(
    card: &mut ConnectionResult,
    services: &Services,
    is_leased: bool,
    reader: Reader,
) {
    let now = services.now();
    card.leaving.retain(|leaving| now - leaving.since < f64::from(LEAVE_SECONDS));
    let Some(key) = card.key.clone() else {
        return;
    };
    // One read of the list's units answers all three (`Lists::activity`).
    let activity = services.lists.activity(&key);
    card.shown.is_loading = activity.is_loading;
    card.shown.is_leased = is_leased;
    card.shown.next_try = activity.next_try;
    if activity.slowed.is_some() {
        card.shown.slowed = activity.slowed;
    }
    let was_shown = card.shown.synced_at.is_some_and(|at| now - at < f64::from(LEAVE_SECONDS));
    card.shown.synced_at = Some(now);
    // Every sync, also one whose view did not move: a write elsewhere must not make this card's
    // next host answer look like its own write.
    let last_write = services.writes.last();
    let is_own_write = card.writes_seen != last_write;
    let written: Vec<(String, u64)> = services
        .writes
        .keys_since(card.writes_seen)
        .filter(|key| key.connection_id == card.connection_id)
        .map(|key| (key.repository_key.clone(), key.number))
        .collect();
    card.writes_seen = last_write;
    let view = match reader {
        Reader::Shown => services.lists.view(&key),
        Reader::Kept => services.lists.view_kept(&key),
    };
    let Some(view) = view else {
        return;
    };
    // After the view's read, which can end an overlay: one read of the marks for the whole sync.
    let marks = services.lists.marks();
    // Every sync too: a read on the page that left the row as the lists held it moves no view.
    seen_on_page(card, services, marks.changes);
    if view.version != card.shown.version {
        let before = Before { now, was_shown, is_own_write, written, slowed: activity.slowed };
        take_view(card, services, &view, before, marks.changes);
    }
    if reader == Reader::Shown {
        card.shown.statuses.read(services, marks);
    }
}

/// What a sync knows before it takes a moved view in.
struct Before {
    /// [`Services::now`].
    now: f64,
    /// The card was synced within the time a row takes to leave.
    was_shown: bool,
    /// A write of the user's was logged since the card last looked.
    is_own_write: bool,
    /// The rows written since then, of the card's connection.
    written: Vec<(String, u64)>,
    /// Until when our quota guard holds a unit of the list.
    slowed: Option<WallTime>,
}

/// Takes in `view`, whose version moved (module doc); `changes` is the lists' change count.
fn take_view(
    card: &mut ConnectionResult,
    services: &Services,
    view: &ListView,
    before: Before,
    changes: u64,
) {
    let Before { now, was_shown, is_own_write, written, slowed } = before;
    let answers = answers(view);
    let is_answered = answers != card.shown.answers;
    let is_reload = card.shown.reloads(&answers);
    card.shown.has_own_answer = view.units.iter().any(|note| note.origin.is_some());
    let has_origin = card.shown.has_own_answer || view.known.is_some();
    let rows: Option<Vec<PullRequestSummary>> =
        has_origin.then(|| view.rows.iter().map(|row| (**row).clone()).collect());
    if let Some(rows) = &rows {
        if is_reload {
            card.changes.follow(rows);
        } else if card.shown.rows.is_none() {
            // The first rows are the baseline.
            card.changes = RowChanges::new(Some(rows));
        } else {
            card.changes.answered(rows);
            for (repository, number) in &written {
                card.changes.seen(repository, *number);
            }
            seen_on_page(card, services, changes);
        }
        if is_own_write && was_shown {
            leave(card, services, rows, now);
        }
    }
    if is_answered {
        finish(card, services, view);
        card.shown.slowed = slowed;
    }
    take_notes(card, view, rows.is_some());
    card.shown.row_failures = row_failures(&card.connection_id, view);
    card.shown.rows = rows;
    card.shown.answers = answers;
    card.shown.version = view.version;
    let leaving = card.leaving.iter().map(|leaving| &leaving.row);
    let shown = card.shown.rows.iter().flatten().chain(leaving);
    card.shown.statuses.rebuild(&card.connection_id, shown);
}

/// The marked rows of `card` whose last copy the pull request page read were seen there (module
/// doc). Looked up only when the card has marks and the lists' change count `changes` moved since
/// its last look (`RowChanges::seen_on_page`); then one look per marked row.
fn seen_on_page(card: &mut ConnectionResult, services: &Services, changes: u64) {
    let connection = &card.connection_id;
    card.changes.seen_on_page(changes, |repository, number| {
        let key = PullRequestKey {
            connection_id: connection.clone(),
            repository_key: repository.to_owned(),
            number,
        };
        services.lists.is_from_page(&key)
    });
}

/// Each unit of `view` with its answer time, in recipe order.
fn answers(view: &ListView) -> Vec<(UnitId, Option<WallTime>)> {
    view.units.iter().map(|note| (note.id.clone(), note.answered_at)).collect()
}

/// The rows of the old copy that `rows` no longer lists and that the lists now show in a state the
/// card's filter leaves out start to leave, at their old place: a write moved them out.
fn leave(card: &mut ConnectionResult, services: &Services, rows: &[PullRequestSummary], now: f64) {
    let Some(old) = &card.shown.rows else {
        return;
    };
    let state = card.state();
    for (index, row) in old.iter().enumerate() {
        let is_listed = rows
            .iter()
            .any(|new| new.number == row.number && new.repository_key == row.repository_key);
        if is_listed {
            continue;
        }
        let Some(now_shown) = services.lists.row(&key_of(&card.connection_id, row)) else {
            continue;
        };
        if !state.lists(now_shown.state) {
            card.leaving.push(Leaving { row: (*now_shown).clone(), index, since: now });
        }
    }
}

/// A new answer lists merged and closed rows: their local data goes now (retention keeps an open
/// page's data until it closes).
fn finish(card: &ConnectionResult, services: &Services, view: &ListView) {
    for key in finished_keys(&card.connection_id, &view.rows) {
        services.retention.pull_request_finished(&card.connection_id, &key);
    }
}

/// Storage keys of the merged and closed rows among `rows`, listed by `connection_id`.
fn finished_keys(connection_id: &str, rows: &[Arc<PullRequestSummary>]) -> Vec<String> {
    let finished = rows.iter().filter(|row| row.state != PullRequestState::Open);
    finished.map(|row| key_of(connection_id, row).storage_key()).collect()
}

/// What the view's unit notes say about the card. A failure of a list of several units names the
/// unit when rows show.
fn take_notes(card: &mut ConnectionResult, view: &ListView, has_rows: bool) {
    let notes = &view.units;
    let failed = notes.iter().find_map(|note| {
        let error = note.error.as_ref().filter(|error| error.kind != ErrorKind::RateLimited)?;
        Some((note, error.error.to_string()))
    });
    card.shown.notes.failure = failed.map(|(note, text)| {
        if has_rows && notes.len() > 1 { format!("{}: {text}", note.label) } else { text }
    });
    card.shown.notes.age = view.age;
    let known = view.rows.iter().filter(|row| view.is_known(&key_of(&card.connection_id, row)));
    card.shown.known_rows.clear();
    for row in known {
        card.shown.known_rows.entry(row.repository_key.clone()).or_default().insert(row.number);
    }
    card.shown.notes.is_saved =
        notes.iter().any(Source::is_saved) || view.known == Some(Origin::Restored);
    card.shown.notes.is_checking = notes.iter().any(|note| note.is_checking);
    card.shown.notes.sources = notes.iter().map(Source::of).collect();
    // Known rows are the list's rows until its own answer: no first load to wait for.
    card.shown.notes.is_unanswered =
        view.known.is_none() && card.shown.notes.sources.iter().any(|source| source.is_unanswered);
    card.shown.truncated = view.truncated;
    let apis: Vec<Api> = notes.iter().filter_map(|note| note.api).collect();
    if !apis.is_empty() {
        card.apis = apis;
    }
}

/// The rows of `view`, listed by `connection_id`, that every unit naming or bringing them failed
/// (for a known row the source is a unit of another list, `ListView::failure`), each with the
/// source and the failure that say so.
fn row_failures(connection_id: &str, view: &ListView) -> HashMap<String, HashMap<u64, String>> {
    let mut failures: HashMap<String, HashMap<u64, String>> = HashMap::new();
    for row in view.rows.iter() {
        let Some(note) = view.failure(&key_of(connection_id, row)) else {
            continue;
        };
        if let Some(error) = &note.error {
            let text = format!("{}: {}", note.label, error.error);
            failures.entry(row.repository_key.clone()).or_default().insert(row.number, text);
        }
    }
    failures
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use review_core::{PullRequestState, PullRequestSummary};

    use super::finished_keys;

    #[test]
    fn merged_and_closed_rows_are_reported_as_finished() {
        let row = |number, state| {
            let row = crate::pull_request_list::list_rows::tests::row(number);
            Arc::new(PullRequestSummary { state, repository_key: "cli/cli".into(), ..row })
        };
        let rows = [
            row(1, PullRequestState::Open),
            row(2, PullRequestState::Merged),
            row(3, PullRequestState::Closed),
        ];
        assert_eq!(finished_keys("gh-1", &rows), ["gh-1|cli/cli|2", "gh-1|cli/cli|3"]);
    }
}
