//! Lines and files each listed pull request changes, for the size column of the list rows.
//!
//! GitHub's search rows bring them along. Elsewhere they cost requests, so they are asked for only
//! for rows on screen and only while the window is visible, and kept per pull request with the
//! revision (head commit) they were counted for: an unchanged pull request is never asked again,
//! and a pushed one never shows the numbers of its older head. A row listed without a head is
//! counted under its update time, and that count stays the row's when a later listing or detail
//! names its head at the same update time (a GitLab merge request listed before its head was
//! known, a search row without line counts). A row without an update time (Azure DevOps) has no
//! such count: it is counted again once its head is known.
//!
//! - GitLab: one GraphQL request (`diffStatsSummary`) for every listed merge request of a project.
//!   Without a token GitLab allows few GraphQL requests an hour, so anonymous rows wait for the
//!   row's "Count lines".
//! - Azure DevOps reports no lines: the changed files of the latest iteration (with a token), then
//!   the lines from git. From the local mirror when it holds both commits and the changed blobs (no
//!   network), else, for pull requests of at most `AUTO_COUNT_FILES` files, by preparing the
//!   mirror the way the pull request's page does: opening it then finds commits, blobs and the file
//!   list ready. Larger ones wait for "Count lines".
//! - GitBucket reports neither lines nor files: the lines from git, from the local mirror when it
//!   holds both commits, else when the user asks ("Count lines"), which prepares the mirror.
//! - GitHub rows of a repository's REST listing wait for "Count lines" (one request each).
//!
//! Favorites (pull requests of a starred repository) are always counted on their own, whatever
//! their size and whether the connection has a token: GitLab's one request per project, Azure
//! DevOps' lines from git also beyond `AUTO_COUNT_FILES`, one request per GitHub REST row. At most
//! `MAX_FAVORITES_RUNNING` of them count at once, so the other cards' rows keep their turn.
//!
//! A row the pointer rests on is prepared the same way ahead of the click ([`warm`]), the line
//! counts left out for pull requests over `AUTO_COUNT_FILES` files.
//!
//! A detail a count prepared reaches the lists where it lands ([`poll`]), as the read-ahead's does
//! (`Lists::learn_detail`, `DetailBy::ReadAhead`: nobody saw it, so a row it changed is marked),
//! with the wall time its request left and before the user's writes settle on it. The list page
//! runs `poll` beside the read-ahead's, before its cards sync, so a row it changed shows in the same
//! frame; not while the list page is hidden. Every detail that lands is fed so: the pull request
//! page's (`list_feed.rs` in `cv-pr-session`), the read-ahead's (`warm.rs` in `cv-lists`), a line
//! count's (here) and a browser link's access check (`links::link_access` in `cv-shell`).

use std::collections::HashMap;
use std::sync::Arc;

use review_core::http::{self, Class};
use review_core::{
    DiffStat, LineCounts, Provider, ProviderError, ProviderKind, PullRequestDetail,
    PullRequestSummary, WallTime,
};
use review_git::{ChangedFile, GitMirror};
use review_store::retention::MirrorUse;

use cv_base::platform;
use cv_runtime::cache::page_cache::pull_request_part;
use cv_runtime::lists::{DetailBy, detail_row};
use cv_runtime::load::Load;
use cv_runtime::route::PullRequestKey;

use crate::Services;
use crate::mirrors::MirrorRegistry;
use crate::writes::Answer;

/// Azure DevOps pull requests with at most this many changed files have their lines counted on
/// their own: their blobs download quickly, and their page reuses them.
pub(crate) const AUTO_COUNT_FILES: u64 = 20;
/// Automatic counts in flight at once; further rows wait their turn.
const MAX_RUNNING: usize = 4;
/// Of those, at most this many for favorites: the rows of the other cards always have the rest.
const MAX_FAVORITES_RUNNING: usize = 2;

/// A list row, as far as counting its lines goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatRow {
    pub connection_id: String,
    pub kind: ProviderKind,
    pub has_token: bool,
    /// The repository is starred: its rows are counted whatever their size.
    pub is_favorite: bool,
    pub repository_key: String,
    pub number: u64,
    /// The pull request's storage key: counts, and what is prepared for its page, are kept by it.
    pub storage_key: String,
    /// What counts are valid for: the head commit, else the last update.
    pub revision: Option<String>,
    /// The last update, in the form [`Self::revision`] takes without a head: a count kept under it
    /// still answers for the row once a listing or a detail named its head, as long as the update
    /// time did not move (`Entry::is_for`).
    pub updated: Option<String>,
    pub head_sha: Option<String>,
    pub target_sha: Option<String>,
    /// What the listing reported.
    pub listed: DiffStat,
}

