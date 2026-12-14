//! The branches a branch picker offers for one repository: the first page the platform lists
//! ([`BRANCH_LIMIT`], most recently committed first), plus the answer to the user's search when
//! that page was full, so a branch beyond it is one typed name away. The search goes out after a
//! pause in typing ([`SEARCH_PAUSE`]); a newer search replaces the one in flight.
//!
//! Held while the form or editor that owns it is open: one page and one search answer of one
//! repository, at most 2 × [`BRANCH_LIMIT`] names; a switch of repository drops both.

use std::sync::Arc;

use cv_runtime::load::Load;
use cv_services::Services;
use cv_widgets::picker::Item;
use review_core::{BRANCH_LIMIT, Branch, Provider};
use time::OffsetDateTime;

/// How long the typing rests before a search goes to the platform: our own number, long enough
/// that a name typed at speed costs one request, short enough to feel immediate.
pub(crate) const SEARCH_PAUSE: f64 = 0.3;

/// A search typed and the input time it last changed, until it goes out.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Pending {
    pub(crate) text: String,
    pub(crate) since: f64,
}

/// A search that waits for [`SEARCH_PAUSE`] before it runs.
#[derive(Debug, Default)]
pub(crate) struct Debounced {
    pending: Option<Pending>,
    /// The search the last answer was asked for.
    sent: Option<String>,
}

impl Debounced {
    /// Takes `search` as typed at input time `now`; returns the search to send now, if one is due.
    /// An emptied or unchanged search sends nothing. While one waits, the UI is woken when it is
    /// due.
    pub(crate) fn typed(&mut self, ctx: &egui::Context, search: &str, now: f64) -> Option<String> {
        let search = search.trim();
        if search.is_empty() || self.sent.as_deref() == Some(search) {
            self.pending = None;
            return None;
        }
        match &self.pending {
            Some(pending) if pending.text == search => {}
            _ => self.pending = Some(Pending { text: search.to_owned(), since: now }),
        }
        let pending = self.pending.as_ref()?;
        let waited = now - pending.since;
        if waited < SEARCH_PAUSE {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(SEARCH_PAUSE - waited));
            return None;
        }
        let text = self.pending.take()?.text;
        self.sent = Some(text.clone());
        Some(text)
    }

    pub(crate) fn sent(&self) -> Option<&str> {
        self.sent.as_deref()
    }
}

/// The branch lists of one repository.
#[derive(Default)]
pub(crate) struct Branches {
    /// The connection and repository the lists belong to.
    of: Option<(String, String)>,
    provider: Option<Arc<dyn Provider>>,
    first: Load<Vec<Branch>>,
    found: Load<Vec<Branch>>,
    search: Debounced,
}

impl Branches {
    /// Lists the branches of `repository_key` on `connection_id`, unless they are listed, on their
    /// way or failed: a failed list is asked again only by [`Branches::retry`], so a form that
    /// calls this every frame does not ask a failing platform every frame.
    pub(crate) fn load(
        &mut self,
        services: &mut Services,
        connection_id: &str,
        repository_key: &str,
    ) {
        let is_same = self.of.as_ref().is_some_and(|(connection, repository)| {
            connection == connection_id && repository == repository_key
        });
        if is_same {
            return;
        }
        *self = Self::default();
        let Some(provider) = services.provider(connection_id) else {
            return;
        };
        self.of = Some((connection_id.to_owned(), repository_key.to_owned()));
        let repository = repository_key.to_owned();
        let listing = provider.clone();
        self.first
            .start(&services.background, async move { listing.branches(&repository, None).await });
        self.provider = Some(provider);
    }

    /// Asks again for a first page that failed.
    pub(crate) fn retry(&mut self, services: &mut Services) {
        if self.first.error().is_some()
            && let Some((connection_id, repository_key)) = self.of.take()
        {
            self.load(services, &connection_id, &repository_key);
        }
    }

    /// Takes in finished lists; true when one arrived this frame.
    pub(crate) fn poll(&mut self) -> bool {
        self.first.poll() | self.found.poll()
    }

    /// Hands the picker's open search over: once the typing rests, asks the platform for matches
    /// when the first page may not hold them all.
    pub(crate) fn searched(&mut self, ui: &egui::Ui, services: &Services, search: Option<&str>) {
        let is_page_full = self.first.ready().is_some_and(|first| first.len() >= BRANCH_LIMIT);
        let (Some(search), true) = (search, is_page_full) else {
            return;
        };
        let now = ui.input(|input| input.time);
        let Some(text) = self.search.typed(ui.ctx(), search, now) else {
            return;
        };
        let (Some(provider), Some((_, repository))) = (self.provider.clone(), self.of.clone())
        else {
            return;
        };
        self.found.start(&services.background, async move {
            provider.branches(&repository, Some(&text)).await
        });
    }

