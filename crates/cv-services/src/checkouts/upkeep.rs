//! Keeping a checkout current once it exists: when the page sees a new head of the pull request,
//! the checkout follows it silently where nothing of the user's can be lost
//! (`review_git::checkout::update`); otherwise it stays and says how far behind it is and why.
//! No toast, no popover, no focus change: each update only adds a line to the checkout's log. One
//! update (or removal) per checkout at a time, and none while its checkout job runs.
//!
//! An update that ends without a verdict (git failed while it supplied the head, the task was
//! lost) is tried again on the frames' clock after [`retry_delay`]; one with a verdict (updated,
//! local commits, changed files, no branch, a refused merge or reset) waits for the next head or
//! the user's "Update checkout". The update that lands without a verdict asks for a repaint at
//! its retry time, so an idle window wakes for it.
//!
//! Removing a worktree also lives here: asked once, and once more when the worktree has changes.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use review_core::short_sha;
use review_git::GitMirror;
use review_git::checkout::{
    self, Blocked, Changes, CheckoutError, Event, LocalRepo, OwnBranch, Removal, UpdateOutcome,
    UpdateRequest, Updated,
};
use review_store::checkouts::CheckoutRecord;

use cv_runtime::background::{Background, TASK_LOST, Task, TaskPoll};
use cv_runtime::route::PullRequestKey;
use cv_widgets::numbers::counted;
use cv_widgets::progress_log::{ProgressLog, redact, timestamp};

/// How a checkout stands against the pull request's head the page last saw.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    /// Commits of the pull request the checkout lacks; `None` when that could not be told (git
    /// failed before the head reached the clone or while it counted, the task was lost, or the
    /// branch is gone).
    pub behind: Option<usize>,
    /// Why the last update changed nothing.
    pub blocked: Option<Blocked>,
    pub is_updating: bool,
}

/// Where a removal stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemovalState {
    Removing,
    /// The worktree has changes; removing it needs a second yes.
    Changed(Vec<String>),
    Failed(String),
}

struct UpdateResult {
    outcome: Result<UpdateOutcome, CheckoutError>,
    head: String,
    behind: Option<usize>,
    log: Vec<String>,
}

/// The first wait before an update without a verdict is tried again; our own number.
const FIRST_RETRY_SECS: f64 = 10.0;
/// The longest such wait; our own number.
const LAST_RETRY_SECS: f64 = 300.0;

/// The wait before the next try after `failures` updates of one head ended without a verdict:
/// 10 s, doubling up to 5 min.
fn retry_delay(failures: u32) -> f64 {
    let doublings = failures.saturating_sub(1).min(16);
    (FIRST_RETRY_SECS * f64::from(1u32 << doublings)).min(LAST_RETRY_SECS)
}

/// The head an update last ran for and, when it ended without a verdict, when to try again.
struct Tried {
    head: String,
    /// Updates of this head in a row that ended without a verdict.
    failures: u32,
    /// The frames' time (egui's input time) the next try is due at.
    retry_at: Option<f64>,
}

#[derive(Default)]
pub(super) struct Upkeep {
    statuses: HashMap<PullRequestKey, Status>,
    /// The head an update last ran for: a head with a verdict is tried once.
    tried: HashMap<PullRequestKey, Tried>,
    updates: HashMap<PullRequestKey, Task<UpdateResult>>,
    removals: HashMap<PullRequestKey, Task<Result<Removal, CheckoutError>>>,
    removal_states: HashMap<PullRequestKey, RemovalState>,
}

/// What a finished update or removal asks of the records.
pub(super) enum Change {
    /// The checkout reached `head`; the lines go to its log.
    Updated {
        key: PullRequestKey,
        head: String,
        log: Vec<String>,
    },
    /// The checkout stayed; the lines go to its log.
    Stayed {
        key: PullRequestKey,
        log: Vec<String>,
    },
    Removed(PullRequestKey),
}