impl StatRow {
    pub fn new(
        connection_id: &str,
        kind: ProviderKind,
        has_token: bool,
        is_favorite: bool,
        storage_key: String,
        summary: &PullRequestSummary,
    ) -> Self {
        let updated = summary.updated_at.map(|at| at.unix_timestamp_nanos().to_string());
        let revision = summary.head_sha.clone().or_else(|| updated.clone());
        Self {
            connection_id: connection_id.to_owned(),
            kind,
            has_token,
            is_favorite,
            repository_key: summary.repository_key.clone(),
            number: summary.number,
            storage_key,
            revision,
            updated,
            head_sha: summary.head_sha.clone(),
            target_sha: summary.target_sha.clone(),
            listed: summary.diff_stat,
        }
    }
}

/// What a row's size column shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Shown {
    /// The lines are known; the files too, where reported.
    Counted(DiffStat),
    /// Being counted, or about to be.
    Counting,
    /// Not counted: the files where known, and why (the tooltip of "Count lines").
    Uncounted { files: Option<u64>, why: String },
}

/// How a row's counts come when nobody asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Plan {
    /// One request per project for every listed merge request of it.
    Batch,
    /// The changed files, then the lines from git (small pull requests).
    PerPullRequest,
    /// Only when the user asks.
    OnRequest,
}

fn plan(row: &StatRow) -> Plan {
    match row.kind {
        ProviderKind::GitLab if row.has_token || row.is_favorite => Plan::Batch,
        // Without a token the files are unknown and nothing is fetched, but a mirror that holds
        // everything still counts the lines for free.
        ProviderKind::AzureDevOps | ProviderKind::GitBucket => Plan::PerPullRequest,
        // A favorite's row of a repository's REST listing: one request for it.
        ProviderKind::GitHub if row.is_favorite => Plan::PerPullRequest,
        ProviderKind::GitLab | ProviderKind::GitHub => Plan::OnRequest,
    }
}

#[derive(Default)]
pub struct DiffStats {
    /// By storage key.
    entries: HashMap<String, Entry>,
    running: Vec<Running>,
}

struct Entry {
    revision: Option<String>,
    state: State,
}

impl Entry {
    /// The entry is `row`'s current one: kept for its revision, or kept under its update time
    /// while it had no head and the row now names one at the same update time (a row a search
    /// listed without a head and without line counts, which its repository's listing or a detail
    /// then lists with its head). A head never reads like an update time. An entry kept under no
    /// revision (a row without head and update time) answers only for such a row.
    fn is_for(&self, row: &StatRow) -> bool {
        self.revision == row.revision || (self.revision.is_some() && self.revision == row.updated)
    }
}

enum State {
    Running,
    /// What the platform and git told; parts may be missing (a platform that has not worked them out).
    Done(DiffStat),
    /// The files; the lines are left for "Count lines": too many files to count on their own.
    Skipped(DiffStat),
    Failed(String),
}

/// One request (or chain of them) and the rows it counts: (storage key, number, revision).
struct Running {
    rows: Vec<(String, u64, Option<String>)>,
    is_automatic: bool,
    is_favorite: bool,
    /// When it started ([`Services::now`]): what it prepares was asked for then.
    asked_at: f64,
    /// The same on the wall clock, for the lists.
    asked: WallTime,
    load: Load<Outcome>,
}

struct Outcome {
    stats: Vec<(u64, DiffStat)>,
    prepared: Option<Prepared>,
    /// The lines were left out on purpose ([`State::Skipped`]).
    is_skipped: bool,
}

impl Outcome {
    fn counted(stats: Vec<(u64, DiffStat)>) -> Self {
        Self { stats, prepared: None, is_skipped: false }
    }
}

/// What preparing the mirror for a pull request found, which its page then shows at once.
struct Prepared {
    key: PullRequestKey,
    detail: PullRequestDetail,
    files: Arc<Vec<ChangedFile>>,
}

impl DiffStats {
    pub fn shown(&self, row: &StatRow) -> Shown {
        if row.listed.lines.is_some() {
            return Shown::Counted(row.listed);
        }
        let entry = self.entries.get(&row.storage_key).filter(|entry| entry.is_for(row));
        match entry.map(|entry| &entry.state) {
            Some(State::Done(stat)) if stat.lines.is_some() => Shown::Counted(stat.or(row.listed)),
            Some(State::Done(stat) | State::Skipped(stat)) => {
                Shown::Uncounted { files: stat.files.or(row.listed.files), why: why(row, true) }
            }
            Some(State::Failed(message)) => Shown::Uncounted {
                files: row.listed.files,
                why: format!("Could not count the lines: {message}"),
            },
            None if plan(row) == Plan::OnRequest => {
                Shown::Uncounted { files: row.listed.files, why: why(row, false) }
            }
            Some(State::Running) | None => Shown::Counting,
        }
    }

    /// Nothing known for the row's current revision, and nothing on its way; for a favorite also
    /// when its lines were skipped before its repository was starred.
    fn is_due(&self, row: &StatRow) -> bool {
        row.listed.lines.is_none()
            && self.entries.get(&row.storage_key).is_none_or(|entry| {
                !entry.is_for(row) || (row.is_favorite && matches!(entry.state, State::Skipped(_)))
            })
    }