    /// The first page, then the search's answers it does not hold.
    pub(crate) fn all(&self) -> Vec<&Branch> {
        let first = self.first.ready().map_or(&[][..], Vec::as_slice);
        let found = self.found.ready().filter(|_| self.search.sent().is_some());
        let extra = found
            .into_iter()
            .flatten()
            .filter(|branch| !first.iter().any(|listed| listed.name == branch.name));
        first.iter().chain(extra).collect()
    }

    pub(crate) fn is_loading(&self) -> bool {
        self.first.is_loading() || self.found.is_loading()
    }

    /// Why the first page is not there, for the user.
    pub(crate) fn problem(&self) -> Option<String> {
        self.first.error().map(|error| format!("Branches could not be listed: {error}"))
    }

    /// The repository's default branch, once listed.
    pub(crate) fn default_branch(&self) -> Option<&str> {
        self.first
            .ready()?
            .iter()
            .find(|branch| branch.is_default)
            .map(|branch| branch.name.as_str())
    }

    /// The first page has arrived.
    pub(crate) fn is_listed(&self) -> bool {
        self.first.ready().is_some()
    }
}

/// The branch a new pull request most likely comes from: the most recently committed one that is
/// neither the default branch nor `target`. Only where the platform reported commit dates, since
/// a list sorted by name says nothing about which branch was just pushed.
pub(crate) fn likely_source<'a>(
    branches: &[&'a Branch],
    target: Option<&str>,
) -> Option<&'a Branch> {
    if !branches.iter().any(|branch| branch.committed_at.is_some()) {
        return None;
    }
    branches
        .iter()
        .filter(|branch| !branch.is_default && Some(branch.name.as_str()) != target)
        .max_by_key(|branch| branch.committed_at)
        .copied()
}

/// The picker's rows: name, "default" on the default branch, and how long ago its head commit
/// was made against `now`.
pub(crate) fn items(branches: &[&Branch], now: Option<OffsetDateTime>) -> Vec<Item> {
    branches
        .iter()
        .map(|branch| Item {
            label: branch.name.clone(),
            detail: match (branch.committed_at, now) {
                (Some(at), Some(now)) => cv_widgets::time_text::relative_to(at, now),
                _ => String::new(),
            },
            badge: branch.is_default.then_some("default"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use review_core::Branch;
    use time::macros::datetime;

    use super::{Debounced, SEARCH_PAUSE, likely_source};

    fn branch(name: &str, day: Option<u8>, is_default: bool) -> Branch {
        Branch {
            name: name.into(),
            committed_at: day
                .map(|day| datetime!(2026-12-01 10:00 UTC).replace_day(day).expect("a valid day")),
            is_default,
        }
    }

    #[test]
    fn the_likely_source_is_the_latest_branch_besides_the_default_and_the_target() {
        let main = branch("main", Some(9), true);
        let old = branch("feature/old", Some(2), false);
        let fresh = branch("feature/fresh", Some(8), false);
        let release = branch("release", Some(10), false);
        let all = [&main, &old, &fresh, &release];
        assert_eq!(likely_source(&all, Some("main")).map(|b| b.name.as_str()), Some("release"));
        let picked = likely_source(&all, Some("release")).map(|b| b.name.as_str());
        assert_eq!(picked, Some("feature/fresh"), "the target is no source");
    }

    #[test]
    fn without_commit_dates_no_branch_is_guessed() {
        let main = branch("main", None, true);
        let feature = branch("feature", None, false);
        assert_eq!(likely_source(&[&main, &feature], Some("main")), None);
    }

    #[test]
    fn a_search_goes_out_once_the_typing_rests() {
        let ctx = egui::Context::default();
        let mut search = Debounced::default();
        assert_eq!(search.typed(&ctx, "fea", 1.0), None, "just typed");
        assert_eq!(search.typed(&ctx, "feat", 1.1), None, "typing on restarts the pause");
        let due = 1.1 + SEARCH_PAUSE;
        assert_eq!(search.typed(&ctx, " feat ", due), Some("feat".to_owned()));
        assert_eq!(search.typed(&ctx, "feat", due + 1.0), None, "sent once");
        assert_eq!(search.typed(&ctx, "", due + 2.0), None, "an empty search sends nothing");
    }
}
