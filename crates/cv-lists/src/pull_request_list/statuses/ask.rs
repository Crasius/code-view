//! A page's status requests ([`want`]): which rows on screen go out, batched how, and the request's
//! task, which writes the answer into the lists' store itself (parent module doc).

use std::sync::Arc;

use cv_base::platform::is_window_visible;
use cv_runtime::lists::{StatusPart, Under};
use cv_runtime::load::Load;
use cv_runtime::route::PullRequestKey;
use cv_services::Services;
use cv_services::lists::{Asking, Begun};
use review_core::http::{self, Class};
use review_core::{Provider, WallTime};

use super::plan::{Plan, plan};
use super::{Asker, MAX_RUNNING, Phase, RowStatuses, StatusRow, is_current};

/// Asks for the checks of the rows on screen that need them, unless the window is not visible (then
/// they wait). Rows of one repository that a platform batches go out in one request; a request
/// another page runs for one of them makes them wait for it (parent module doc).
pub(crate) fn want(statuses: &mut RowStatuses, services: &mut Services, visible: &[StatusRow]) {
    let is_visible = services.background.ctx().input(|input| is_window_visible(input.viewport()));
    if !is_visible {
        return;
    }
    if !statuses.asked.is_empty() {
        for row in visible {
            let stale = statuses.asked.get(&row.storage_key).is_some_and(|asked| {
                matches!(asked.phase, Phase::Failed(_)) && !is_current(asked, row)
            });
            if stale {
                statuses.asked.remove(&row.storage_key);
            }
        }
    }
    let now = services.wall_now();
    for row in visible {
        if statuses.running.len() >= MAX_RUNNING || !statuses.is_due(row, now) {
            continue;
        }
        let rows: Vec<&StatusRow> = match plan(row) {
            Plan::NotOffered(_) => continue,
            Plan::Single => vec![row],
            Plan::Batch => visible
                .iter()
                .filter(|other| {
                    other.connection_id == row.connection_id
                        && other.repository_key == row.repository_key
                        && (other.storage_key == row.storage_key || statuses.is_due(other, now))
                })
                .fold(Vec::new(), |mut rows, other| {
                    if rows.iter().all(|known: &&StatusRow| known.number != other.number) {
                        rows.push(other);
                    }
                    rows
                }),
        };
        let Some(provider) = services.provider(&row.connection_id) else {
            continue;
        };
        let asks = rows.iter().map(|row| (key_of(row), row.held.as_ref().map(|held| held.asked)));
        match services.lists.status_feed().begin(asks.collect()) {
            Begun::Granted { asking, heads } => {
                let request = Request { provider, asking, heads, now };
                statuses.start(&rows, now, Asker::Own(send(services, &rows, request)));
            }
            Begun::Held(flight) => statuses.start(&rows, now, Asker::Other(flight)),
            // The store moved after this frame's read: the next frame reads it first.
            Begun::Moved => return,
        }
    }
}

/// A granted request: its host, its hold on the rows, the table's head commit of each row and the
/// time it is asked at.
struct Request {
    provider: Arc<dyn Provider>,
    asking: Asking,
    heads: Vec<Option<String>>,
    now: WallTime,
}

/// Sends `request` for `rows` (all of one repository); its task writes the answer into the lists'
/// store.
fn send(services: &Services, rows: &[&StatusRow], request: Request) -> Load<()> {
    let Request { provider, asking, heads, now } = request;
    let repository = rows.first().map(|row| row.repository_key.clone()).unwrap_or_default();
    let sent: Vec<(PullRequestKey, u64, Under)> = rows
        .iter()
        .zip(heads)
        .map(|(row, head)| {
            let under =
                Under { head, rollup: row.rollup, listed_at: row.listed_at, mark: row.fingerprint };
            (key_of(row), row.number, under)
        })
        .collect();
    let feed = services.lists.status_feed().clone();
    let numbers: Vec<u64> = rows.iter().map(|row| row.number).collect();
    let mut load = Load::Idle;
    // The rows are on screen: they go before read-ahead and line counts at the host's gate.
    load.start(
        &services.background,
        http::in_class(Class::Visible, async move {
            // Held until the request ends, however it ends: then the rows are free again.
            let _asking = asking;
            let mut answers = provider.row_statuses(&repository, &numbers).await?;
            let parts = sent.into_iter().map(|(key, number, under)| {
                let at = answers.iter().position(|(answered, _)| *answered == number);
                let status = at.map(|at| answers.swap_remove(at).1);
                (key, StatusPart { status, asked: now, under })
            });
            feed.learn(parts.collect());
            Ok(())
        }),
    );
    load
}

/// The lists' key of `row`.
fn key_of(row: &StatusRow) -> PullRequestKey {
    PullRequestKey {
        connection_id: row.connection_id.clone(),
        repository_key: row.repository_key.clone(),
        number: row.number,
    }
}
