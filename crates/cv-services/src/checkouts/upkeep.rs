//! Keeping a checkout current once it exists: when the page sees a new head of the pull request,
//! the checkout follows it silently where nothing of the user's can be lost
//! (`review_git::checkout::update`); otherwise it stays and says how far behind it is and why.
//! No toast, no popover, no focus change: each update only adds a line to the checkout's log. One
//! update (or removal) per checkout at a time, and none while its checkout job runs.
//!
//! An update that ends without a verdict (git failed while it supplied the head, the task was
//! lost) is tried again on the frames' clock after [`retry_delay`], at most [`MAX_RETRIES`] times
//! per head; after that only a new head or the user's "Update checkout" tries again, which also
//! starts the count again. One with a verdict (updated, local commits, changed files, no branch,
//! a refused merge or reset) waits for the next head or the user's "Update checkout". The update
//! that lands without a verdict asks for a repaint at its retry time, and each frame before it
//! asks again ([`Upkeep::wake_for_retry`]), so an idle window wakes for it.
//!
//! A head that fails again without a verdict on the timer adds only its "Not updated" line to the
//! record's log, not the progress lines again, and nothing when the log's last line says the
//! same: the retries neither push the checkout's history out of its log nor write the file each
//! time. The user's "Update checkout" is never such a repeat: its progress and its line reach the
//! log, so the Log panel shows the attempt even when it fails as the one before it.
//!
//! Removing a worktree also lives here: asked once, and once more when the worktree has changes.

use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use review_core::short_sha;
use review_git::GitMirror;
use review_git::checkout::{
    self, Blocked, Changes, CheckoutError, Event, LocalRepo, OwnBranch, Removal, UpdateOutcome,
    UpdateRequest, Updated,
};
use review_store::checkouts::{CheckoutRecord, CheckoutRecords};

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
/// How often the timer tries one head again before it leaves it to the user; our own number:
/// 10, 20, 40, 80, 160 and 300 s, about ten minutes.
const MAX_RETRIES: u32 = 6;

/// The wait before the next try after `failures` updates of one head ended without a verdict:
/// 10 s, doubling up to 5 min.
fn retry_delay(failures: u32) -> f64 {
    let doublings = failures.saturating_sub(1).min(16);
    (FIRST_RETRY_SECS * f64::from(1u32 << doublings)).min(LAST_RETRY_SECS)
}

/// The head an update last ran for and, when it ended without a verdict, when to try again.
struct Tried {
    head: String,
    /// Updates of this head in a row that ended without a verdict, counted since the head was
    /// new or the user asked for the update; they set the backoff and end the timer's tries.
    failures: u32,
    /// The last update of this head ended without a verdict; the next such end is a repeat.
    is_failing: bool,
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
    /// The same head failed again without a verdict: its "Not updated" line goes to the log,
    /// unless the log's last line says the same.
    Repeated {
        key: PullRequestKey,
        line: String,
    },
    Removed(PullRequestKey),
}

impl Change {
    /// Writes the change to the records and saves them; a repeat that adds nothing saves nothing.
    pub(super) fn apply(self, records: &mut CheckoutRecords) -> io::Result<()> {
        let (key, head, log) = match self {
            Self::Updated { key, head, log } => (key, Some(head), log),
            Self::Stayed { key, log } => (key, None, log),
            Self::Repeated { key, line } => {
                let record = records.find(&key.connection_id, &key.repository_key, key.number);
                let last = record.and_then(|record| record.log.last());
                if last.is_some_and(|last| unstamped(last) == unstamped(&line)) {
                    return Ok(());
                }
                (key, None, vec![line])
            }
            Self::Removed(key) => {
                return records.remove(&key.connection_id, &key.repository_key, key.number);
            }
        };
        records
            .change(&key.connection_id, &key.repository_key, key.number, |record| {
                if let Some(head) = head {
                    record.head = head;
                }
                record.append_log(log);
            })
            .map(drop)
    }
}

