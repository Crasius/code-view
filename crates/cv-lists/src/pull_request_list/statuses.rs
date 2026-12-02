//! Checks, branch policies and votes of the list rows: what their checks and approvals indicators
//! show ([`review_core::Provider::row_statuses`]).
//!
//! Asked for the rows on screen only, while the window is active, at most [`MAX_RUNNING`] requests
//! at a time, and kept per pull request:
//! - GitHub: search rows came with theirs, and a repository's REST listing asks for its rows'
//!   together while it lists them, so the provider answers from the listing without a request;
//!   where that did not answer, the rows are asked together, one GraphQL request per repository
//!   (with a token; GraphQL is closed without one).
//! - GitLab: one GraphQL request for the rows on screen of a project (with a token: without one
//!   GitLab allows few GraphQL requests an hour, which the line counts already spend).
//! - Azure DevOps: one request per pull request for its policy evaluations (with a token: policies
//!   need sign-in even on public projects).
//!
//! One rule renews the answers, whatever relisted the row (Refresh, a revisit, the beat, a warm, a
//! catch-up with another page's answer): a row whose listing answered after its last request
//! ([`StatusRow::listed_at`]) asks again ([`RowStatuses::is_due`]), never while one runs. GitHub
//! and GitLab rows ask on every relist: a vote need not change their listing. Azure DevOps lists
//! votes but no update time, so its rows ask while not settled: the last attempt failed, the
//! verdict is not passed (a failed row may have a check running; no checks counts as settled), or
//! the listing changed (head, state, votes, rollup). The answer stays on screen meanwhile; a newer
//! listing's rollup or votes that differ from it win until the next answer is in.
//!
//! Status requests per relist of a card with n rows on screen (`[observed]` in `request_budget`,
//! `pr_list_status_walkthrough`): GitHub none for search rows, GitLab one per project, Azure DevOps
//! one per unsettled row, at most n; GitHub rows its listing did not answer, one per repository
//! (`[untested]`).
//!
//! A request the host's rate-limit pause holds back ([`RowStatuses::is_held`]) waits at the
//! budget until the pause ends and stays running meanwhile; the row shows it as waiting.

mod plan;

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use cv_base::platform::is_window_active;
use cv_runtime::load::Load;
use cv_services::Services;
use cv_services::writes::Writes;
use review_core::http::{self, Class};
use review_core::{
    Check, CheckState, ProviderKind, PullRequestSummary, ReviewVote, Reviewer, RowStatus,
    RunStatus, WallTime,
};

use super::pauses::Pauses;
use plan::{Plan, lists_votes, plan};

/// Requests in flight at once; further rows wait their turn.
const MAX_RUNNING: usize = 4;

/// A list row, as far as its checks and votes go.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct StatusRow {
    pub connection_id: String,
    pub kind: ProviderKind,
    pub has_token: bool,
    pub repository_key: String,
    pub number: u64,
    /// The pull request's storage key: answers are kept by it.
    pub storage_key: String,
    /// When the listing that shows the row last answered, its own answer or another page's it
    /// caught up with; `None` before any.
    pub listed_at: Option<WallTime>,
    /// What the listing tells about the pull request: head, update time, state, votes, rollup.
    pub fingerprint: u64,
}

impl StatusRow {
    pub(crate) fn new(
        connection_id: &str,
        kind: ProviderKind,
        has_token: bool,
        storage_key: String,
        listed_at: Option<WallTime>,
        summary: &PullRequestSummary,
    ) -> Self {
        Self {
            connection_id: connection_id.to_owned(),
            kind,
            has_token,
            repository_key: summary.repository_key.clone(),
            number: summary.number,
            storage_key,
            listed_at,
            fingerprint: fingerprint(summary),
        }
    }
}

/// What the listing tells about a pull request, as one number: two rows with the same one show
/// the same head, update time, state, draft flag, votes and combined checks.
pub(super) fn fingerprint(summary: &PullRequestSummary) -> u64 {
    let mut hasher = DefaultHasher::new();
    summary.head_sha.hash(&mut hasher);
    summary.updated_at.hash(&mut hasher);
    summary.state.hash(&mut hasher);
    summary.is_draft.hash(&mut hasher);
    summary.checks.hash(&mut hasher);
    for reviewer in &summary.reviewers {
        reviewer.identity.id.hash(&mut hasher);
        reviewer.vote.hash(&mut hasher);
    }
    hasher.finish()
}