    /// A count of `row`'s current revision is on its way.
    pub fn is_running(&self, row: &StatRow) -> bool {
        self.entries
            .get(&row.storage_key)
            .is_some_and(|entry| entry.is_for(row) && matches!(entry.state, State::Running))
    }

    /// `row`'s lines, from the file list its page was prepared with ahead of time.
    pub fn counted(&mut self, row: &StatRow, files: &[ChangedFile]) {
        let state = State::Done(totals(files));
        self.entries
            .insert(row.storage_key.clone(), Entry { revision: row.revision.clone(), state });
    }

    /// An automatic count of `row` may start now: fewer than [`MAX_RUNNING`] are in flight, and
    /// for a favorite fewer than [`MAX_FAVORITES_RUNNING`] favorites.
    fn has_room(&self, row: &StatRow) -> bool {
        let automatic = self.running.iter().filter(|running| running.is_automatic);
        let (all, favorites) = automatic.fold((0, 0), |(all, favorites), running| {
            (all + 1, favorites + usize::from(running.is_favorite))
        });
        all < MAX_RUNNING && (!row.is_favorite || favorites < MAX_FAVORITES_RUNNING)
    }

    /// `row`'s counts as if they had arrived.
    #[cfg(any(test, feature = "test-support"))]
    pub fn counted_for_test(&mut self, row: &StatRow, stat: DiffStat) {
        self.entries.insert(
            row.storage_key.clone(),
            Entry { revision: row.revision.clone(), state: State::Done(stat) },
        );
    }

    fn start(
        &mut self,
        rows: &[&StatRow],
        is_automatic: bool,
        (asked_at, asked): (f64, WallTime),
        load: Load<Outcome>,
    ) {
        for row in rows {
            self.entries.insert(
                row.storage_key.clone(),
                Entry { revision: row.revision.clone(), state: State::Running },
            );
        }
        let is_favorite = rows.first().is_some_and(|row| row.is_favorite);
        let rows = rows
            .iter()
            .map(|row| (row.storage_key.clone(), row.number, row.revision.clone()))
            .collect();
        self.running.push(Running { rows, is_automatic, is_favorite, asked_at, asked, load });
    }

    /// Keeps what a finished count found for its `rows`. A row pushed while it ran is being counted
    /// for its new head already; the older head's numbers do not replace that count.
    fn store(
        &mut self,
        rows: Vec<(String, u64, Option<String>)>,
        stats: &[(u64, DiffStat)],
        is_skipped: bool,
        failure: Option<&str>,
    ) {
        for (storage_key, number, revision) in rows {
            let is_superseded = self.entries.get(&storage_key).is_some_and(|entry| {
                entry.revision != revision && matches!(entry.state, State::Running)
            });
            if is_superseded {
                continue;
            }
            let stat = || {
                stats
                    .iter()
                    .find(|(reported, _)| *reported == number)
                    .map(|(_, stat)| *stat)
                    .unwrap_or_default()
            };
            let state = match failure {
                Some(message) => State::Failed(message.to_owned()),
                None if is_skipped => State::Skipped(stat()),
                None => State::Done(stat()),
            };
            self.entries.insert(storage_key, Entry { revision, state });
        }
    }
}

/// Why a row has no line counts yet. `was_asked`: the platform answered without them.
fn why(row: &StatRow, was_asked: bool) -> String {
    let text = match row.kind {
        ProviderKind::AzureDevOps => {
            "Azure DevOps doesn't report line counts; counting reads the changed files once and is reused when you open the pull request."
        }
        ProviderKind::GitLab if was_asked => {
            "GitLab has not worked out the changes of this merge request yet."
        }
        ProviderKind::GitLab => {
            "Without a token GitLab allows only a few GraphQL requests an hour, so lines are counted when you ask: one request for every listed merge request of this project."
        }
        ProviderKind::GitHub => {
            "GitHub lists a repository's pull requests without line counts; counting asks for this pull request once."
        }
        ProviderKind::GitBucket => {
            "GitBucket doesn't report line counts; counting fetches the pull request's commits once and is reused when you open it."
        }
    };
    text.to_owned()
}

/// Counts the rows on screen that need it, unless the window is not visible (then they wait, still
/// shown as counting). `project_rows` gives every loaded row of a row's repository, which a
/// batching platform counts together.
pub fn want<'a>(
    services: &mut Services,
    visible: impl IntoIterator<Item = &'a StatRow>,
    project_rows: impl Fn(&StatRow) -> Vec<StatRow>,
) {
    let is_visible =
        services.background.ctx().input(|input| platform::is_window_visible(input.viewport()));
    if !is_visible {
        return;
    }
    for row in visible {
        if !services.diff_stats.is_due(row) || !services.diff_stats.has_room(row) {
            continue;
        }
        match plan(row) {
            Plan::Batch => start_batch(services, row, &project_rows(row), true),
            Plan::PerPullRequest => start_single(services, row, false),
            Plan::OnRequest => {}
        }
    }
}