impl Upkeep {
    pub(super) fn status(&self, key: &PullRequestKey) -> Option<&Status> {
        self.statuses.get(key)
    }

    pub(super) fn removal(&self, key: &PullRequestKey) -> Option<&RemovalState> {
        self.removal_states.get(key)
    }

    pub(super) fn is_busy(&self, key: &PullRequestKey) -> bool {
        self.updates.contains_key(key) || self.removals.contains_key(key)
    }

    /// A new head, or the head whose last update ended without a verdict once its retry is due
    /// at `now` (egui's input time).
    pub(super) fn wants_update(&self, key: &PullRequestKey, head: &str, now: f64) -> bool {
        self.tried.get(key).is_none_or(|tried| {
            tried.head != head || tried.retry_at.is_some_and(|retry_at| retry_at <= now)
        })
    }

    /// When the update of `head` is tried again, if it ended without a verdict.
    pub(super) fn retry_at(&self, key: &PullRequestKey, head: &str) -> Option<f64> {
        self.tried.get(key).filter(|tried| tried.head == head).and_then(|tried| tried.retry_at)
    }

    /// Fetches `head` from the mirror and moves the checkout's branch to it where that is safe.
    pub(super) fn update(
        &mut self,
        record: &CheckoutRecord,
        key: &PullRequestKey,
        mirror: Arc<GitMirror>,
        head: &str,
        background: &Background,
    ) {
        self.starts(key, head);
        let request = UpdateRequest {
            clone: record.clone.clone(),
            branch: record.branch.clone(),
            head: head.to_owned(),
            recorded: Some(record.head.clone()),
            pull_ref: record.pull_ref.clone(),
        };
        let ctx = background.ctx();
        let task = background.spawn(async move {
            let log = Mutex::new(ProgressLog::default());
            let events = |event: Event| {
                if let Event::Git(event) = event {
                    log.lock().unwrap_or_else(PoisonError::into_inner).report_git(event);
                }
            };
            let outcome = checkout::update(&mirror, &request, &events).await;
            let behind = match &outcome {
                Ok(UpdateOutcome::Updated(_)) => Some(0),
                Ok(UpdateOutcome::Blocked(_)) | Err(_) => behind(&request).await,
            };
            ctx.request_repaint();
            let log = log.into_inner().unwrap_or_else(PoisonError::into_inner);
            UpdateResult {
                outcome,
                head: request.head,
                behind,
                log: log.text().lines().map(str::to_owned).collect(),
            }
        });
        self.updates.insert(key.clone(), task);
    }

    /// An update of `key` to `head` starts: it is the head tried last, and no retry is due while
    /// it runs. The failures in a row count on while the head stays.
    fn starts(&mut self, key: &PullRequestKey, head: &str) {
        let failures = self
            .tried
            .get(key)
            .filter(|tried| tried.head == head)
            .map_or(0, |tried| tried.failures);
        self.tried.insert(key.clone(), Tried { head: head.to_owned(), failures, retry_at: None });
        self.statuses.entry(key.clone()).or_default().is_updating = true;
    }

    /// Removes the checkout's worktree; `changes` is [`Changes::Discard`] after the second yes for
    /// one with changes.
    pub(super) fn remove(
        &mut self,
        record: &CheckoutRecord,
        key: &PullRequestKey,
        changes: Changes,
        background: &Background,
    ) {
        let (clone, path) = (record.clone.clone(), record.path.clone());
        let own = record.is_own_branch.then(|| (record.branch.clone(), record.head.clone()));
        self.removal_states.insert(key.clone(), RemovalState::Removing);
        let task = background.spawn(async move {
            let own_branch = own
                .as_ref()
                .map(|(name, tip)| OwnBranch { name: name.as_str(), tip: tip.as_str() });
            checkout::remove_worktree(&clone, &path, changes, own_branch).await
        });
        self.removals.insert(key.clone(), task);
    }