/// What a row's checks indicator shows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum ChecksShown<'a> {
    /// Asked for (or about to be), nothing known yet.
    Loading,
    /// Only the listing's combined state; the checks themselves are on their way.
    Rollup(CheckState),
    Known(&'a RowStatus),
    /// Not known, and why: not offered without a token, or the request failed.
    Unknown(&'a str),
}

/// The listed reviewers carry a vote (GitLab's name only who is asked) that `answered` lacks.
fn has_other_votes(listed: &[Reviewer], answered: &[Reviewer]) -> bool {
    let vote = |reviewer: &Reviewer| (reviewer.identity.id.clone(), reviewer.vote);
    listed.iter().any(|reviewer| reviewer.vote != ReviewVote::None)
        && listed.iter().map(vote).ne(answered.iter().map(vote))
}

#[derive(Default)]
pub(crate) struct RowStatuses {
    /// By storage key.
    entries: HashMap<String, Entry>,
    running: Vec<Running>,
    /// The last write of the user's the answers' reviewers show ([`Writes::last`]).
    writes_seen: u64,
}

struct Entry {
    /// When the latest request for the row started.
    requested_at: WallTime,
    /// When the request `latest` answered started: a listing after it may know better.
    answer_asked_at: WallTime,
    /// The row's [`StatusRow::fingerprint`] then.
    fingerprint: u64,
    phase: Phase,
    /// The latest answer, shown while a newer one loads.
    latest: Option<RowStatus>,
}

impl Entry {
    /// The row's listing answered after the request `latest` answered: where it shows otherwise,
    /// it wins.
    fn is_behind(&self, row: &StatusRow) -> bool {
        row.listed_at > Some(self.answer_asked_at)
    }
}

enum Phase {
    Running,
    Done,
    Failed(String),
}

/// One request and the rows it asks for: (storage key, number).
struct Running {
    rows: Vec<(String, u64)>,
    load: Load<Vec<(u64, RowStatus)>>,
}

impl RowStatuses {
    /// What `row`'s checks indicator shows; `rollup` is the listing's combined state, if any. A
    /// rollup listed after the answer's request that differs from its verdict wins.
    pub(crate) fn checks<'a>(
        &'a self,
        row: &StatusRow,
        rollup: Option<RunStatus>,
    ) -> ChecksShown<'a> {
        let rollup = rollup.map(CheckState::from);
        if let Plan::NotOffered(reason) = plan(row) {
            return rollup.map_or(ChecksShown::Unknown(reason), ChecksShown::Rollup);
        }
        let entry = self.entries.get(&row.storage_key);
        let is_overruled = |entry: &Entry, status: &RowStatus| {
            entry.is_behind(row) && rollup.is_some_and(|state| status.verdict() != Some(state))
        };
        match entry.map(|entry| (entry, &entry.phase, entry.latest.as_ref())) {
            Some((_, Phase::Failed(message), _)) => ChecksShown::Unknown(message),
            Some((entry, _, Some(status))) if !is_overruled(entry, status) => {
                ChecksShown::Known(status)
            }
            Some((_, Phase::Done, None)) => {
                ChecksShown::Unknown("The platform did not report checks for this pull request.")
            }
            Some(_) | None => rollup.map_or(ChecksShown::Loading, ChecksShown::Rollup),
        }
    }

    /// The reviewers to show: the answer's where it brought votes the listing lacks, else `listed`;
    /// `listed` also where the listing answered after the answer's request with other votes.
    pub(crate) fn reviewers<'a>(
        &'a self,
        row: &StatusRow,
        listed: &'a [Reviewer],
    ) -> &'a [Reviewer] {
        let Some(entry) = self.entries.get(&row.storage_key) else {
            return listed;
        };
        match entry.latest.as_ref().and_then(|status| status.reviewers.as_deref()) {
            Some(answered) if !(entry.is_behind(row) && has_other_votes(listed, answered)) => {
                answered
            }
            Some(_) | None => listed,
        }
    }

    /// The approvals the platform requires of the row, once its answer is in.
    pub(crate) fn required_approvals(&self, row: &StatusRow) -> Option<&Check> {
        self.entries
            .get(&row.storage_key)
            .and_then(|entry| entry.latest.as_ref())
            .and_then(|status| status.required_approvals.as_ref())
    }

    /// A request for `row`'s checks and votes is on its way.
    pub(crate) fn is_running(&self, row: &StatusRow) -> bool {
        self.entries
            .get(&row.storage_key)
            .is_some_and(|entry| matches!(entry.phase, Phase::Running))
    }

    /// A request for `row`'s checks and votes is on its way, but a rate-limit pause on its kind of
    /// request holds it back: it waits, for up to an hour, and goes out on its own after.
    pub(crate) fn is_held(&self, row: &StatusRow, pauses: &Pauses) -> bool {
        self.is_running(row)
            && plan(row).api().is_some_and(|api| pauses.holds(&row.connection_id, api))
    }

    /// Why the last request for `row`'s checks and votes failed.
    pub(crate) fn failure(&self, row: &StatusRow) -> Option<&str> {
        match &self.entries.get(&row.storage_key)?.phase {
            Phase::Failed(message) => Some(message),
            Phase::Running | Phase::Done => None,
        }
    }

    /// Nothing asked for yet, or the listing answered since the last request and the row is not
    /// settled (module doc); never while a request for it runs.
    fn is_due(&self, row: &StatusRow) -> bool {
        let Some(entry) = self.entries.get(&row.storage_key) else {
            return true;
        };
        let is_settled = match &entry.phase {
            Phase::Running => return false,
            Phase::Failed(_) => false,
            Phase::Done => {
                let verdict = entry.latest.as_ref().and_then(RowStatus::verdict);
                lists_votes(row.kind)
                    && entry.fingerprint == row.fingerprint
                    && verdict.is_none_or(|verdict| verdict == CheckState::Passed)
            }
        };
        row.listed_at > Some(entry.requested_at) && !is_settled
    }

    fn start(&mut self, rows: &[&StatusRow], now: WallTime, load: Load<Vec<(u64, RowStatus)>>) {
        for row in rows {
            let earlier = self.entries.remove(&row.storage_key);
            let answer_asked_at = earlier.as_ref().map_or(now, |entry| entry.answer_asked_at);
            let latest = earlier.and_then(|entry| entry.latest);
            let fingerprint = row.fingerprint;
            let entry = Entry {
                requested_at: now,
                answer_asked_at,
                fingerprint,
                phase: Phase::Running,
                latest,
            };
            self.entries.insert(row.storage_key.clone(), entry);
        }
        let rows = rows.iter().map(|row| (row.storage_key.clone(), row.number)).collect();
        self.running.push(Running { rows, load });
    }

    /// Moves finished answers in. Where an answer brought the reviewers (shown instead of the
    /// listing's, see [`Self::reviewers`]), the user's writes on them apply as they do to the
    /// listing's rows: to every answer that arrives, and to all once a write was logged since.
    pub(crate) fn poll(&mut self, writes: &Writes, now: f64) {
        let mut answered = Vec::new();
        let mut index = 0;
        while index < self.running.len() {
            if !self.running[index].load.poll() {
                index += 1;
                continue;
            }
            let Running { rows, load } = self.running.swap_remove(index);
            for (storage_key, number) in rows {
                let Some(entry) = self.entries.get_mut(&storage_key) else {
                    continue;
                };
                match &load {
                    Load::Ready(answers) => {
                        entry.phase = Phase::Done;
                        entry.answer_asked_at = entry.requested_at;
                        entry.latest = answers
                            .iter()
                            .find(|(answered, _)| *answered == number)
                            .map(|(_, status)| status.clone());
                        answered.push(storage_key);
                    }
                    Load::Failed(message) => entry.phase = Phase::Failed(message.clone()),
                    Load::Idle | Load::Loading(_) => {}
                }
            }
        }
        let is_behind = self.writes_seen != writes.last();
        self.writes_seen = writes.last();
        for (storage_key, entry) in &mut self.entries {
            if !is_behind && !answered.contains(storage_key) {
                continue;
            }
            let reviewers = entry.latest.as_mut().and_then(|status| status.reviewers.as_mut());
            if let Some(reviewers) = reviewers {
                writes.settle_reviewers(storage_key, reviewers, now);
            }
        }
    }

    /// `row`'s answer as if it had arrived.
    #[cfg(test)]
    pub(super) fn answered_for_test(&mut self, row: &StatusRow, status: RowStatus) {
        self.insert_for_test(row, Phase::Done, Some(status));
    }

    /// `row`'s request as if it had just left.
    #[cfg(test)]
    pub(super) fn running_for_test(&mut self, row: &StatusRow) {
        self.insert_for_test(row, Phase::Running, None);
    }

    /// `row`'s request as if it had failed with `message`.
    #[cfg(test)]
    pub(super) fn failed_for_test(&mut self, row: &StatusRow, message: &str) {
        self.insert_for_test(row, Phase::Failed(message.to_owned()), None);
    }

    /// `row`'s entry in `phase` with the answer `latest`, asked for when its listing answered.
    #[cfg(test)]
    fn insert_for_test(&mut self, row: &StatusRow, phase: Phase, latest: Option<RowStatus>) {
        let asked_at = row.listed_at.unwrap_or(WallTime::from_unix_millis(0));
        let fingerprint = row.fingerprint;
        let entry =
            Entry { requested_at: asked_at, answer_asked_at: asked_at, fingerprint, phase, latest };
        self.entries.insert(row.storage_key.clone(), entry);
    }
}

