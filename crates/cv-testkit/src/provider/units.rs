//! Listing units for scripted providers ([`super::Script`]): the one unit a plain script lists
//! per ask, and scripted answers per unit, failing or held until the test releases them, for
//! scripts that list through units of their own.

use std::sync::Arc;

use review_core::http::Api;
use review_core::listing::{
    ListAsk, ListUnit, Rank, Reports, UnitId, UnitKind, UnitRequest, UnitRows,
};
use review_core::{ProviderError, PullRequestScope, PullRequestSummary, Result, StateFilter};
use tokio::sync::watch;

/// The one unit [`super::Script::list_units`] makes of `ask` by default: its id names the ask, so
/// [`super::Script::load_unit`] can hand it to [`super::Script::rows`].
pub fn ask_unit(ask: &ListAsk) -> ListUnit {
    let id = format!(
        "ask|{}|{}|{}|{}",
        ask.scope.name(),
        ask.state.name(),
        ask.repository.as_deref().unwrap_or_default(),
        ask.repositories.join(",")
    );
    ListUnit { repository: ask.repository.clone(), ..unit(&id) }
}

/// The ask an [`ask_unit`] id names; `None` for any other id.
pub(super) fn ask_of(id: &UnitId) -> Option<ListAsk> {
    let mut parts = id.as_str().strip_prefix("ask|")?.split('|');
    let scope = PullRequestScope::from_name(parts.next()?)?;
    let state = StateFilter::from_name(parts.next()?)?;
    let repository = Some(parts.next()?.to_owned()).filter(|key| !key.is_empty());
    let repositories = parts.next()?.split(',').filter(|key| !key.is_empty()).map(str::to_owned);
    Some(ListAsk {
        scope,
        state,
        repository,
        repositories: repositories.collect(),
        reviewed_by: None,
    })
}

/// A unit named `id` that lists across repositories through REST, answered alone.
pub fn unit(id: &str) -> ListUnit {
    ListUnit {
        id: UnitId::new(id),
        label: id.to_owned(),
        rank: Rank::Mine,
        api: Api::Rest,
        kind: UnitKind::Role,
        repository: None,
        batch: 1,
        reports: Reports::NOTHING,
    }
}

/// A unit named `id` that lists one `repository`, ranked `rank`: what a provider plans for a
/// starred repository and a repository's own list alike (`Rank::Favorite`), which a lease that
/// names the repository finds by it.
pub fn repository_unit(id: &str, repository: &str, rank: Rank) -> ListUnit {
    ListUnit {
        rank,
        kind: UnitKind::Repository,
        repository: Some(repository.to_owned()),
        ..unit(id)
    }
}

/// A gate a scripted answer waits at until the test releases it.
#[derive(Clone)]
pub struct Hold(Arc<watch::Sender<bool>>);

impl Default for Hold {
    fn default() -> Self {
        Self(Arc::new(watch::Sender::new(false)))
    }
}

impl Hold {
    /// Lets every answer waiting at the gate, and every later one, through.
    pub fn release(&self) {
        self.0.send_replace(true);
    }

    /// Waits until the gate is released: a scripted answer of the test's own holds here.
    pub async fn wait(&self) {
        let mut released = self.0.subscribe();
        // The sender lives in `self`, so the wait ends only by the release; the guard it returns
        // goes at once.
        drop(released.wait_for(|released| *released).await);
    }
}

/// Answers per unit id: rows or a failure, each possibly held until released. A unit it does
/// not script is refused.
#[derive(Clone, Default)]
pub struct UnitAnswers {
    answers: Vec<(String, Result<Vec<PullRequestSummary>>)>,
    holds: Vec<(String, Hold)>,
}

impl UnitAnswers {
    /// The unit `id` answers `rows`.
    #[must_use]
    pub fn rows(mut self, id: &str, rows: Vec<PullRequestSummary>) -> Self {
        self.answers.push((id.to_owned(), Ok(rows)));
        self
    }

    /// The unit `id` fails with `error`.
    #[must_use]
    pub fn failing(mut self, id: &str, error: ProviderError) -> Self {
        self.answers.push((id.to_owned(), Err(error)));
        self
    }

    /// The unit `id` answers only once `hold` is released.
    #[must_use]
    pub fn held(mut self, id: &str, hold: &Hold) -> Self {
        self.holds.push((id.to_owned(), hold.clone()));
        self
    }

    /// The scripted answer of `request`'s unit, after its hold.
    pub async fn answer(&self, request: &UnitRequest) -> Result<UnitRows> {
        let id = request.unit.id.as_str();
        for (_, hold) in self.holds.iter().filter(|(held, _)| held == id) {
            hold.wait().await;
        }
        match self.answers.iter().find(|(answered, _)| answered == id) {
            Some((_, Ok(rows))) => Ok(UnitRows::full(rows.clone())),
            Some((_, Err(error))) => Err(error.clone()),
            None => Err(ProviderError::Unsupported(format!("Unit {id} is not scripted."))),
        }
    }
}
