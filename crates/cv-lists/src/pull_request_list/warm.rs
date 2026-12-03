//! Reads ahead the pages of the pull requests around the row the pointer rests on in the list
//! (`list_rows::dwell` tells which): that row and the one painted above and below it, each as deep
//! as an open of it is likely ([`Interest::depth`]):
//! - [`Depth::Meta`]: the detail (description, reviewers, all the header shows) and the web images
//!   its description shows (`ImageStore::fetch_ahead`, kept in memory for a while only).
//! - [`Depth::Full`]: that, then the mirror with both commits and their merge base, and for small
//!   pull requests the counted file list ([`diff_stats::warm`]).
//!
//! The page a click then opens seeds its detail (and files) from the page cache and finds the
//! commits in the mirror. A detail still on its way when the click lands is not sent twice: the
//! page's identical request joins it in the HTTP layer (`review_core::http`, unless a write of
//! the user's landed meanwhile). Read-ahead asks in [`Class::Background`], so clicks, shown cards
//! and the rows' checks go first at the host's gate; a click that joins a read raises it.
//!
//! Each row read costs its detail (two requests on GitHub, one on Azure DevOps, three on GitLab
//! plus its project), its images, and at full depth one git fetch and for small pull requests one
//! of their blobs, all spent on rows that may never be opened. So only rows of connections with a
//! token are read, while the window is visible, at most [`READING`] at once: the rows of a rest
//! that find no free place wait, replaced by those of the next rest. A row is read once per state
//! and depth ([`ReadAt`]: its update time where it carries one, else its head commit; a deeper
//! read later adds the git part), and its detail not while the page cache holds one fresh that
//! names the row's listed state ([`ReadAt::is_named_by`]). Answers
//! go in stamped with the time their request left, so they never replace the newer detail the
//! page put there itself (one after a merge, say; see [`cv_runtime::cache::page_cache`]), and the
//! user's writes the host may not show yet apply to the detail first.
//!
//! A detail that lands also reaches the lists (`Lists::learn_detail`, as [`DetailBy::ReadAhead`],
//! with the wall time its request left), before the user's writes settle on it: a merge read here
//! leaves the open lists without a list request, and a page opened over it shows what the lists
//! show. Nobody saw it, so a row it changed is marked like a listing's change, unless the pointer
//! rests on it (the card follows the rested row, `queries/view.rs`). The page polls the reads
//! before its cards sync, so a landed detail shows in the same frame. A detail read from the page
//! cache feeds nothing: every detail in it was fed when it landed, by its reader: the pull request
//! page (`list_feed.rs` in `cv-pr-session`), this read-ahead, a line count (`diff_stats::poll`,
//! polled beside it) or a browser link's access check (`links::link_access` in `cv-shell`). A page
//! that opens over a fresh read-ahead detail asks none, and tells the lists the page showed its row
//! (`Lists::seen_on_page`).

use std::collections::HashMap;
use std::sync::Arc;

use cv_base::platform::is_window_visible;
use cv_pr_session::images::description_targets;
use cv_runtime::cache::page_cache::pull_request_part;
use cv_runtime::lists::{DetailBy, detail_row};
use cv_runtime::load::Load;
use cv_runtime::route::PullRequestKey;
use cv_services::Services;
use cv_services::diff_stats::{self, StatRow};
use cv_services::writes::Answer;
use review_core::http::{self, Class};
use review_core::{PullRequestDetail, PullRequestState, Timestamp, WallTime};
use review_git::ChangedFile;

use super::interest::{Depth, Interest};

/// Pull requests read at once: the rested row and its two neighbours.
pub(crate) const READING: usize = 3;

/// A painted row and how likely the user opens it.
#[derive(Debug, Clone)]
pub(crate) struct AheadRow {
    pub row: StatRow,
    /// The host's update time of the row as listed, where it carries one.
    pub updated_at: Option<Timestamp>,
    pub interest: Interest,
}