/// Asks for the checks of the rows on screen that need them, unless the window is inactive (then
/// they wait). Rows of one repository that a platform batches go out in one request.
pub(crate) fn want(statuses: &mut RowStatuses, services: &mut Services, visible: &[StatusRow]) {
    let is_active = services.background.ctx().input(|input| is_window_active(input.viewport()));
    if !is_active {
        return;
    }
    let now = services.wall_now();
    for row in visible {
        if statuses.running.len() >= MAX_RUNNING || !statuses.is_due(row) {
            continue;
        }
        let rows: Vec<&StatusRow> = match plan(row) {
            Plan::NotOffered(_) => continue,
            Plan::Single => vec![row],
            Plan::Batch => visible
                .iter()
                .filter(|other| {
                    other.connection_id == row.connection_id
                        && other.repository_key == row.repository_key
                        && (other.storage_key == row.storage_key || statuses.is_due(other))
                })
                .fold(Vec::new(), |mut rows, other| {
                    if rows.iter().all(|known: &&StatusRow| known.number != other.number) {
                        rows.push(other);
                    }
                    rows
                }),
        };
        let Some(provider) = services.provider(&row.connection_id) else {
            continue;
        };
        let repository = row.repository_key.clone();
        let numbers: Vec<u64> = rows.iter().map(|row| row.number).collect();
        let mut load = Load::Idle;
        // The rows are on screen: they go before read-ahead and line counts at the host's gate.
        load.start(
            &services.background,
            http::in_class(Class::Visible, async move {
                provider.row_statuses(&repository, &numbers).await
            }),
        );
        statuses.start(&rows, now, load);
    }
}

