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
        if let Some((_, names)) = kept.filter(|(read, _)| read.elapsed() < PROJECTS_TTL) {
            return Ok(names);
        }
        let names = list_projects(client, organization).await?;
        self.note_no_route(organization);
        lock(&self.projects).insert(organization.to_owned(), (Instant::now(), Arc::clone(&names)));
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
/// per project of Q5; the deep unit answers nothing.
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
    let found = names
        .iter()
        .map(|project| {
            let place =
                Place::Project { organization: organization.to_owned(), project: project.clone() };
            Spec { place, ..spec.clone() }.unit(Rank::Rest)
        })
        .collect();
    Ok(UnitRows { found, ..UnitRows::full(Vec::new()) })
}