/// A log line without the time stamp it starts with (`14:03:07.412  Not updated: ...`).
fn unstamped(line: &str) -> &str {
    line.split_once("  ").map_or(line, |(_, text)| text)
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
    fn retry_at(&self, key: &PullRequestKey, head: &str) -> Option<f64> {
        self.tried.get(key).filter(|tried| tried.head == head).and_then(|tried| tried.retry_at)
    }

    /// A frame before the retry of `head` asks for the wake at its time again: egui forgets a
    /// frame's repaint request once another frame drew, so the landing frame's request alone
    /// would not hold an idle window to the retry.
    pub(super) fn wake_for_retry(
        &self,
        key: &PullRequestKey,
        head: &str,
        now: f64,
        ctx: &egui::Context,
    ) {
        if let Some(retry_at) = self.retry_at(key, head) {
            ctx.request_repaint_after(Duration::from_secs_f64((retry_at - now).max(0.0)));
        }
    }

    /// The user asked for the update: the timer's tries of the head count from zero again, and
    /// the attempt is not a repeat, so its progress and its line reach the log.
    pub(super) fn count_again(&mut self, key: &PullRequestKey) {
        if let Some(tried) = self.tried.get_mut(key) {
            tried.failures = 0;
            tried.is_failing = false;
        }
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
        let (failures, is_failing) = self
            .tried
            .get(key)
            .filter(|tried| tried.head == head)
            .map_or((0, false), |tried| (tried.failures, tried.is_failing));
        let tried = Tried { head: head.to_owned(), failures, is_failing, retry_at: None };
        self.tried.insert(key.clone(), tried);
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
        let is_repeat = self.count(&key, has_verdict, ctx, now);
        let Some(result) = result else {
            // Lost tasks keep the sentinel message; `reason` words it without blaming git.
            let blocked = Blocked::Refused(TASK_LOST.into());
            let stamp = timestamp(time::OffsetDateTime::now_utc());
            let line = format!("{stamp}  Not updated: {}", reason(&blocked));
            self.statuses
                .insert(key.clone(), Status { blocked: Some(blocked), ..Status::default() });
            return stayed(key, Vec::new(), line, is_repeat);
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
                let line = format!("{stamp}  Not updated: {}", reason(&blocked));
                let status =
                    Status { behind: result.behind, blocked: Some(blocked), is_updating: false };
                self.statuses.insert(key.clone(), status);
                stayed(key, log, line, is_repeat)
            }
        }
    }

    /// Counts a finished update of `key`'s head; one without a verdict sets the next try while
    /// the timer has tries left and wakes `ctx` then. Whether it repeats a failure of the head.
    fn count(
        &mut self,
        key: &PullRequestKey,
        has_verdict: bool,
        ctx: &egui::Context,
        now: f64,
    ) -> bool {
        let Some(tried) = self.tried.get_mut(key) else {
            return false;
        };
        if has_verdict {
            tried.failures = 0;
            tried.is_failing = false;
            return false;
        }
        let is_repeat = tried.is_failing;
        tried.is_failing = true;
        tried.failures = tried.failures.saturating_add(1);
        if tried.failures <= MAX_RETRIES {
            let delay = retry_delay(tried.failures);
            tried.retry_at = Some(now + delay);
            ctx.request_repaint_after(Duration::from_secs_f64(delay));
        }
        is_repeat
    }
}

/// The change of an update that stayed: its progress `log` and its "Not updated" `line`, or the
/// line alone when it repeats a failure of the same head.
fn stayed(key: PullRequestKey, mut log: Vec<String>, line: String, is_repeat: bool) -> Change {
    if is_repeat {
        return Change::Repeated { key, line };
    }
    log.push(line);
    Change::Stayed { key, log }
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
        // A lost task: git refused nothing. No promise of a retry: the timer's tries end, and
        // the menu's "Update checkout" is the way on.
        Blocked::Refused(message) if message == TASK_LOST => {
            "the update stopped unexpectedly".to_owned()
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
#[path = "upkeep_tests.rs"]
mod tests;