/// The user asked to count `row` ("Count lines"): never paused, also after a failure.
pub fn count(
    services: &mut Services,
    row: &StatRow,
    project_rows: impl Fn(&StatRow) -> Vec<StatRow>,
) {
    if services.diff_stats.is_running(row) {
        return;
    }
    match row.kind {
        ProviderKind::GitLab => start_batch(services, row, &project_rows(row), false),
        ProviderKind::AzureDevOps | ProviderKind::GitHub | ProviderKind::GitBucket => {
            start_single(services, row, true);
        }
    }
}

/// One request for `row` and every other row of its project that has no counts yet.
fn start_batch(
    services: &mut Services,
    row: &StatRow,
    project_rows: &[StatRow],
    is_automatic: bool,
) {
    let Some(provider) = services.provider(&row.connection_id) else {
        return;
    };
    let mut rows: Vec<&StatRow> = vec![row];
    rows.extend(
        project_rows
            .iter()
            .filter(|other| other.number != row.number && services.diff_stats.is_due(other)),
    );
    let numbers: Vec<u64> = rows.iter().map(|row| row.number).collect();
    let repository = row.repository_key.clone();
    let mut load = Load::Idle;
    load.start(
        &services.background,
        http::in_class(class(is_automatic), async move {
            Ok(Outcome::counted(provider.diff_stats(&repository, &numbers).await?))
        }),
    );
    let asked = (services.now(), services.wall_now());
    services.diff_stats.start(&rows, is_automatic, asked, load);
}

/// One pull request. Azure DevOps and GitBucket count from git (see the module docs); `force` (the user asked)
/// and a favorite prepare the mirror whatever the size, without asking for the files first.
fn start_single(services: &mut Services, row: &StatRow, force: bool) {
    let Some(provider) = services.provider(&row.connection_id) else {
        return;
    };
    let mirrors = services.mirrors.clone();
    let task_row = row.clone();
    let whatever_the_size = force || row.is_favorite;
    let mut load = Load::Idle;
    load.start(
        &services.background,
        http::in_class(class(!force), async move {
            if matches!(task_row.kind, ProviderKind::AzureDevOps | ProviderKind::GitBucket) {
                count_from_git(provider.as_ref(), &mirrors, &task_row, whatever_the_size).await
            } else {
                Ok(Outcome::counted(
                    provider.diff_stats(&task_row.repository_key, &[task_row.number]).await?,
                ))
            }
        }),
    );
    let asked = (services.now(), services.wall_now());
    services.diff_stats.start(&[row], !force, asked, load);
}

/// Counts nobody asked for wait behind everything else at the host's gate; "Count lines" is a
/// click.
fn class(is_automatic: bool) -> Class {
    if is_automatic { Class::Background } else { Class::User }
}

async fn count_from_git(
    provider: &dyn Provider,
    mirrors: &MirrorRegistry,
    row: &StatRow,
    whatever_the_size: bool,
) -> Result<Outcome, ProviderError> {
    let number = row.number;
    let mut stat = row.listed;
    if !whatever_the_size && stat.files.is_none() {
        let reported = provider.diff_stats(&row.repository_key, &[number]).await?;
        stat = reported
            .into_iter()
            .find(|(reported, _)| *reported == number)
            .map_or(stat, |(_, reported)| reported.or(stat));
    }
    if let (Some(target), Some(head)) = (&row.target_sha, &row.head_sha) {
        let remote = provider.git_remote(&row.repository_key).await?;
        if let Some(git) = mirrors.existing(&remote).await?
            && let Some(files) = git.local_changed_files(target, head).await?
        {
            return Ok(Outcome::counted(vec![(number, totals(&files))]));
        }
    }
    if !whatever_the_size && stat.files.is_none_or(|files| files > AUTO_COUNT_FILES) {
        return Ok(Outcome { stats: vec![(number, stat)], prepared: None, is_skipped: true });
    }
    let prepared = prepare(provider, mirrors, row).await?;
    Ok(Outcome {
        stats: vec![(number, totals(&prepared.files))],
        prepared: Some(prepared),
        is_skipped: false,
    })
}

/// What the pull request's page does before its Files tab shows: the commits ([`prepare_commits`]),
/// and the detailed file list, whose line counts download the changed blobs. Nothing shows the
/// counts on the way, so none is published.
async fn prepare(
    provider: &dyn Provider,
    mirrors: &MirrorRegistry,
    row: &StatRow,
) -> Result<Prepared, ProviderError> {
    let detail = provider.pull_request(&row.repository_key, row.number).await?;
    let Commits { detail, git, merge_base } =
        prepare_commits(detail, provider, mirrors, row).await?;
    let files = git.changed_files_detailed(&merge_base, &detail.head_sha, &|_| {}).await?;
    let key = PullRequestKey {
        connection_id: row.connection_id.clone(),
        repository_key: row.repository_key.clone(),
        number: row.number,
    };
    Ok(Prepared { key, detail, files: Arc::new(files) })
}

