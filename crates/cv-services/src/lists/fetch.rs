//! The connections the lists load from, as the engine reads them: [`Hosts`] is both its
//! [`Fetcher`] (units load through `Provider::load_units` of their connection) and its [`Gates`]
//! (the connection's token, platform and hold, its host's pause and quota at the request gate).
//!
//! The engine calls them from its load tasks on the runtime's threads, so the connections sit
//! behind a lock that is held for a lookup only. A unit whose connection is gone, or was changed
//! since its load was decided, fails with "no longer exists"; nothing panics.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use cv_runtime::lists::{Answers, ConnectionFacts, ConnectionStamp, Fetcher, Gates};
use review_core::http::{self, Api};
use review_core::listing::{UnitAnswer, UnitRequest};
use review_core::{Connection, Provider, ProviderKind};
use review_store::stable_hash;

use crate::connection::providers::unknown_connection;

/// One connection as the lists see it.
#[derive(Clone)]
pub(crate) struct Host {
    pub(crate) stamp: ConnectionStamp,
    pub(crate) name: String,
    kind: ProviderKind,
    has_token: bool,
    /// `scheme://host[:port]` of the connection's API, where the request gate keeps its pause.
    origin: Option<String>,
    provider: Arc<dyn Provider>,
}

impl Host {
    pub(crate) fn new(connection: &Connection, provider: Arc<dyn Provider>) -> Self {
        Self {
            stamp: stamp_of(connection),
            name: connection.name.clone(),
            kind: connection.kind,
            has_token: connection.token().is_some(),
            origin: api_origin(connection),
            provider,
        }
    }
}

/// The stored connections, by id, and the ids of those held.
#[derive(Default)]
pub(crate) struct Hosts {
    by_id: Mutex<HashMap<String, Host>>,
    held: Mutex<HashSet<String>>,
}

impl Hosts {
    /// The connections as configured now.
    pub(crate) fn set(&self, hosts: Vec<Host>) {
        *self.lock() = hosts.into_iter().map(|host| (host.stamp.id.clone(), host)).collect();
    }

    /// Holds or releases connection `connection_id`; true when that changed something.
    pub(crate) fn set_held(&self, connection_id: &str, is_held: bool) -> bool {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        if is_held { held.insert(connection_id.to_owned()) } else { held.remove(connection_id) }
    }

    pub(crate) fn is_held(&self, connection_id: &str) -> bool {
        self.held.lock().unwrap_or_else(PoisonError::into_inner).contains(connection_id)
    }

    pub(crate) fn stamps(&self) -> Vec<ConnectionStamp> {
        self.lock().values().map(|host| host.stamp.clone()).collect()
    }

    pub(crate) fn stamp(&self, connection_id: &str) -> Option<ConnectionStamp> {
        self.lock().get(connection_id).map(|host| host.stamp.clone())
    }

    pub(crate) fn name(&self, connection_id: &str) -> Option<String> {
        self.lock().get(connection_id).map(|host| host.name.clone())
    }

    /// The connection `stamp` names, while it is configured so.
    fn host(&self, stamp: &ConnectionStamp) -> Option<Host> {
        self.lock().get(&stamp.id).filter(|host| host.stamp == *stamp).cloned()
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, Host>> {
        self.by_id.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Fetcher for Hosts {
    fn load(&self, connection: &ConnectionStamp, requests: &[UnitRequest]) -> Answers {
        let host = self.host(connection);
        let (id, requests) = (connection.id.clone(), requests.to_vec());
        Box::pin(async move {
            match host {
                Some(host) => host.provider.load_units(&requests).await,
                None => gone(&id, &requests),
            }
        })
    }
}

impl Gates for Hosts {
    /// A connection that is gone counts as one without a token: its units are leaving the store.
    fn connection(&self, connection: &ConnectionStamp) -> ConnectionFacts {
        let host = self.host(connection);
        ConnectionFacts {
            has_token: host.as_ref().is_some_and(|host| host.has_token),
            provider: host.map_or(ProviderKind::GitHub, |host| host.kind),
            is_held: self.is_held(&connection.id),
        }
    }

    fn pause(&self, connection: &ConnectionStamp, api: Api) -> Option<http::Pause> {
        http::pause_of(&self.host(connection)?.origin?, api)
    }

    /// The connection's own quota: the gate keeps one reading per connection of its host.
    fn quota(&self, connection: &ConnectionStamp, api: Api) -> Option<http::QuotaReading> {
        http::quota(&self.host(connection)?.origin?, api, Some(&connection.id))
    }
}

/// Each unit of `requests` fails: the connection `id` is gone.
fn gone(id: &str, requests: &[UnitRequest]) -> Vec<UnitAnswer> {
    let answer = |request: &UnitRequest| UnitAnswer {
        unit: request.unit.id.clone(),
        outcome: Err(unknown_connection(id)),
    };
    requests.iter().map(answer).collect()
}

/// The stamp of `connection`: a changed platform, address or organisations, or a token added or
/// removed, is a new connection whose lists start over. A renewed token keeps the stamp: its lists
/// and their saved files stay (as `queries::signature` in `cv-lists` reads a connection today). The
/// token's value takes no part.
pub(crate) fn stamp_of(connection: &Connection) -> ConnectionStamp {
    let signature = format!(
        "{:?}|{}|{}|{}",
        connection.kind,
        connection.base_url(),
        connection.organizations.join(","),
        connection.token().is_some()
    );
    ConnectionStamp::new(&connection.id, &stable_hash(&signature))
}

/// The origin of `connection`'s API, where the request gate keeps its pause and quota: GitHub's
/// public site answers from `api.github.com`; every other host (GitHub Enterprise Server's
/// `/api/v3`, GitLab, Azure DevOps) from the origin of the address the connection names.
pub(crate) fn api_origin(connection: &Connection) -> Option<String> {
    const GITHUB_WEB: [&str; 2] = ["https://github.com", "https://www.github.com"];
    const GITHUB_API: &str = "https://api.github.com";
    let base = connection.base_url();
    let is_github_web = GITHUB_WEB.iter().any(|web| base.eq_ignore_ascii_case(web));
    if connection.kind == ProviderKind::GitHub && is_github_web {
        return Some(GITHUB_API.to_owned());
    }
    let url = reqwest::Url::parse(base).ok()?;
    Some(url.origin().ascii_serialization())
}