    /// Forgets everything about a checkout whose record goes.
    pub(super) fn forget(&mut self, key: &PullRequestKey) {
        self.statuses.remove(key);
        self.tried.remove(key);
        self.removal_states.remove(key);
    }

    /// Forgets a removal's second question or failure (the user kept the worktree).
    pub(super) fn keep(&mut self, key: &PullRequestKey) {
        self.removal_states.remove(key);
    }

    /// Applies finished updates and removals; `ctx` is the frame's, whose input time is the clock
    /// a retry is due on and which is woken at that time.
    pub(super) fn poll(&mut self, ctx: &egui::Context) -> Vec<Change> {
        let now = ctx.input(|input| input.time);
        let mut changes = Vec::new();
        let mut finished = Vec::new();
        for (key, task) in &mut self.updates {
            match task.poll() {
                TaskPoll::Pending => {}
                TaskPoll::Done(result) => finished.push((key.clone(), Some(result))),
                TaskPoll::Lost => finished.push((key.clone(), None)),
            }
        }
        for (key, result) in finished {
            self.updates.remove(&key);
            changes.push(self.updated(key, result, ctx, now));
        }
        let mut removed = Vec::new();
        for (key, task) in &mut self.removals {
            match task.poll() {
                TaskPoll::Pending => {}
                TaskPoll::Done(result) => removed.push((key.clone(), result)),
                TaskPoll::Lost => {
                    removed.push((key.clone(), Err(CheckoutError::Git(TASK_LOST.into()))));
                }
            }
        }
        for (key, result) in removed {
            self.removals.remove(&key);
            match result {
                Ok(Removal::Removed) => {
                    self.removal_states.remove(&key);
                    self.statuses.remove(&key);
                    self.tried.remove(&key);
                    changes.push(Change::Removed(key));
                }
                Ok(Removal::Changed(files)) => {
                    self.removal_states.insert(key, RemovalState::Changed(files));
                }
                Err(error) => {
                    self.removal_states.insert(key, RemovalState::Failed(error.to_string()));
                }
            }
        }
        changes
    }

    /// Lands a finished update (`None`: its task was lost); `now` is egui's input time, from which
    /// an update without a verdict is tried again, and `ctx` is woken at that retry.
    fn updated(
        &mut self,
        key: PullRequestKey,
        result: Option<UpdateResult>,
        ctx: &egui::Context,
        now: f64,
    ) -> Change {
        let has_verdict = result.as_ref().is_some_and(|result| result.outcome.is_ok());
        if let Some(tried) = self.tried.get_mut(&key) {
            if has_verdict {
                tried.failures = 0;
            } else {
                tried.failures = tried.failures.saturating_add(1);
                let delay = retry_delay(tried.failures);
                tried.retry_at = Some(now + delay);
                ctx.request_repaint_after(std::time::Duration::from_secs_f64(delay));
            }
        }
        let Some(result) = result else {
            // Lost tasks keep the sentinel message; `reason` words it without blaming git.
            let blocked = Blocked::Refused(TASK_LOST.into());
            let stamp = timestamp(time::OffsetDateTime::now_utc());
            let log = vec![format!("{stamp}  Not updated: {}", reason(&blocked))];
            self.statuses
                .insert(key.clone(), Status { blocked: Some(blocked), ..Status::default() });
            return Change::Stayed { key, log };
        };
        let stamp = timestamp(time::OffsetDateTime::now_utc());
        let mut log = result.log;
        let outcome = result
            .outcome
            .unwrap_or_else(|error| UpdateOutcome::Blocked(Blocked::Refused(error.to_string())));
        match outcome {
            UpdateOutcome::Updated(updated) => {
                self.statuses.insert(key.clone(), Status { behind: Some(0), ..Status::default() });
                let how = match updated {
                    Updated::UpToDate => "already there".to_owned(),
                    Updated::FastForwarded { from } => {
                        format!("fast-forward from {}", short_sha(&from))
                    }
                    Updated::Moved { from } => {
                        format!("followed a force-push from {}", short_sha(&from))
                    }
                };
                log.push(format!("{stamp}  Updated to {} ({how})", short_sha(&result.head)));
                Change::Updated { key, head: result.head, log }
            }
            UpdateOutcome::Blocked(blocked) => {
                log.push(format!("{stamp}  Not updated: {}", reason(&blocked)));
                let status =
                    Status { behind: result.behind, blocked: Some(blocked), is_updating: false };
                self.statuses.insert(key.clone(), status);
                Change::Stayed { key, log }
            }
        }
    }
}