/// The detail, and the mirror with both commits and their merge base: what the page waits for
/// before it lists the files.
struct Commits {
    detail: PullRequestDetail,
    git: Arc<GitMirror>,
    merge_base: String,
}

async fn prepare_commits(
    detail: PullRequestDetail,
    provider: &dyn Provider,
    mirrors: &MirrorRegistry,
    row: &StatRow,
) -> Result<Commits, ProviderError> {
    let remote = provider.git_remote(&row.repository_key).await?;
    let local_refs: Vec<String> =
        detail.git_fetch_refs.iter().map(|name| review_git::local_ref_name(name)).collect();
    let usage = MirrorUse {
        connection_id: &row.connection_id,
        pull_request: &row.storage_key,
        local_refs: &local_refs,
    };
    let git = mirrors.open(&remote, &usage).await?;
    git.ensure_commits(&detail.git_fetch_refs, &[&detail.target_sha, &detail.head_sha], &|_| {})
        .await?;
    let merge_base = git.merge_base(&detail.target_sha, &detail.head_sha).await?;
    Ok(Commits { detail, git, merge_base })
}

/// The git part of a pull request's page, made ready ahead of the click for `detail`, read
/// ahead already: the commits in the mirror, and for small pull requests the counted file list
/// (the tree-only list tells, from the mirror), whose few blobs download quickly; larger ones
/// leave their blobs to the page and answer `None`.
pub async fn warm(
    detail: PullRequestDetail,
    provider: &dyn Provider,
    mirrors: &MirrorRegistry,
    row: &StatRow,
) -> Result<Option<Arc<Vec<ChangedFile>>>, ProviderError> {
    let Commits { detail, git, merge_base } =
        prepare_commits(detail, provider, mirrors, row).await?;
    let changed = git.changed_files_fast(&merge_base, &detail.head_sha).await?;
    if changed.len() as u64 > AUTO_COUNT_FILES {
        return Ok(None);
    }
    let files = git.changed_files_detailed(&merge_base, &detail.head_sha, &|_| {}).await?;
    Ok(Some(Arc::new(files)))
}

fn totals(files: &[ChangedFile]) -> DiffStat {
    let lines = LineCounts {
        added: files.iter().filter_map(|file| file.additions).map(u64::from).sum(),
        deleted: files.iter().filter_map(|file| file.deletions).map(u64::from).sum(),
    };
    DiffStat { lines: Some(lines), files: Some(files.len() as u64) }
}

/// Moves finished counts in; what was prepared for a pull request's page goes into the page cache,
/// stamped with when it was asked for and with the user's writes the host may not show yet
/// applied, so a detail read before a write never undoes it there. The detail reaches the lists
/// first, as the host answered it (module doc).
pub fn poll(services: &mut Services) {
    let now = services.now();
    let Services { diff_stats, cache, writes, lists, .. } = services;
    let mut index = 0;
    while index < diff_stats.running.len() {
        let Some(result) = diff_stats.running[index].load.take_finished() else {
            index += 1;
            continue;
        };
        let Running { rows, asked_at, asked, .. } = diff_stats.running.swap_remove(index);
        let (stats, is_skipped, failure) = match result {
            Ok(Outcome { stats, prepared, is_skipped }) => {
                if let Some(Prepared { key, mut detail, files }) = prepared {
                    lists.learn_detail(&key, detail_row(&detail), DetailBy::ReadAhead, asked);
                    writes.settle_detail(&key, &mut detail, Answer::Host { asked_at }, now);
                    let part = |name: &str| pull_request_part(&key.storage_key(), name);
                    cache.put_answer(&part("detail"), detail, asked_at, now);
                    cache.put_answer(&part("files"), files, asked_at, now);
                }
                (stats, is_skipped, None)
            }
            Err(message) => (Vec::new(), false, Some(message)),
        };
        diff_stats.store(rows, &stats, is_skipped, failure.as_deref());
    }
}

