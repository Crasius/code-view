//! How a card's connection takes part in a list, and the strings that name it as it lists: the
//! signature the cards are rebuilt by and the stamp of the repository picker's page cache keys.

use std::hash::{DefaultHasher, Hash, Hasher};

use review_core::{Connection, PullRequestScope};

/// The part of a page cache key that names the connection as it lists: its id and a digest of its
/// [`signature`]. An edited host, organization or token presence lists other rows, so the answers
/// remembered before the edit are not shown as fresh ones after it.
pub(crate) fn cache_stamp(connection: &Connection) -> String {
    let mut hasher = DefaultHasher::new();
    signature(connection).hash(&mut hasher);
    format!("{}|{:016x}", connection.id, hasher.finish())
}

/// Connections with a token list every scope. Anonymous ones only list "everything" in the
/// organizations they name (public groups and projects); "mine" needs to know who "me" is.
pub(super) fn takes_part(connection: &Connection, scope: PullRequestScope) -> bool {
    knows_me(connection, scope)
        && (connection.token().is_some() || !connection.organizations.is_empty())
}

/// The connection can tell the user's part of `scope`: every connection for everything, only one
/// with a token for "mine". The Favorites card keeps an anonymous connection's starred
/// repositories out of a "mine" view by this, as the connection's own card is kept out.
pub(in crate::pull_request_list) fn knows_me(
    connection: &Connection,
    scope: PullRequestScope,
) -> bool {
    scope == PullRequestScope::Visible || connection.token().is_some()
}

pub(in crate::pull_request_list) fn signature(connection: &Connection) -> String {
    format!(
        "{}|{:?}|{}|{}|{}",
        connection.id,
        connection.kind,
        connection.base_url,
        connection.organizations.join(","),
        connection.token().is_some()
    )
}
