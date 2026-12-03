//! The batched units: owner units and repository role units that one load answers with one search
//! for each role, state and window, the rows split by owner or repository (module doc of
//! [`super`], Batches).
//!
//! Each member's answer carries the statuses of its own rows only.
//!
//! A member the grouped search cannot carry is asked in a search of its own, where every row is
//! its own, and the client remembers why ([`Alone`]): the host refused it alone with a validation
//! error (answered from memory for [`crate::client::ALONE_TTL`], then asked alone once more), or
//! its rows name another owner or repository (a rename or transfer; asked alone until its rows
//! carry its name again). Its group goes on without it, so the steady state of a batch with one
//! such member is one grouped search, plus one single search for a renamed member.

use std::time::Instant;

use futures_util::future::{join, join_all};
use review_core::listing::{Truncated, UnitAnswer, UnitId, UnitRequest, UnitRows, Window};
use review_core::{ProviderError, PullRequestScope, PullRequestSummary, Result, StateFilter};

use super::search::{self, FIRST_REPOSITORY_PAGE, Node, Search, Searched};
use super::{OWNER_ROWS, ROLE_BATCH_ROWS, limit, role_qualifier};
use crate::client::{Alone, GitHubClient};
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

/// A member with its search qualifier.
type Asked<'m, 'a> = (&'m Member<'a>, String);

/// The owner or repository role units of one load that go out as one search.
pub(super) struct Group<'a> {
    pub key: Key,
    members: Vec<Member<'a>>,
}

impl<'a> Group<'a> {
    pub(super) fn new(key: Key) -> Self {
        Self { key, members: Vec::new() }
    }

    /// Adds the unit of `request`, which lists `scope` (an owner or a repository).
    pub(super) fn add(&mut self, scope: String, request: &'a UnitRequest) {
        self.members.push(Member { request, scope });
    }

