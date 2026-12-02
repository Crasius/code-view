//! A pull request list read page by page (module doc of `units`, Walks and A pause): pages of
//! [`PAGE_ROWS`] by `$top` and `$skip` until a short or empty page, a full page that brings no new
//! pull request, or the unit's row limit; after a walk of more than one page that ended there, the
//! first page once more. A later request the gate refuses for a host's pause ends the walk with
//! what it read. The rows are kept once each and sorted newest created first.

use std::collections::HashSet;

use review_core::listing::{AnswerKind, Truncated, UnitRows};
use review_core::{ProviderError, PullRequestSummary};

use super::PAGE_ROWS;
use crate::client::Client;
use crate::dto::ValueList;
use crate::dto::pull_request::PullRequest;

/// What a walk read: its rows newest created first, whether more may follow (its last page was
/// full at the limit, a page brought no new pull request, rows past the limit were left, or a
/// pause ended it), and whether it lists the whole unit or, ended by a pause, only what it read.
pub(super) struct Read {
    pub(super) rows: Vec<PullRequestSummary>,
    pub(super) is_cut: bool,
    kind: AnswerKind,
}

impl Read {
    /// The unit's answer: every row, `Truncated` with no total when the walk was cut (the host
    /// names no total).
    pub(super) fn answer(self) -> UnitRows {
        let shown = self.rows.len();
        UnitRows {
            kind: self.kind,
            truncated: self.is_cut.then_some(Truncated { shown, total: None }),
            ..UnitRows::full(self.rows)
        }
    }
}

/// A walk that failed: the host's error, and whether its first request failed (only that one
/// may say an organization lacks the route).
#[derive(Debug)]
pub(super) struct Failed {
    pub(super) error: ProviderError,
    pub(super) is_first: bool,
}

impl From<Failed> for ProviderError {
    fn from(failed: Failed) -> Self {
        failed.error
    }
}

/// The pull requests of the list at `url` in `organization` that `query` asks for, at most
/// `limit` (a multiple of [`PAGE_ROWS`]; [`PAGE_ROWS`] reads one page).
pub(super) async fn walk(
    client: &Client,
    organization: &str,
    url: &str,
    query: &[(&'static str, String)],
    limit: usize,
) -> Result<Read, Failed> {
    let page = |skip: usize| {
        let mut query = query.to_vec();
        query.push(("$top", PAGE_ROWS.to_string()));
        query.push(("$skip", skip.to_string()));
        async move { client.list_page::<ValueList<PullRequest>>(url, &query).await }
    };
    let mut rows: Vec<PullRequest> = Vec::new();
    let mut known: HashSet<u64> = HashSet::new();
    let mut keep_new = |page: Vec<PullRequest>| {
        let before = rows.len();
        rows.extend(page.into_iter().filter(|row| known.insert(row.pull_request_id)));
        rows.len() > before
    };
    let (mut asked, mut pages) = (0, 0);
    let is_cut = loop {
        let received = match page(asked).await {
            Ok(answer) => answer.value,
            Err(error) => {
                return paused(error, pages).map(|()| partial(client, organization, &rows, limit));
            }
        };
        pages += 1;
        if received.is_empty() {
            // The list ended on the last full page (a count that is a multiple of a page).
            break false;
        }
        asked += received.len();
        let is_full = received.len() >= PAGE_ROWS;
        let is_new = keep_new(received);
        if is_full && !is_new && pages > 1 {
            // A host that ignored `$skip`, or a list that moved by a whole page: stop and say so.
            // A short page ends the list below, however many of its rows were known.
            return Ok(read(client, organization, &rows, limit, true));
        }
        if !is_full || asked >= limit {
            break is_full;
        }
    };
    if pages > 1 {
        match page(0).await {
            Ok(answer) => {
                keep_new(answer.value);
            }
            Err(error) => {
                return paused(error, pages).map(|()| partial(client, organization, &rows, limit));
            }
        }
    }
    Ok(read(client, organization, &rows, limit, is_cut))
}

/// Whether a walk that read `pages` pages ends with what it read after `error`: only when a later
/// request was refused for a pause, by the gate because the host asked for one or by the host's
/// own 429. Any other failure, and any failure of the first request, fails the walk. A refused
/// re-read of the first page after a walk that reached its end ends it so too, and the answer says
/// cut although every page was read: rows created during the walk may be missing.
fn paused(error: ProviderError, pages: usize) -> Result<(), Failed> {
    if pages > 0 && matches!(error, ProviderError::RateLimited { .. }) {
        Ok(())
    } else {
        Err(Failed { error, is_first: pages == 0 })
    }
}

/// What a walk that a pause ended read: its rows as a `Delta` that says it is cut.
fn partial(client: &Client, organization: &str, rows: &[PullRequest], limit: usize) -> Read {
    Read { kind: AnswerKind::Delta, ..read(client, organization, rows, limit, true) }
}

/// `rows` as summaries newest created first, at most `limit`.
fn read(
    client: &Client,
    organization: &str,
    rows: &[PullRequest],
    limit: usize,
    is_cut: bool,
) -> Read {
    let mut summaries: Vec<PullRequestSummary> = rows
        .iter()
        .map(|row| {
            row.to_summary(organization, |key, number| client.pull_request_web_url(key, number))
        })
        .collect();
    summaries.sort_by(|a, b| b.created_at.cmp(&a.created_at).then_with(|| b.number.cmp(&a.number)));
    // The first page read again may bring rows past the limit: dropping them is a cut too.
    let is_cut = is_cut || summaries.len() > limit;
    summaries.truncate(limit);
    Read { rows: summaries, is_cut, kind: AnswerKind::Full }
}