#[cfg(test)]
mod tests {
    use review_core::Check;
    use review_core::http::Api;

    use super::*;

    fn row(kind: ProviderKind, has_token: bool) -> StatusRow {
        StatusRow {
            connection_id: "c".into(),
            kind,
            has_token,
            repository_key: "group/app".into(),
            number: 7,
            storage_key: "c|group/app|7".into(),
            listed_at: Some(at(10)),
            fingerprint: 1,
        }
    }

    /// `seconds` after the epoch.
    fn at(seconds: i64) -> WallTime {
        WallTime::from_unix_millis(seconds * 1000)
    }

    fn status(state: CheckState) -> RowStatus {
        RowStatus { checks: vec![Check::new("build", state)], ..RowStatus::default() }
    }

    fn reviewer(id: &str, vote: ReviewVote) -> Reviewer {
        let identity = review_core::UserIdentity {
            id: id.into(),
            display_name: id.into(),
            login: None,
            avatar_url: None,
        };
        Reviewer { identity, vote, is_required: false, is_group: false }
    }

    #[test]
    fn a_settled_row_asks_again_only_when_the_listing_shows_it_changed() {
        let mut statuses = RowStatuses::default();
        let listed = row(ProviderKind::AzureDevOps, true);
        assert!(statuses.is_due(&listed), "never asked");
        statuses.answered_for_test(&listed, status(CheckState::Passed));
        assert!(!statuses.is_due(&listed));
        let relisted = StatusRow { listed_at: Some(at(30)), ..listed.clone() };
        assert!(!statuses.is_due(&relisted), "listed again, unchanged and passed");
        let pushed = StatusRow { fingerprint: 2, ..relisted };
        assert!(statuses.is_due(&pushed), "a push, an update, a vote or a new rollup");
        assert!(
            !statuses.is_due(&StatusRow { listed_at: Some(at(10)), ..pushed }),
            "the listing has not answered since the request"
        );
        let no_checks = StatusRow { storage_key: "c|group/app|8".into(), number: 8, ..listed };
        statuses.answered_for_test(&no_checks, RowStatus::default());
        let relisted = StatusRow { listed_at: Some(at(30)), ..no_checks };
        assert!(!statuses.is_due(&relisted), "no checks, no verdict to follow");
    }