/// How full the size column's bar is for `total` changed lines: logarithmic, so a one-line fix
/// still shows and everything from 5,000 lines on fills it.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "a fraction of the bar's width: the line count only needs f64 precision, the result \
              is in 0..=1"
)]
pub fn bar_fraction(total: u64) -> f32 {
    ((total as f64 + 1.0).log10() / 5001f64.log10()).min(1.0) as f32
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    /// When the tests' counts are asked, on egui's clock and on the wall clock.
    const ASKED: (f64, WallTime) = (0.0, WallTime::from_unix_millis(0));

    /// How a count of a row arrives.
    #[derive(Clone, Copy)]
    enum Arrival<'a> {
        Done(DiffStat),
        Skipped(DiffStat),
        Failed(&'a str),
    }

    /// `row`'s count starts and arrives as `how` says, the way a finished count lands.
    fn arrived(stats: &mut DiffStats, row: &StatRow, how: Arrival<'_>) {
        stats.start(&[row], true, ASKED, Load::Idle);
        let (stat, is_skipped, failure) = match how {
            Arrival::Done(stat) => (stat, false, None),
            Arrival::Skipped(stat) => (stat, true, None),
            Arrival::Failed(message) => (DiffStat::default(), false, Some(message)),
        };
        let rows = vec![(row.storage_key.clone(), row.number, row.revision.clone())];
        stats.store(rows, &[(row.number, stat)], is_skipped, failure);
    }

    fn row(kind: ProviderKind, has_token: bool, listed: DiffStat) -> StatRow {
        StatRow {
            connection_id: "c".into(),
            kind,
            has_token,
            is_favorite: false,
            repository_key: "group/app".into(),
            number: 7,
            storage_key: "c|group/app|7".into(),
            revision: Some("head1".into()),
            updated: Some(UPDATED.into()),
            head_sha: Some("head1".into()),
            target_sha: None,
            listed,
        }
    }

    /// The update time of [`row`], in the form a revision takes.
    const UPDATED: &str = "1700000000000000000";

    /// [`row`] as a search lists it on a host that names neither its head nor its line counts.
    fn headless(kind: ProviderKind) -> StatRow {
        let listed = row(kind, true, DiffStat::default());
        StatRow { revision: Some(UPDATED.into()), head_sha: None, ..listed }
    }

    /// Regression (prl-units-tidy-fix3, point 7): a row listed without a head and without line
    /// counts was counted under its update time, and once its repository's listing named its head,
    /// counted again under the head: two reads of one pull request. A count kept under the update
    /// time answers for the row with its head while the update time stands; a new update time asks
    /// again.
    #[test]
    fn a_count_kept_under_the_update_time_answers_once_the_row_has_a_head() {
        let mut stats = DiffStats::default();
        let listed = headless(ProviderKind::GitHub);
        let favorite = StatRow { is_favorite: true, ..listed };
        assert!(stats.is_due(&favorite));
        arrived(&mut stats, &favorite, Arrival::Done(DiffStat::new(5, 1, 2)));

        let with_head =
            StatRow { is_favorite: true, ..row(ProviderKind::GitHub, true, DiffStat::default()) };
        assert_eq!(stats.shown(&with_head), Shown::Counted(DiffStat::new(5, 1, 2)));
        assert!(!stats.is_due(&with_head), "the same pull request is not counted again");
        let updated = StatRow { updated: Some("1700000000000000001".into()), ..with_head };
        assert!(stats.is_due(&updated), "a later update time asks again");
    }

    /// Regression (closing review of prl-units-tidy, entry 6): nothing pinned that a count kept
    /// for a row without a head and without an update time (Azure DevOps lists none) stays out of
    /// the rule above: kept under no revision, it would answer for every head the row names later.
    /// The row is counted again once its head is known.
    #[test]
    fn a_count_kept_without_a_head_or_an_update_time_never_answers_for_a_head() {
        let mut stats = DiffStats::default();
        let listed = row(ProviderKind::AzureDevOps, true, DiffStat::default());
        let azure =
            StatRow { is_favorite: true, revision: None, updated: None, head_sha: None, ..listed };
        arrived(&mut stats, &azure, Arrival::Done(DiffStat::new(5, 1, 2)));

        let with_head =
            StatRow { revision: Some("head1".into()), head_sha: Some("head1".into()), ..azure };
        assert!(stats.is_due(&with_head), "counted again once its head is known");
        assert_ne!(stats.shown(&with_head), Shown::Counted(DiffStat::new(5, 1, 2)));
    }

    #[test]
    fn the_bar_grows_logarithmically_and_fills_at_5000_lines() {
        assert_eq!(bar_fraction(0), 0.0);
        assert!((bar_fraction(5000) - 1.0).abs() < 1e-6);
        assert_eq!(bar_fraction(80_000), 1.0, "never more than the track");
        let one = bar_fraction(1);
        assert!(one > 0.05 && one < 0.1, "a one-line change still shows: {one}");
        assert!(bar_fraction(1552) > bar_fraction(50), "more lines, a longer bar");
        assert!((bar_fraction(1552) - 0.863).abs() < 0.01, "{}", bar_fraction(1552));
    }

    #[test]
    fn listed_counts_show_at_once_and_others_follow_the_platforms_plan() {
        let stats = DiffStats::default();
        let listed = DiffStat::new(10, 2, 3);
        assert_eq!(stats.shown(&row(ProviderKind::GitHub, true, listed)), Shown::Counted(listed));
        assert!(!stats.is_due(&row(ProviderKind::GitHub, true, listed)), "nothing to ask");
        assert_eq!(
            stats.shown(&row(ProviderKind::GitLab, true, DiffStat::default())),
            Shown::Counting,
            "a token batches on its own"
        );
        assert!(matches!(
            stats.shown(&row(ProviderKind::GitLab, false, DiffStat::default())),
            Shown::Uncounted { files: None, .. }
        ));
        assert!(matches!(
            stats.shown(&row(ProviderKind::GitHub, true, DiffStat::default())),
            Shown::Uncounted { .. }
        ));
        assert_eq!(
            stats.shown(&row(ProviderKind::AzureDevOps, false, DiffStat::default())),
            Shown::Counting,
            "a mirror may count for free"
        );
    }

    #[test]
    fn counts_are_kept_per_revision() {
        let mut stats = DiffStats::default();
        let counted = row(ProviderKind::GitLab, true, DiffStat::default());
        arrived(&mut stats, &counted, Arrival::Done(DiffStat::new(5, 1, 2)));
        assert_eq!(stats.shown(&counted), Shown::Counted(DiffStat::new(5, 1, 2)));
        assert!(!stats.is_due(&counted), "an unchanged pull request is not asked again");
        let pushed = StatRow { revision: Some("head2".into()), ..counted.clone() };
        assert_eq!(stats.shown(&pushed), Shown::Counting, "a new head never shows the old numbers");
        assert!(stats.is_due(&pushed));

        let files_only = StatRow { kind: ProviderKind::AzureDevOps, ..counted };
        let forty_files = DiffStat { lines: None, files: Some(40) };
        arrived(&mut stats, &files_only, Arrival::Skipped(forty_files));
        assert!(
            matches!(stats.shown(&files_only), Shown::Uncounted { files: Some(40), .. }),
            "too many files to count on its own"
        );
        assert!(!stats.is_due(&files_only), "a large pull request waits for Count lines");
        arrived(&mut stats, &files_only, Arrival::Failed("offline"));
        assert!(
            matches!(stats.shown(&files_only), Shown::Uncounted { why, .. } if why.contains("offline"))
        );
        assert!(!stats.is_due(&files_only), "a failure is not retried on its own");
    }

    /// Pushed while the old head was counted: the old head's answer leaves the new count running,
    /// so the row neither starts a second count nor offers "Count lines" meanwhile.
    #[test]
    fn a_count_of_the_old_head_leaves_the_new_heads_count_running() {
        let mut stats = DiffStats::default();
        let old = row(ProviderKind::GitLab, true, DiffStat::default());
        let pushed = StatRow { revision: Some("head2".into()), ..old.clone() };
        let rows =
            |row: &StatRow| vec![(row.storage_key.clone(), row.number, row.revision.clone())];
        stats.start(&[&old], true, ASKED, Load::Idle);
        stats.start(&[&pushed], true, ASKED, Load::Idle);
        stats.store(rows(&old), &[(7, DiffStat::new(5, 1, 2))], false, None);
        assert!(stats.is_running(&pushed));
        assert!(!stats.is_due(&pushed), "no second count for the new head");
        stats.store(rows(&pushed), &[(7, DiffStat::new(9, 3, 4))], false, None);
        assert_eq!(stats.shown(&pushed), Shown::Counted(DiffStat::new(9, 3, 4)));
    }

    fn favorite(kind: ProviderKind, has_token: bool) -> StatRow {
        StatRow { is_favorite: true, ..row(kind, has_token, DiffStat::default()) }
    }

    #[test]
    fn favorites_are_counted_on_their_own_whatever_their_size() {
        let mut stats = DiffStats::default();
        assert_eq!(
            stats.shown(&favorite(ProviderKind::GitLab, false)),
            Shown::Counting,
            "one request for the project, even without a token"
        );
        assert_eq!(plan(&favorite(ProviderKind::GitLab, false)), Plan::Batch);
        assert_eq!(
            stats.shown(&favorite(ProviderKind::GitHub, false)),
            Shown::Counting,
            "a REST row is asked for on its own"
        );
        assert_eq!(plan(&favorite(ProviderKind::GitHub, true)), Plan::PerPullRequest);
        assert_eq!(plan(&favorite(ProviderKind::AzureDevOps, true)), Plan::PerPullRequest);

        // Skipped as too large before the repository was starred: a favorite asks again, once.
        let large = favorite(ProviderKind::AzureDevOps, true);
        let forty_files = DiffStat { lines: None, files: Some(40) };
        arrived(&mut stats, &large, Arrival::Skipped(forty_files));
        assert!(stats.is_due(&large), "a favorite's lines are counted whatever the size");
        assert!(
            !stats.is_due(&StatRow { is_favorite: false, ..large.clone() }),
            "other rows keep Count lines"
        );
        arrived(&mut stats, &large, Arrival::Done(forty_files));
        assert!(!stats.is_due(&large), "a platform that reported no lines is not asked again");
    }

    #[test]
    fn favorites_never_take_every_automatic_count() {
        let mut stats = DiffStats::default();
        let other = row(ProviderKind::AzureDevOps, true, DiffStat::default());
        let starred = favorite(ProviderKind::AzureDevOps, true);
        let running = |is_automatic: bool, is_favorite: bool| Running {
            rows: Vec::new(),
            is_automatic,
            is_favorite,
            asked_at: ASKED.0,
            asked: ASKED.1,
            load: Load::Idle,
        };
        stats.running.extend([running(true, true), running(true, true)]);
        assert!(!stats.has_room(&starred), "favorites hold at most two counts");
        assert!(stats.has_room(&other), "the other cards keep theirs");
        stats.running.push(running(false, false));
        assert!(stats.has_room(&other), "a count the user asked for takes no automatic place");
        stats.running.extend([running(true, false), running(true, false)]);
        assert!(!stats.has_room(&other), "four automatic counts at most");
        stats.running.clear();
        stats.running.extend([running(true, false), running(true, false), running(true, false)]);
        assert!(stats.has_room(&starred), "a favorite still finds the last place");
    }

    /// The host lists pull request 1 of `acme/app` open, in one unit.
    struct Listing;

    #[async_trait::async_trait]
    impl cv_testkit::provider::Script for Listing {
        async fn load_unit(
            &self,
            _request: &review_core::listing::UnitRequest,
        ) -> review_core::Result<review_core::listing::UnitRows> {
            let row = cv_testkit::samples::summary("acme/app", 1);
            Ok(review_core::listing::UnitRows::full(vec![row]))
        }
    }

    /// Regression (review of prl-row-status round b, entry 2): a detail a count prepared went into
    /// the page cache, fresh, without reaching the lists; a page opened over it asked none, so the
    /// lists showed the row open after the page showed it merged. The count's detail reaches the
    /// lists where it lands, as the read-ahead's, read by nobody.
    #[test]
    fn a_counted_detail_reaches_the_lists() {
        use cv_runtime::lists::{Lease, ListKey, policy::SHOWN};
        use review_core::listing::{Keep, Listed};
        use review_core::{Connection, PullRequestScope, PullRequestState, StateFilter};

        let dir = cv_testkit::ScratchDir::new("diff-stats-counted-detail");
        let ctx = egui::Context::default();
        let factory = |_: Connection, _| {
            let provider: Arc<dyn Provider> = Arc::new(cv_testkit::provider::Scripted(Listing));
            provider
        };
        let mut services = Services::new(ctx.clone(), dir.app_paths(), factory);
        let connection = Connection {
            token: Some("scripted".into()),
            ..cv_testkit::samples::connection("az", ProviderKind::AzureDevOps, "http://127.0.0.1:9")
        };
        services.connections.upsert(connection).expect("the test profile keeps tokens");
        let clock =
            cv_testkit::clock::ManualClock::new(WallTime::from_unix_millis(1_700_000_000_000));
        services.set_clock(Arc::new(clock.clone()));
        let key = PullRequestKey {
            connection_id: "az".into(),
            repository_key: "acme/app".into(),
            number: 1,
        };
        let list = ListKey {
            connection: services.lists.stamp("az").expect("a stored connection"),
            scope: PullRequestScope::Visible,
            state: StateFilter::Open,
            repository: None,
        };
        let units = vec![cv_testkit::provider::unit("mine:open")];
        services.lists.set_recipe(&list, Listed { units, keep: Keep::All, awaits: Vec::new() });
        let lease = Lease { key: list, class: SHOWN, repositories: Vec::new() };
        cv_testkit::poll_until("the listing", || {
            services.lists.set_leases("page", vec![lease.clone()]);
            services.end_frame(&ctx);
            services.lists.row(&key).is_some()
        });

        // The host merged it since; the count prepares the page over its detail.
        clock.advance(Duration::from_secs(5));
        let summary = cv_testkit::samples::summary("acme/app", 1);
        let merged = PullRequestSummary { state: PullRequestState::Merged, ..summary.clone() };
        let detail =
            PullRequestDetail { summary: merged, ..cv_testkit::samples::detail("acme/app", 1) };
        let prepared = Prepared { key: key.clone(), detail, files: Arc::new(Vec::new()) };
        let outcome = Outcome { stats: Vec::new(), prepared: Some(prepared), is_skipped: false };
        let mut load = Load::Idle;
        load.start(&services.background, async move { Ok(outcome) });
        let row =
            StatRow::new("az", ProviderKind::AzureDevOps, true, false, key.storage_key(), &summary);
        let asked = (services.now(), services.wall_now());
        services.diff_stats.start(&[&row], true, asked, load);
        cv_testkit::poll_until("the count", || services.background.running() == 0);
        poll(&mut services);

        let held = services.lists.row(&key).expect("listed");
        assert_eq!(held.state, PullRequestState::Merged, "the lists learned the counted detail");
        assert_eq!(services.lists.detail_reader(&key), Some(DetailBy::ReadAhead), "read by nobody");
    }
}