/// How many of the head's commits the branch lacks; `None` when that cannot be told (the branch
/// is gone, the head never reached the clone, or git failed).
async fn behind(request: &UpdateRequest) -> Option<usize> {
    let repo = LocalRepo::new(&request.clone);
    let tip = repo.branch_tip(&request.branch).await.ok()??;
    repo.behind(&tip, &request.head).await.ok()
}

/// Why a checkout was not updated, for its log and the menu's Update item.
pub fn reason(blocked: &Blocked) -> String {
    match blocked {
        Blocked::Changed(files) => {
            format!("{} in the checkout", counted(files.len(), "changed file", "changed files"))
        }
        Blocked::LocalCommits(commits) => {
            let commits = counted(commits.len(), "local commit", "local commits");
            format!("{commits} not in the pull request")
        }
        // A lost task: git refused nothing, and the update is tried again on its own.
        Blocked::Refused(message) if message == TASK_LOST => {
            "the update stopped unexpectedly; trying again".to_owned()
        }
        Blocked::Refused(message) => {
            // git's own error line, not the progress lines a fetch writes before it.
            let mut lines = message.lines();
            let error = lines.clone().find(|line| {
                let line = line.trim_start();
                line.starts_with("error:") || line.starts_with("fatal:")
            });
            let first = error.or_else(|| lines.next()).unwrap_or(message);
            redact(&format!("git refused: {}", first.trim()))
        }
        Blocked::NoBranch => "the branch is gone".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex, PoisonError};
    use std::time::Duration;

    use review_git::checkout::{Blocked, CheckoutError, UpdateOutcome};

    use super::{Change, UpdateResult, Upkeep};
    use cv_runtime::route::PullRequestKey;

    fn key() -> PullRequestKey {
        PullRequestKey { connection_id: "gh".into(), repository_key: "acme/app".into(), number: 7 }
    }

    fn result(outcome: Result<UpdateOutcome, CheckoutError>) -> UpdateResult {
        UpdateResult { outcome, head: "def".into(), behind: None, log: Vec::new() }
    }

    /// A context that records the delay of every repaint request made on it.
    fn watched_context() -> (egui::Context, Arc<Mutex<Vec<Duration>>>) {
        let ctx = egui::Context::default();
        let delays = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&delays);
        ctx.set_repaint_observer(move |info| {
            seen.lock().unwrap_or_else(PoisonError::into_inner).push(info.delay);
        });
        (ctx, delays)
    }

    fn taken(delays: &Mutex<Vec<Duration>>) -> Vec<Duration> {
        std::mem::take(&mut *delays.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Regression: an update that failed while git supplied the head was marked as tried for that
    /// head and never tried again, so the checkout stayed stale until the next push. Without a
    /// verdict it is wanted again once the backoff passed (10 s, then 20 s), and the frame that
    /// lands it asks for a repaint at that time so an idle window wakes; a verdict (local
    /// commits) is never retried on a timer and wakes nothing.
    #[test]
    fn an_update_without_a_verdict_is_tried_again_after_its_backoff() {
        let (key, mut upkeep) = (key(), Upkeep::default());
        let (ctx, delays) = watched_context();
        upkeep.starts(&key, "def");
        let failed = Err(CheckoutError::Git("cannot lock ref 'refs/codeview/pull/7/head'".into()));
        upkeep.updated(key.clone(), Some(result(failed)), &ctx, 100.0);
        assert_eq!(taken(&delays), [Duration::from_secs(10)], "the window wakes at the retry");
        assert!(!upkeep.wants_update(&key, "def", 109.0), "not before the backoff");
        assert_eq!(upkeep.retry_at(&key, "def"), Some(110.0));
        assert!(upkeep.wants_update(&key, "def", 110.0), "tried again once it passed");
        assert!(upkeep.wants_update(&key, "abc", 100.0), "a new head is always wanted");

        upkeep.starts(&key, "def");
        assert!(!upkeep.wants_update(&key, "def", 1_000.0), "not while it runs");
        let change = upkeep.updated(key.clone(), None, &ctx, 120.0);
        assert_eq!(upkeep.retry_at(&key, "def"), Some(140.0), "a lost task doubles the wait");
        assert_eq!(taken(&delays), [Duration::from_secs(20)]);
        let Change::Stayed { log, .. } = change else {
            panic!("a lost update leaves the checkout");
        };
        let [line] = log.as_slice() else {
            panic!("one line for the lost update: {log:?}");
        };
        assert!(
            line.ends_with("Not updated: the update stopped unexpectedly; trying again"),
            "a lost task blames no git: {line}"
        );
        let status = upkeep.status(&key).expect("a lost update has a status");
        let blocked = status.blocked.as_ref().expect("a lost update is blocked");
        assert_eq!(super::reason(blocked), "the update stopped unexpectedly; trying again");
        assert_eq!(status.behind, None, "nobody counted the distance");

        upkeep.starts(&key, "def");
        let local =
            Ok(UpdateOutcome::Blocked(Blocked::LocalCommits(vec!["abc1234  Notes".into()])));
        upkeep.updated(key.clone(), Some(result(local)), &ctx, 200.0);
        assert!(!upkeep.wants_update(&key, "def", 1.0e9), "a verdict is never retried");
        assert_eq!(upkeep.retry_at(&key, "def"), None);
        assert!(taken(&delays).is_empty(), "a verdict wakes nothing");
    }

    /// A failed fetch's message starts with its progress; the reason names git's error line.
    #[test]
    fn a_refusal_names_gits_error_line_not_its_progress() {
        let message = "git failed: remote: Total 4 (delta 1), reused 3 (delta 0)\n\
                       error: cannot lock ref 'refs/codeview/pull/7/head': File exists.\n\
                       Another git process seems to be running in this repository";
        assert_eq!(
            super::reason(&Blocked::Refused(message.into())),
            "git refused: error: cannot lock ref 'refs/codeview/pull/7/head': File exists."
        );
        assert_eq!(
            super::reason(&Blocked::Refused("untracked file".into())),
            "git refused: untracked file"
        );
    }

    /// Regression: the "Not updated" line carries git's message, and the Log panel no longer hides
    /// a token in it on screen, so it has to reach the log redacted.
    #[test]
    fn a_refused_update_is_stored_redacted() {
        let key = key();
        let refused = "fatal: unable to access https://ci:ghp_secret123@github.com/acme/app";
        let shown = super::reason(&Blocked::Refused(refused.into()));
        assert!(!shown.contains("ghp_secret123"), "the menu shows it redacted too: {shown}");
        let refusal = Ok(UpdateOutcome::Blocked(Blocked::Refused(refused.into())));
        let result = UpdateResult { behind: Some(2), ..result(refusal) };
        let change = Upkeep::default().updated(key, Some(result), &egui::Context::default(), 0.0);
        let Change::Stayed { log, .. } = change else {
            panic!("the checkout stays when git refuses");
        };
        let [line] = log.as_slice() else {
            panic!("one line for the refusal: {log:?}");
        };
        assert!(line.contains("Not updated: git refused"), "{line}");
        assert!(!line.contains("ghp_secret123"), "{line}");
    }
}