    /// A vote may leave the listing as it was where it does not list them (GitLab, GitHub): their
    /// rows ask again with every relist. Azure DevOps lists the votes, so a passed row does not.
    #[test]
    fn a_relist_renews_the_votes_the_listing_cannot_show() {
        for (kind, asks_again) in [
            (ProviderKind::GitLab, true),
            (ProviderKind::GitHub, true),
            (ProviderKind::AzureDevOps, false),
        ] {
            let mut statuses = RowStatuses::default();
            let listed = row(kind, true);
            statuses.answered_for_test(&listed, status(CheckState::Passed));
            assert!(!statuses.is_due(&listed), "{kind:?}: the listing has not answered since");
            let relisted = StatusRow { listed_at: Some(at(30)), ..listed.clone() };
            assert_eq!(statuses.is_due(&relisted), asks_again, "{kind:?}");
        }
    }

    /// F5, a revisit, a warm, a beat and a catch-up all move the listing time, which alone renews
    /// the rows.
    #[test]
    fn a_revisit_renews_row_statuses() {
        for kind in [ProviderKind::GitLab, ProviderKind::GitHub] {
            let mut statuses = RowStatuses::default();
            let listed = row(kind, true);
            statuses.answered_for_test(&listed, status(CheckState::Passed));
            let revisited = StatusRow { listed_at: Some(at(30)), ..listed };
            assert!(statuses.is_due(&revisited), "{kind:?}: settled, unchanged, relisted");
        }
    }

    #[test]
    fn a_failed_row_with_a_running_check_is_asked_again() {
        for kind in [ProviderKind::AzureDevOps, ProviderKind::GitLab, ProviderKind::GitHub] {
            let mut statuses = RowStatuses::default();
            let listed = row(kind, true);
            let checks = vec![
                Check::new("lint", CheckState::Failed),
                Check::new("build", CheckState::Pending),
            ];
            let failed = RowStatus { checks, ..RowStatus::default() };
            assert_eq!(failed.verdict(), Some(CheckState::Failed), "failed outranks running");
            statuses.answered_for_test(&listed, failed);
            let relisted = StatusRow { listed_at: Some(at(30)), ..listed };
            assert!(statuses.is_due(&relisted), "{kind:?}: the running check may still pass");
        }
    }

