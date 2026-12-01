//! What the page reads from the rows its cards loaded: the title bar's jump box, the pickers'
//! repositories and people, and the rows a platform counts lines of together.

use cv_services::diff_stats::StatRow;
use review_core::UserIdentity;

use super::filters::{Known, KnownRepository};
use super::{LoadedPullRequest, PullRequestListPage, list_rows, person};

/// Loaded rows that match `search` by title, author, repository, label or number, in list
/// order: the Favorites card's first. A pull request listed by two cards counts once.
pub(super) fn matching<'p>(
    page: &'p PullRequestListPage,
    search: &str,
) -> Vec<LoadedPullRequest<'p>> {
    let query = search.trim().to_lowercase();
    let mut found: Vec<LoadedPullRequest<'p>> = Vec::new();
    let favorites = page.favorites.rows().into_iter();
    let listed = page.queries.cards().iter().flat_map(|result| {
        result.rows().into_iter().flatten().map(move |pull_request| (result, pull_request))
    });
    for (result, pull_request) in favorites
        .chain(listed)
        .filter(|(_, pull_request)| list_rows::matches_search(pull_request, &query))
    {
        let is_known = found.iter().any(|known| {
            known.connection_id == result.connection_id
                && known.pull_request.repository_key == pull_request.repository_key
                && known.pull_request.number == pull_request.number
        });
        if !is_known {
            found.push(LoadedPullRequest {
                connection_id: &result.connection_id,
                kind: result.kind,
                pull_request,
            });
        }
    }
    found
}

/// Every loaded row of `row`'s repository (each once), whose lines a platform that batches
/// counts together.
pub(super) fn project_rows(page: &PullRequestListPage, row: &StatRow) -> Vec<StatRow> {
    let (connection_id, repository_key) = (row.connection_id.as_str(), row.repository_key.as_str());
    let mut rows: Vec<StatRow> = page
        .queries
        .cards()
        .iter()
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

/// What the pickers list once opened: the overview's repositories, a repository's people
/// besides `me`.
pub(super) fn known<'a>(
    page: &'a PullRequestListPage,
    me: Option<&'a UserIdentity>,
) -> Known<'a, impl FnOnce() -> Vec<KnownRepository>, impl FnOnce() -> Vec<UserIdentity>> {
    let rows = page.queries.cards().iter().flat_map(|result| result.rows().into_iter().flatten());
    Known { repositories: || known_repositories(page), me, people: move || person::known(rows, me) }
}

/// Repositories in the rows loaded so far: (connection id, connection name, repository key).
pub(super) fn known_repositories(page: &PullRequestListPage) -> Vec<(String, String, String)> {
    let mut repositories: Vec<(String, String, String)> = page
        .queries
        .cards()
        .iter()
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
    // Sorted down to the id and the exact key, so equal entries are neighbours for `dedup`
    // also where two connections share a name.
    repositories.sort_by_cached_key(|(id, name, key)| {
        (key.to_lowercase(), name.clone(), id.clone(), key.clone())
    });
    repositories.dedup();
    repositories
}
