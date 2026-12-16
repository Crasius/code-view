//! What the page reads from the rows its cards loaded: the pickers' repositories and people, and
//! the rows a platform counts lines of together. The overview's repository picker also offers each
//! card's connection's repositories the Repositories page cached ([`Cached`]). The loaded rows are
//! every card's and, while the repository filter shows its own list, the filtered connection's own
//! card's: the picker still offers the repositories it loaded.

use cv_runtime::cache::page_cache::PageCache;
use cv_services::diff_stats::StatRow;
use review_core::{Connection, ProviderKind, UserIdentity};

use super::filters::{Known, KnownRepository};
use super::{ListSource, PullRequestListPage, list_rows, person};
use crate::repositories;

/// Every loaded row of `row`'s repository (each once), whose lines a platform that batches
/// counts together.
pub(super) fn project_rows(page: &PullRequestListPage, row: &StatRow) -> Vec<StatRow> {
    let (connection_id, repository_key) = (row.connection_id.as_str(), row.repository_key.as_str());
    let mut rows: Vec<StatRow> = page
        .queries
        .cards_and_own()
        .chain(page.favorites.cards())
        .filter(|result| result.connection_id == connection_id)
        .flat_map(|result| {
            let listed = result.rows().into_iter().flatten();
            listed
                .filter(|pull_request| pull_request.repository_key == repository_key)
                .map(move |pull_request| list_rows::stat_row(result, pull_request, row.is_favorite))
        })
        .collect();
    rows.sort_by_key(|row| row.number);
    rows.dedup_by_key(|row| row.number);
    rows
}

/// What the repository picker reads besides the rows: the Repositories page's cached answer to the
/// empty search of each connection (`repositories::cached`), the host's first page of its
/// repositories. Read only while the picker is open; it sends no request.
pub(super) struct Cached<'a> {
    pub cache: &'a mut PageCache,
    pub connections: &'a [Connection],
}

/// What the pickers list once opened: the overview's repositories (those of the loaded rows and the
/// cached ones of the cards' connections), a repository's people besides `me`.
pub(super) fn known<'a>(
    page: &'a PullRequestListPage,
    me: Option<&'a UserIdentity>,
    cached: &'a mut Cached<'_>,
) -> Known<'a, impl FnOnce() -> Vec<KnownRepository>, impl FnOnce() -> Vec<UserIdentity>> {
    let rows = page.queries.cards_and_own().flat_map(|result| result.rows().into_iter().flatten());
    let kind = match &page.source {
        ListSource::Repository { connection_id, .. } => {
            cached.connections.iter().find(|connection| connection.id == *connection_id)
        }
        ListSource::Overview => None,
    }
    .map_or(ProviderKind::GitHub, |connection| connection.kind);
    Known {
        repositories: move || with_cached(page, cached),
        me,
        people: move || person::known(rows, me),
        kind,
    }
}

/// The repositories of the rows loaded so far, the filtered connection's own card's included, and
/// the cached ones of each card's connection: (connection id, connection name, repository key),
/// each once, sorted once.
fn with_cached(page: &PullRequestListPage, cached: &mut Cached<'_>) -> Vec<KnownRepository> {
    let mut repositories: Vec<KnownRepository> = page
        .queries
        .cards_and_own()
        .chain(page.favorites.cards())
        .flat_map(|result| {
            result.rows().into_iter().flatten().map(|pull_request| {
                (
                    result.connection_id.clone(),
                    result.connection_name.clone(),
                    pull_request.repository_key.clone(),
                )
            })
        })
        .collect();
    let mut read: Vec<&str> = Vec::new();
    for card in page.queries.cards() {
        let Some(connection) = cached.connections.iter().find(|it| it.id == card.connection_id)
        else {
            continue;
        };
        if read.contains(&connection.id.as_str()) {
            continue;
        }
        read.push(&connection.id);
        let listed = repositories::cached(cached.cache, connection).into_iter();
        let name = &card.connection_name;
        repositories.extend(listed.map(|key| (connection.id.clone(), name.clone(), key)));
    }
    each_once(repositories)
}

/// `repositories` sorted by key (any case), connection name and id, each once.
fn each_once(mut repositories: Vec<KnownRepository>) -> Vec<KnownRepository> {
    // Sorted down to the id and the exact key, so equal entries are neighbours for `dedup`
    // also where two connections share a name.
    repositories.sort_by_cached_key(|(id, name, key)| {
        (key.to_lowercase(), name.clone(), id.clone(), key.clone())
    });
    repositories.dedup();
    repositories
}