    #[test]
    fn an_azure_row_not_passed_is_asked_again_on_relist() {
        for state in [CheckState::Failed, CheckState::Pending, CheckState::Neutral] {
            let mut statuses = RowStatuses::default();
            let listed = row(ProviderKind::AzureDevOps, true);
            statuses.answered_for_test(&listed, status(state));
            assert!(!statuses.is_due(&listed), "{state:?}: not relisted");
            let relisted = StatusRow { listed_at: Some(at(30)), ..listed };
            assert!(statuses.is_due(&relisted), "{state:?}: a re-queued policy may pass now");
        }
        let mut summary = cv_testkit::samples::summary("group/app", 7);
        let before = fingerprint(&summary);
        summary.checks = Some(RunStatus::Succeeded);
        assert_ne!(fingerprint(&summary), before, "the listing's rollup changes the fingerprint");
    }

    #[test]
    fn a_row_with_a_request_in_flight_is_not_asked_twice() {
        for kind in [ProviderKind::AzureDevOps, ProviderKind::GitLab, ProviderKind::GitHub] {
            let mut statuses = RowStatuses::default();
            let listed = row(kind, true);
            statuses.running_for_test(&listed);
            let relisted = StatusRow { listed_at: Some(at(30)), fingerprint: 2, ..listed };
            assert!(!statuses.is_due(&relisted), "{kind:?}: relisted and changed, but on its way");
        }
    }

    /// The listing answered after the answer's request: its rollup and its votes win where they
    /// differ, also while the next request runs; the answer wins again once it is newer.
    #[test]
    fn a_listing_newer_than_a_row_status_wins() {
        let mut statuses = RowStatuses::default();
        let listed = row(ProviderKind::GitHub, true);
        let ann_pending = vec![reviewer("ann", ReviewVote::None)];
        let answer =
            RowStatus { reviewers: Some(ann_pending.clone()), ..status(CheckState::Failed) };
        statuses.answered_for_test(&listed, answer.clone());
        let passed = Some(RunStatus::Succeeded);
        let ann_approved = vec![reviewer("ann", ReviewVote::Approved)];
        assert_eq!(statuses.checks(&listed, passed), ChecksShown::Known(&answer), "not newer");
        assert_eq!(statuses.reviewers(&listed, &ann_approved), ann_pending.as_slice());

        let relisted = StatusRow { listed_at: Some(at(30)), ..listed.clone() };
        assert_eq!(statuses.checks(&relisted, passed), ChecksShown::Rollup(CheckState::Passed));
        let failed = Some(RunStatus::Failed);
        assert_eq!(statuses.checks(&relisted, failed), ChecksShown::Known(&answer), "the same");
        assert_eq!(statuses.checks(&relisted, None), ChecksShown::Known(&answer), "no rollup");
        assert_eq!(statuses.reviewers(&relisted, &ann_approved), ann_approved.as_slice());
        let asked_only = [reviewer("ann", ReviewVote::None), reviewer("bo", ReviewVote::None)];
        assert_eq!(
            statuses.reviewers(&relisted, &asked_only),
            ann_pending.as_slice(),
            "a listing without votes keeps the answer's"
        );

        statuses.start(&[&relisted], at(40), Load::Idle);
        assert_eq!(
            statuses.checks(&relisted, passed),
            ChecksShown::Rollup(CheckState::Passed),
            "the old answer stays overruled while the next one loads"
        );
        statuses.answered_for_test(&relisted, answer.clone());
        assert_eq!(statuses.checks(&relisted, passed), ChecksShown::Known(&answer), "newer now");
    }

    #[test]
    fn running_checks_and_failures_ask_again_with_the_next_listing() {
        let mut statuses = RowStatuses::default();
        let listed = row(ProviderKind::GitLab, true);
        statuses.answered_for_test(&listed, status(CheckState::Pending));
        assert!(!statuses.is_due(&listed));
        let relisted = StatusRow { listed_at: Some(at(30)), ..listed.clone() };
        assert!(statuses.is_due(&relisted), "a running check shows its outcome after a refresh");
        statuses.failed_for_test(&listed, "403 Forbidden");
        assert_eq!(statuses.checks(&listed, None), ChecksShown::Unknown("403 Forbidden"));
        assert!(statuses.is_due(&relisted), "a failure is tried again with the next listing");
    }

