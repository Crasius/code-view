//! The batched units: owner units and repository role units that one load answers with one search
//! for each role, state and window, the rows split by owner or repository (module doc of
//! [`super`], Batches).

use futures_util::future::join_all;
use review_core::listing::{Truncated, UnitAnswer, UnitId, UnitRequest, UnitRows, Window};
use review_core::{ProviderError, PullRequestScope, PullRequestSummary, Result, StateFilter};

use super::search::{self, FIRST_REPOSITORY_PAGE, Node, Search};
use super::{OWNER_ROWS, REPOSITORY_ROWS, Spec, limit, max_pages, role_qualifier};
use crate::client::GitHubClient;
use crate::owners;
use crate::sso::{self, Blocked};

/// What the units of one search share.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Key {
    Owners { state: StateFilter, window: Option<Window> },
    Repositories { role: PullRequestScope, state: StateFilter },
}

/// One unit of a batch: what its search names and which rows are its own.
struct Member<'a> {
    request: &'a UnitRequest,
    /// The owner (`acme`) or repository (`acme/app`) the unit lists.
    scope: String,
}

impl Member<'_> {
    fn id(&self) -> UnitId {
        self.request.unit.id.clone()
    }

    fn is_owner(&self) -> bool {
        !self.scope.contains('/')
    }

    /// The row belongs to the unit: its repository, or a repository of its owner.
    fn owns(&self, row: &PullRequestSummary) -> bool {
        let key = row.repository_key.as_str();
        if self.is_owner() {
            key.split('/').next().is_some_and(|owner| owner.eq_ignore_ascii_case(&self.scope))
        } else {
            key.eq_ignore_ascii_case(&self.scope)
        }
    }

    /// The organization single sign-on hid concerns the unit: its owner, or one nobody could name.
    fn is_hidden_by(&self, blocked: &Blocked) -> bool {
        let owner = self.scope.split('/').next().unwrap_or_default();
        blocked.login.as_deref().is_none_or(|login| login.eq_ignore_ascii_case(owner))
    }
}

/// The owner or repository role units of one load that go out as one search.
pub(super) struct Group<'a> {
    pub key: Key,
    members: Vec<Member<'a>>,
}

impl<'a> Group<'a> {
    /// The search `spec` shares with others; `None` for a unit answered alone.
    pub(super) fn key_of(spec: &Spec, request: &UnitRequest) -> Option<Key> {
        match spec {
            Spec::Owner { state, .. } => {
                Some(Key::Owners { state: *state, window: request.window })
            }
            Spec::RepositoryRole { role, state, .. } => {
                Some(Key::Repositories { role: *role, state: *state })
            }
            _ => None,
        }
    }

    pub(super) fn new(key: Key, spec: Spec, request: &'a UnitRequest) -> Self {
        let mut group = Self { key, members: Vec::new() };
        group.add(spec, request);
        group
    }

    pub(super) fn add(&mut self, spec: Spec, request: &'a UnitRequest) {
        let scope = match spec {
            Spec::Owner { name, .. } => name,
            Spec::RepositoryRole { key, .. } => key,
            _ => return,
        };
        self.members.push(Member { request, scope });
    }

    /// One answer per unit: one search for all of them; a search refused as a whole with a
    /// validation error asks each unit alone.
    pub(super) async fn answer(&self, client: &GitHubClient) -> Vec<UnitAnswer> {
        if let Err(error) = client.require_token("Listing pull requests across repositories") {
            return failed(self.members.iter().map(Member::id), &error);
        }
        let mut answers = Vec::new();
        let mut members = Vec::new();
        let mut qualifiers = Vec::new();
        for member in &self.members {
            match self.qualifier(client, member).await {
                Ok(qualifier) => {
                    qualifiers.push(qualifier);
                    members.push(member);
                }
                Err(error) => answers.push(UnitAnswer { unit: member.id(), outcome: Err(error) }),
            }
        }
        if members.is_empty() {
            return answers;
        }
        match self.search(client, &members, &qualifiers).await {
            Ok(found) => answers.extend(found),
            Err(error) if is_refused_as_a_whole(&error) && members.len() > 1 => {
                let alone = members.iter().zip(&qualifiers).map(|(member, qualifier)| async move {
                    let single = [*member];
                    match self.search(client, &single, std::slice::from_ref(qualifier)).await {
                        Ok(found) => found,
                        Err(error) => failed(std::iter::once(member.id()), &error),
                    }
                });
                answers.extend(join_all(alone).await.into_iter().flatten());
            }
            Err(error) => answers.extend(failed(members.iter().map(|member| member.id()), &error)),
        }
        answers
    }

