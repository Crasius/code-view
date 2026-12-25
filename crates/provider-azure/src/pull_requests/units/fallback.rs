//! The documented per-project units behind a 404 of the organization route (module doc of
//! `units`, Behind a 404): which organizations answered that route 404 in this process, and each
//! such organization's project names from "Repositories - List". Never saved: a new process asks
//! the organization route again.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use review_core::Result;
use review_core::listing::{Rank, UnitRows};

use crate::client::Client;
use crate::dto::ValueList;
use crate::dto::repository::Repository;

use super::{Part, Place, Spec};

/// How long an organization's project names are used before "Repositories - List" is asked
/// again: our own number.
pub(crate) const PROJECTS_TTL: Duration = Duration::from_mins(10);

/// What the provider keeps between loads, for this process only. Two loads that need the same
/// project names at the same time share one request through the client, which joins identical
/// GETs in flight.
#[derive(Default)]
pub(crate) struct Memory {
    without_route: Mutex<HashSet<String>>,
    projects: Mutex<HashMap<String, ReadProjects>>,
}

/// An organization's project names and when they were read.
type ReadProjects = (Instant, Arc<[String]>);

impl Memory {
    /// Whether `organization` answered the organization route 404 in this process.
    pub(super) fn lacks_route(&self, organization: &str) -> bool {
        lock(&self.without_route).contains(organization)
    }

    fn note_no_route(&self, organization: &str) {
        lock(&self.without_route).insert(organization.to_owned());
    }

    /// Drops `organization`'s project names, so the next answer reads them anew (a project
    /// unit answered 404: the project was deleted, renamed or taken from the token).
    pub(super) fn forget_projects(&self, organization: &str) {
        lock(&self.projects).remove(organization);
    }

    /// `organization`'s project names, read again once [`PROJECTS_TTL`] passed. A read that
    /// succeeds marks the organization as one without the organization route; one that fails
    /// (both routes 404: no such organization) remembers nothing.
    async fn projects(&self, client: &Client, organization: &str) -> Result<Arc<[String]>> {
        let kept = lock(&self.projects).get(organization).cloned();
        if let Some((_, names)) = kept.filter(|(read, _)| {
            review_core::clock::now().saturating_duration_since(*read) < PROJECTS_TTL
        }) {
            return Ok(names);
        }
        let names = list_projects(client, organization).await?;
        self.note_no_route(organization);
        lock(&self.projects)
            .insert(organization.to_owned(), (review_core::clock::now(), Arc::clone(&names)));
        Ok(names)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The projects that hold a git repository in `organization`, in the host's order, each once:
/// one "Repositories - List", which names every repository with its project.
async fn list_projects(client: &Client, organization: &str) -> Result<Arc<[String]>> {
    let url = client.organization_api(organization, "git/repositories");
    let answer: ValueList<Repository> = client.get(&url, &[]).await?;
    let mut seen = HashSet::new();
    let names: Vec<String> = answer
        .value
        .into_iter()
        .map(|repository| repository.project.name)
        .filter(|name| !name.is_empty() && seen.insert(name.clone()))
        .collect();
    Ok(names.into())
}

/// Behind a 404 of the organization route: no rows, and the project units of `spec`'s part, one
/// per project of Q5, a role's with rank `Mine` so the user's own rows come first. The deep unit
/// answers nothing: it comes here only once the organization is remembered without the route.
pub(super) async fn per_project(
    client: &Client,
    memory: &Memory,
    organization: &str,
    spec: &Spec,
) -> Result<UnitRows> {
    if spec.part == Part::Deep {
        return Ok(UnitRows::full(Vec::new()));
    }
    let names = memory.projects(client, organization).await?;
    let rank = if spec.part.is_role() { Rank::Mine } else { Rank::Rest };
    let found = names
        .iter()
        .map(|project| {
            let place =
                Place::Project { organization: organization.to_owned(), project: project.clone() };
            Spec { place, ..spec.clone() }.unit(rank)
        })
        .collect();
    Ok(UnitRows { found, ..UnitRows::full(Vec::new()) })
}

#[cfg(test)]
mod tests {
    use review_core::clock::origin;
    use review_core::{Connection, ProviderKind};
    use serde_json::json;
    use wiremock::matchers::path;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;

    /// Kept project names expire after [`PROJECTS_TTL`]: names that old are read again from
    /// "Repositories - List", names a second younger are used as kept. The ages are set on the
    /// kept entries; no test waits for the clock.
    #[tokio::test]
    async fn kept_project_names_are_read_again_once_they_expire() {
        let server = MockServer::start().await;
        for organization in ["north", "south"] {
            Mock::given(path(format!("/{organization}/_apis/git/repositories")))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    "value": [{ "name": "site", "project": { "name": "Fresh" } }]
                })))
                .mount(&server)
                .await;
        }
        let connection = Connection {
            id: "c".to_owned(),
            name: "c".to_owned(),
            kind: ProviderKind::AzureDevOps,
            base_url: server.uri(),
            organizations: vec!["north".to_owned(), "south".to_owned()],
            token: None,
            password: None,
        };
        let client = Client::new(connection, reqwest::Client::new());
        let memory = Memory::default();
        let read_at = |age: Duration| origin().checked_sub(age).expect("an uptime past it");
        let kept: Arc<[String]> = vec!["Kept".to_owned()].into();
        lock(&memory.projects)
            .insert("north".to_owned(), (read_at(PROJECTS_TTL), Arc::clone(&kept)));
        let younger = PROJECTS_TTL.checked_sub(Duration::from_secs(1)).expect("a TTL of minutes");
        lock(&memory.projects).insert("south".to_owned(), (read_at(younger), kept));

        let expired = memory.projects(&client, "north").await.expect("north's projects");
        let fresh = memory.projects(&client, "south").await.expect("south's projects");
        assert_eq!(
            (&expired[..], &fresh[..]),
            (&["Fresh".to_owned()][..], &["Kept".to_owned()][..])
        );
        let requests = server.received_requests().await.unwrap_or_default();
        let paths: Vec<&str> = requests.iter().map(|request| request.url.path()).collect();
        assert_eq!(paths, ["/north/_apis/git/repositories"]);
    }
}