/// What a read of a row holds for: the host's update time where the row carries one (a push
/// moves it, and a GitHub search row names no head), else its head commit (Azure DevOps rows carry
/// no update time). Not the row's revision: a head a detail planted on a search row stays through
/// later search answers, so a pushed row would never be read again.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ReadAt {
    Updated(Timestamp),
    Head(Option<String>),
}

impl ReadAt {
    /// What `ahead` is listed at.
    fn of(ahead: &AheadRow) -> Self {
        ahead.updated_at.map_or_else(|| Self::Head(ahead.row.revision.clone()), Self::Updated)
    }

    /// What a landed `detail` names.
    fn of_detail(detail: &PullRequestDetail) -> Self {
        let updated_at = detail.summary.updated_at;
        updated_at.map_or_else(|| Self::Head(Some(detail.head_sha.clone())), Self::Updated)
    }

    /// Whether `detail` holds for a row listed at this state: it names this update time or a
    /// later one, or this head. A row without a head takes any detail.
    fn is_named_by(&self, detail: &PullRequestDetail) -> bool {
        match self {
            Self::Updated(at) => detail.summary.updated_at.is_some_and(|named| named >= *at),
            Self::Head(head) => head.as_ref().is_none_or(|head| *head == detail.head_sha),
        }
    }
}

/// How far a row was read: what its read was planned under, what its landed detail named, and
/// the depth. A row listed at either is read.
struct Read {
    planned: ReadAt,
    landed: Option<ReadAt>,
    depth: Depth,
}

/// What a read is waiting for.
enum Stage {
    /// Boxed: a detail is large, and most reads end with it.
    Detail(Box<Load<PullRequestDetail>>),
    Git(Load<Option<Arc<Vec<ChangedFile>>>>),
}

/// One pull request being read ahead: what the read carries, and what it waits for now.
struct Reading {
    ask: Ask,
    stage: Stage,
}

/// What a read carries through its stages: the row, what it was planned under, and when its detail
/// was asked for: [`Services::now`] for the page cache, the wall clock for the lists.
struct Ask {
    row: StatRow,
    at: ReadAt,
    /// What the landed detail named, once it landed.
    landed: Option<ReadAt>,
    depth: Depth,
    asked_at: f64,
    asked: WallTime,
}

#[derive(Default)]
pub(crate) struct Warming {
    reading: Vec<Reading>,
    /// Rows of the last rest that found no free place, likeliest first.
    waiting: Vec<(StatRow, ReadAt, Depth)>,
    /// How far each row was read, by storage key.
    read: HashMap<String, Read>,
}

impl Warming {
    /// The pointer rests on `rows[rested]`, if anywhere: reads it and its neighbours as deep as
    /// their interest asks, or lets them wait for a free place.
    pub(crate) fn rest(
        &mut self,
        services: &mut Services,
        rows: &[AheadRow],
        rested: Option<usize>,
    ) {
        let is_visible =
            services.background.ctx().input(|input| is_window_visible(input.viewport()));
        let Some(rested) = rested.filter(|_| is_visible) else {
            return;
        };
        // Who the user is decides how likely they open a row: known from the next rest on. Not
        // asked before a rest, so a list alone costs no request for it.
        if let Some(ahead) = rows.get(rested) {
            services.identities.ask(&ahead.row.connection_id);
        }
        let around = [Some(rested), rested.checked_sub(1), rested.checked_add(1)];
        let planned: Vec<(StatRow, ReadAt, Depth)> = around
            .into_iter()
            .flatten()
            .filter_map(|place| rows.get(place).map(|ahead| (place, ahead)))
            .map(|(place, ahead)| {
                (ahead.row.clone(), ReadAt::of(ahead), ahead.interest.depth(place == rested))
            })
            .filter(|(row, at, depth)| self.is_wanted(services, row, at, *depth))
            .collect();
        self.waiting = planned;
        self.start_waiting(services);
    }