    /// `org:acme`, `user:mona` (the owner's kind, looked up once per connection) or `repo:o/r`.
    async fn qualifier(&self, client: &GitHubClient, member: &Member<'_>) -> Result<String> {
        if member.is_owner() {
            let kind = owners::owner_kind(client, &member.scope).await?;
            Ok(kind.search_qualifier(&member.scope))
        } else {
            Ok(format!("repo:{}", member.scope))
        }
    }

    /// The search of `members` and its rows split among them.
    async fn search(
        &self,
        client: &GitHubClient,
        members: &[&Member<'_>],
        qualifiers: &[String],
    ) -> Result<Vec<UnitAnswer>> {
        let (role, state, window) = match self.key {
            Key::Owners { state, window } => ("", state, window),
            Key::Repositories { role, state } => (role_qualifier(role), state, None),
        };
        let since = window.map(search::updated_since);
        let terms: Vec<&str> = std::iter::once(role)
            .chain(qualifiers.iter().map(String::as_str))
            .chain(since.as_deref())
            .collect();
        let query = search::query(state, &terms);
        let page_size = members.iter().filter_map(|member| member.request.page_size).min();
        let search = match self.key {
            Key::Owners { .. } => Search {
                query: &query,
                node: Node::Slim,
                limit: limit(state, OWNER_ROWS),
                max_pages: max_pages(state),
                first_page: None,
                page_size,
            },
            Key::Repositories { .. } => Search {
                query: &query,
                node: Node::Full,
                limit: limit(state, REPOSITORY_ROWS),
                max_pages: max_pages(state),
                first_page: Some(FIRST_REPOSITORY_PAGE),
                page_size,
            },
        };
        let found = search::pages(client, search).await?;
        let total = if members.len() == 1 { found.matched } else { None };
        Ok(members
            .iter()
            .map(|member| {
                let rows: Vec<PullRequestSummary> =
                    found.rows.iter().filter(|row| member.owns(row)).cloned().collect();
                let shown = rows.len();
                let blocked: Vec<Blocked> = found
                    .blocked
                    .iter()
                    .filter(|blocked| member.is_hidden_by(blocked))
                    .cloned()
                    .collect();
                let rows = UnitRows {
                    truncated: found.has_more.then_some(Truncated { shown, total }),
                    window,
                    page_size: found.page_size,
                    access: sso::problem(client.connection(), &blocked),
                    ..UnitRows::full(rows)
                };
                UnitAnswer { unit: member.id(), outcome: Ok(rows) }
            })
            .collect())
    }
}

/// The same failure for every unit of `units`.
fn failed(units: impl Iterator<Item = UnitId>, error: &ProviderError) -> Vec<UnitAnswer> {
    units.map(|unit| UnitAnswer { unit, outcome: Err(error.clone()) }).collect()
}

/// A search refused as a whole for what it names: GitHub's validation error (a GraphQL error
/// other than not found or forbidden reads as 422, `graphql.rs`), as for a repository or owner
/// the token cannot see. \[untested\]: the exact error GitHub's GraphQL search answers then.
fn is_refused_as_a_whole(error: &ProviderError) -> bool {
    error.status() == Some(422)
}