    #[test]
    fn adding_me_as_reviewer_shows_me_where_the_answer_brought_the_reviewers() {
        use review_core::{ReviewVote, UserIdentity};

        use cv_runtime::route::PullRequestKey;
        use cv_services::writes::{Added, Effect};

        let me = UserIdentity {
            id: "1".into(),
            display_name: "Ada".into(),
            login: Some("ada".into()),
            avatar_url: None,
        };
        let key = |number| PullRequestKey {
            connection_id: "c".into(),
            repository_key: "group/app".into(),
            number,
        };
        let mut statuses = RowStatuses::default();
        let mut writes = Writes::default();
        let listed = row(ProviderKind::GitLab, true);
        let with_votes = RowStatus { reviewers: Some(Vec::new()), ..status(CheckState::Passed) };
        statuses.answered_for_test(&listed, with_votes);
        let added = Effect::ReviewerAdded(Added::Me);
        assert!(writes.logged_for_test(&key(7), added.clone(), Some(me.clone()), 1.0));
        statuses.poll(&writes, 1.0);
        statuses.poll(&writes, 1.0);
        let shown = statuses.reviewers(&listed, &[]);
        assert_eq!(shown.len(), 1, "listed once: {shown:?}");
        assert_eq!(shown[0].identity, me);
        assert_eq!(shown[0].vote, ReviewVote::None, "pending, no vote");

        // An answer without reviewers keeps showing the listing's, which the page updates itself.
        let other = StatusRow { storage_key: "c|group/app|8".into(), number: 8, ..listed };
        statuses.answered_for_test(&other, status(CheckState::Passed));
        assert!(writes.logged_for_test(&key(8), added, Some(me), 2.0));
        statuses.poll(&writes, 2.0);
        assert_eq!(statuses.reviewers(&other, &[]), []);
    }

    /// A pause holds a row's request back only where it pauses the kind the request goes out with:
    /// GraphQL for the batched platforms, REST for Azure DevOps' policy evaluations.
    #[test]
    fn a_running_request_is_held_by_the_pause_of_its_kind_only() {
        for (kind, held_by, goes_on_under) in [
            (ProviderKind::GitLab, Api::GraphQl, Api::Rest),
            (ProviderKind::GitHub, Api::GraphQl, Api::Rest),
            (ProviderKind::AzureDevOps, Api::Rest, Api::GraphQl),
        ] {
            let mut statuses = RowStatuses::default();
            let listed = row(kind, true);
            assert!(!statuses.is_held(&listed, &Pauses::of_test("c", held_by)), "{kind:?}: idle");
            statuses.running_for_test(&listed);
            assert!(statuses.is_held(&listed, &Pauses::of_test("c", held_by)), "{kind:?}");
            assert!(!statuses.is_held(&listed, &Pauses::of_test("c", goes_on_under)), "{kind:?}");
            assert!(
                !statuses.is_held(&listed, &Pauses::of_test("other", held_by)),
                "{kind:?}: another connection's pause"
            );
        }
    }

    #[test]
    fn rows_without_a_token_show_why_and_keep_the_listings_rollup() {
        let statuses = RowStatuses::default();
        for kind in [ProviderKind::AzureDevOps, ProviderKind::GitHub, ProviderKind::GitLab] {
            let anonymous = row(kind, false);
            assert!(matches!(plan(&anonymous), Plan::NotOffered(_)), "{kind:?}");
            assert!(
                matches!(statuses.checks(&anonymous, None), ChecksShown::Unknown(why) if why.contains("token")),
                "{kind:?}"
            );
        }
        let with_rollup =
            statuses.checks(&row(ProviderKind::GitHub, false), Some(RunStatus::Failed));
        assert_eq!(with_rollup, ChecksShown::Rollup(CheckState::Failed));
        assert_eq!(
            statuses.checks(&row(ProviderKind::GitHub, true), Some(RunStatus::Running)),
            ChecksShown::Rollup(CheckState::Pending),
            "the listing's state shows until the checks arrive"
        );
        assert_eq!(statuses.checks(&row(ProviderKind::GitLab, true), None), ChecksShown::Loading);
    }
}