    /// Moves finished reads into the page cache (and their counts into the size column), starts
    /// the git part of a read that goes that deep, then the rows that waited.
    pub(crate) fn poll(&mut self, services: &mut Services) {
        let mut index = 0;
        while index < self.reading.len() {
            let reading = &mut self.reading[index];
            let is_done = match &mut reading.stage {
                Stage::Detail(load) => load.poll(),
                Stage::Git(load) => load.poll(),
            };
            if !is_done {
                index += 1;
                continue;
            }
            let reading = self.reading.swap_remove(index);
            if let Some(next) = self.land(services, reading) {
                self.reading.push(next);
            }
        }
        self.start_waiting(services);
    }

    /// Whether `row`, listed `at`, is to be read to `depth`: not read that deep for that state yet
    /// (the one its read was planned under or the one its detail named), not read now, and not
    /// prepared by a count of its lines.
    fn is_wanted(&self, services: &Services, row: &StatRow, at: &ReadAt, depth: Depth) -> bool {
        let is_read = self.read.get(&row.storage_key).is_some_and(|read| {
            (read.planned == *at || read.landed.as_ref() == Some(at)) && read.depth >= depth
        });
        let is_reading =
            self.reading.iter().any(|reading| reading.ask.row.storage_key == row.storage_key);
        depth > Depth::Nothing
            && row.has_token
            && !is_read
            && !is_reading
            // A count of the row prepares its page already.
            && !services.diff_stats.is_running(row)
    }

    fn start_waiting(&mut self, services: &mut Services) {
        while self.reading.len() < READING && !self.waiting.is_empty() {
            let (row, at, depth) = self.waiting.remove(0);
            let storage_key = row.storage_key.clone();
            match start(services, row, at.clone(), depth) {
                Some(reading) => self.reading.push(reading),
                // Read from the page cache at once (or its connection is gone).
                None => {
                    self.read.insert(storage_key, Read { planned: at, landed: None, depth });
                }
            }
        }
    }

    /// Puts what `reading` brought where the page finds it; returns the read's git part when it
    /// goes that deep and its detail just came. A failure is not retried by resting again: the
    /// page the click opens shows it, with Retry.
    fn land(&mut self, services: &mut Services, reading: Reading) -> Option<Reading> {
        let Reading { ask: Ask { row, at, mut landed, depth, asked_at, asked }, stage } = reading;
        let key = key_of(&row);
        let now = services.now();
        match stage {
            Stage::Detail(load) => {
                if let Load::Ready(mut detail) = *load {
                    // As the host answered it, before the user's writes settle on it.
                    let learned = detail_row(&detail);
                    services.lists.learn_detail(&key, learned, DetailBy::ReadAhead, asked);
                    landed = Some(ReadAt::of_detail(&detail));
                    let answer = Answer::Host { asked_at };
                    services.writes.settle_detail(&key, &mut detail, answer, now);
                    let part = pull_request_part(&row.storage_key, "detail");
                    services.cache.put_answer(&part, detail.clone(), asked_at, now);
                    read_images(services, &row, &detail);
                    if depth == Depth::Full && detail.summary.state == PullRequestState::Open {
                        let row = counted_as(services, &key, row, &detail);
                        let ask = Ask { row, at, landed, depth, asked_at, asked };
                        return start_git(services, ask, detail);
                    }
                }
            }
            Stage::Git(Load::Ready(Some(files))) => {
                services.diff_stats.counted(&row, &files);
                let part = pull_request_part(&row.storage_key, "files");
                services.cache.put_answer(&part, files, asked_at, now);
            }
            Stage::Git(_) => {}
        }
        self.read.insert(row.storage_key.clone(), Read { planned: at, landed, depth });
        None
    }
}

#[cfg(test)]
impl Warming {
    /// The row the git part of the read of `storage_key` counts for, while it runs.
    pub(super) fn git_row_for_test(&self, storage_key: &str) -> Option<&StatRow> {
        self.reading.iter().find_map(|reading| {
            let is_git = matches!(reading.stage, Stage::Git(_));
            let row = &reading.ask.row;
            (is_git && row.storage_key == storage_key).then_some(row)
        })
    }

    /// The row stored under `storage_key` waits for a free place.
    pub(super) fn is_waiting_for_test(&self, storage_key: &str) -> bool {
        self.waiting.iter().any(|(row, _, _)| row.storage_key == storage_key)
    }