    /// One answer per unit: one search for the members the group carries, a search of its own for
    /// each member that needs one, side by side; a grouped search refused as a whole with a
    /// validation error, or with rows no member owns, asks each of its members alone.
    pub(super) async fn answer(&self, client: &GitHubClient) -> Vec<UnitAnswer> {
        if let Err(error) = client.require_token("Listing pull requests across repositories") {
            return failed(self.members.iter().map(Member::id), &error);
        }
        let qualifiers =
            join_all(self.members.iter().map(|member| self.qualifier(client, member))).await;
        let mut answers = Vec::new();
        let mut grouped = Vec::new();
        let mut alone = Vec::new();
        for (member, qualifier) in self.members.iter().zip(qualifiers) {
            let qualifier = match qualifier {
                Ok(qualifier) => qualifier,
                Err(error) => {
                    answers.push(UnitAnswer { unit: member.id(), outcome: Err(error) });
                    continue;
                }
            };
            match client.alone(&member.scope) {
                Some(Alone::Refused { until, error }) if Instant::now() < until => {
                    answers.push(UnitAnswer { unit: member.id(), outcome: Err(error) });
                }
                Some(_) => alone.push((member, qualifier)),
                None => grouped.push((member, qualifier)),
            }
        }
        let singles = join_all(alone.iter().map(|asked| self.alone(client, asked)));
        let (grouped, singles) = join(self.grouped(client, &grouped), singles).await;
        answers.extend(grouped);
        answers.extend(singles);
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

    /// The members the group carries: one search, its rows split among them.
    async fn grouped(&self, client: &GitHubClient, members: &[Asked<'_, '_>]) -> Vec<UnitAnswer> {
        if let [single] = members {
            return vec![self.alone(client, single).await];
        }
        if members.is_empty() {
            return Vec::new();
        }
        match self.search(client, members).await {
            Ok(found) if found.rows.iter().all(|row| members.iter().any(|(m, _)| m.owns(row))) => {
                members
                    .iter()
                    .map(|(member, _)| self.split(client, member, &found, false))
                    .collect()
            }
            // A row no member owns (a rename or transfer) or a validation error: each alone.
            Ok(_) => self.each_alone(client, members).await,
            Err(error) if search::is_refused_as_a_whole(&error) => {
                self.each_alone(client, members).await
            }
            Err(error) => failed(members.iter().map(|(member, _)| member.id()), &error),
        }
    }

    async fn each_alone(
        &self,
        client: &GitHubClient,
        members: &[Asked<'_, '_>],
    ) -> Vec<UnitAnswer> {
        join_all(members.iter().map(|asked| self.alone(client, asked))).await
    }

    /// One member in a search of its own: every row is its own, and the host's count its total.
    async fn alone(&self, client: &GitHubClient, asked: &Asked<'_, '_>) -> UnitAnswer {
        let (member, _) = asked;
        match self.search(client, std::slice::from_ref(asked)).await {
            Ok(found) => {
                if found.rows.iter().all(|row| member.owns(row)) {
                    client.rejoin(&member.scope);
                } else {
                    client.keep_renamed(&member.scope);
                }
                self.split(client, member, &found, true)
            }
            Err(error) => {
                if search::is_refused_as_a_whole(&error) {
                    client.keep_refused(&member.scope, error.clone());
                }
                UnitAnswer { unit: member.id(), outcome: Err(error) }
            }
        }
    }

    /// The search of `members`.
    async fn search(&self, client: &GitHubClient, members: &[Asked<'_, '_>]) -> Result<Searched> {
        let (role, state, window) = match self.key {
            Key::Owners { state, window } => ("", state, window),
            Key::Repositories { role, state } => (role_qualifier(role), state, None),
        };
        let since = window.map(search::updated_since);
        let terms: Vec<&str> = std::iter::once(role)
            .chain(members.iter().map(|(_, qualifier)| qualifier.as_str()))
            .chain(since.as_deref())
            .collect();
        let query = search::query(state, &terms);
        let page_size = members.iter().filter_map(|(member, _)| member.request.page_size).min();
        let search = match self.key {
            Key::Owners { .. } => Search {
                query: &query,
                node: Node::Slim,
                limit: limit(state, OWNER_ROWS),
                first_page: None,
                page_size,
            },
            Key::Repositories { .. } => Search {
                query: &query,
                node: Node::Full,
                limit: limit(state, ROLE_BATCH_ROWS),
                first_page: Some(FIRST_REPOSITORY_PAGE),
                page_size,
            },
        };
        search::pages(client, search).await
    }

    /// `member`'s answer from `found`: in a grouped search its own rows and no total, alone every
    /// row and the host's count.
    fn split(
        &self,
        client: &GitHubClient,
        member: &Member<'_>,
        found: &Searched,
        is_alone: bool,
    ) -> UnitAnswer {
        let rows: Vec<PullRequestSummary> =
            found.rows.iter().filter(|row| is_alone || member.owns(row)).cloned().collect();
        let statuses = found
            .statuses
            .iter()
            .filter(|status| rows.iter().any(|row| search::is_listed(row, status)))
            .cloned()
            .collect();
        let total = if is_alone { found.matched } else { None };
        let blocked: Vec<Blocked> =
            found.blocked.iter().filter(|blocked| member.is_hidden_by(blocked)).cloned().collect();
        let window = match self.key {
            Key::Owners { window, .. } => window,
            Key::Repositories { .. } => None,
        };
        let shown = rows.len();
        let rows = UnitRows {
            truncated: found.has_more.then_some(Truncated { shown, total }),
            window,
            page_size: found.page_size,
            access: sso::problem(client.connection(), &blocked),
            statuses,
            ..UnitRows::full(rows)
        };
        UnitAnswer { unit: member.id(), outcome: Ok(rows) }
    }
}

/// The same failure for every unit of `units`.
fn failed(units: impl Iterator<Item = UnitId>, error: &ProviderError) -> Vec<UnitAnswer> {
    units.map(|unit| UnitAnswer { unit, outcome: Err(error.clone()) }).collect()
}