    /// How deep the row stored under `storage_key` was read.
    pub(super) fn read_depth_for_test(&self, storage_key: &str) -> Option<Depth> {
        self.read.get(storage_key).map(|read| read.depth)
    }
}

/// Starts reading `row`, listed `at`, to `depth`: its detail, or, while the page cache has one
/// fresh that holds for `at` ([`ReadAt::is_named_by`]), its images and the git part straight away.
/// A fresh detail of an older state is a miss: the row is read again. `None` when nothing is left
/// to wait for.
fn start(services: &mut Services, row: StatRow, at: ReadAt, depth: Depth) -> Option<Reading> {
    let now = services.now();
    let asked = services.wall_now();
    let part = pull_request_part(&row.storage_key, "detail");
    let cached: Option<PullRequestDetail> =
        if services.cache.is_stale(&part, now) { None } else { services.cache.get(&part) };
    if let Some(detail) = cached.filter(|detail| at.is_named_by(detail)) {
        read_images(services, &row, &detail);
        if depth != Depth::Full || detail.summary.state != PullRequestState::Open {
            return None;
        }
        // A row started from `poll` waited since an earlier rest: a feeder (a link check, the pull
        // request page, a line count) may have planted this detail's head in the lists since, and
        // the count must go under the revision the card's row carries now; for a row of this
        // frame's rest it changes nothing.
        let row = counted_as(services, &key_of(&row), row, &detail);
        let ask = Ask { row, at, landed: None, depth, asked_at: now, asked };
        return start_git(services, ask, detail);
    }
    let provider = services.provider(&row.connection_id)?;
    let (repository, number) = (row.repository_key.clone(), row.number);
    let mut load = Load::Idle;
    load.start(
        &services.background,
        http::in_class(Class::Background, async move {
            provider.pull_request(&repository, number).await
        }),
    );
    let ask = Ask { row, at, landed: None, depth, asked_at: now, asked };
    Some(Reading { ask, stage: Stage::Detail(Box::new(load)) })
}

/// The row a landed `detail` of `key` is counted for: with the commits the detail names once the
/// lists took them, so the count is the row's; else the row as listed (the lists refused the
/// detail, or no longer hold the row).
pub(super) fn counted_as(
    services: &Services,
    key: &PullRequestKey,
    row: StatRow,
    detail: &PullRequestDetail,
) -> StatRow {
    let is_taken = services
        .lists
        .row(key)
        .is_some_and(|held| held.head_sha.as_deref() == Some(detail.head_sha.as_str()));
    if !is_taken {
        return row;
    }
    StatRow {
        revision: Some(detail.head_sha.clone()),
        head_sha: Some(detail.head_sha.clone()),
        target_sha: Some(detail.target_sha.clone()),
        ..row
    }
}

/// The git part of the read `ask`: the commits of `detail` in the mirror, and a small pull
/// request's counted files.
fn start_git(services: &mut Services, ask: Ask, detail: PullRequestDetail) -> Option<Reading> {
    let provider = services.provider(&ask.row.connection_id)?;
    let mirrors = services.mirrors.clone();
    let task_row = ask.row.clone();
    let mut load = Load::Idle;
    load.start(
        &services.background,
        http::in_class(Class::Background, async move {
            diff_stats::warm(detail, provider.as_ref(), &mirrors, &task_row).await
        }),
    );
    Some(Reading { ask, stage: Stage::Git(load) })
}

/// Reads the web images of `detail`'s description ahead.
fn read_images(services: &mut Services, row: &StatRow, detail: &PullRequestDetail) {
    let Some(provider) = services.provider(&row.connection_id) else {
        return;
    };
    let targets =
        description_targets(services, &key_of(row), row.kind, provider, &detail.description);
    services.images.fetch_ahead(services.now(), targets);
}

/// The key of the pull request `row` shows.
pub(super) fn key_of(row: &StatRow) -> PullRequestKey {
    PullRequestKey {
        connection_id: row.connection_id.clone(),
        repository_key: row.repository_key.clone(),
        number: row.number,
    }
}
