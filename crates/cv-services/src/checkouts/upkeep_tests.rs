//! Upkeep: when an update is tried again, what a finished one writes to the record, and how its
//! reason reads.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use review_core::GitRemote;
use review_git::GitMirror;
use review_git::checkout::{Blocked, CheckoutError, UpdateOutcome, UpdateRequest};
use review_store::checkouts::{CheckoutKind, CheckoutRecord, CheckoutRecords, OpenWith};

use super::super::Checkouts;
use super::{Change, MAX_RETRIES, UpdateResult, Upkeep};
use cv_runtime::background::Background;
use cv_runtime::route::PullRequestKey;
use cv_testkit::{ScratchDir, file_url, git};

fn key() -> PullRequestKey {
    PullRequestKey { connection_id: "gh".into(), repository_key: "acme/app".into(), number: 7 }
}

fn result(outcome: Result<UpdateOutcome, CheckoutError>) -> UpdateResult {
    UpdateResult { outcome, head: "def".into(), behind: None, log: Vec::new() }
}

fn lock_failure() -> UpdateResult {
    result(Err(CheckoutError::Git("cannot lock ref 'refs/codeview/pull/7/head'".into())))
}

/// Records the delay of every repaint request made on `ctx` from now on.
fn delays_asked(ctx: &egui::Context) -> Arc<Mutex<Vec<Duration>>> {
    let delays = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&delays);
    ctx.set_repaint_observer(move |info| {
        seen.lock().unwrap_or_else(PoisonError::into_inner).push(info.delay);
    });
    delays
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
    let ctx = egui::Context::default();
    let delays = delays_asked(&ctx);
    upkeep.starts(&key, "def");
    upkeep.updated(key.clone(), Some(lock_failure()), &ctx, 100.0);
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
    // The second failure of the head in a row: only its line goes to the log.
    let Change::Repeated { line, .. } = change else {
        panic!("a lost update leaves the checkout, and repeats the failure before it");
    };
    assert!(
        line.ends_with("Not updated: the update stopped unexpectedly"),
        "a lost task blames no git and promises no retry: {line}"
    );
    let status = upkeep.status(&key).expect("a lost update has a status");
    let blocked = status.blocked.as_ref().expect("a lost update is blocked");
    assert_eq!(super::reason(blocked), "the update stopped unexpectedly");
    assert_eq!(status.behind, None, "nobody counted the distance");

    upkeep.starts(&key, "def");
    let local = Ok(UpdateOutcome::Blocked(Blocked::LocalCommits(vec!["abc1234  Notes".into()])));
    upkeep.updated(key.clone(), Some(result(local)), &ctx, 200.0);
    assert!(!upkeep.wants_update(&key, "def", 1.0e9), "a verdict is never retried");
    assert_eq!(upkeep.retry_at(&key, "def"), None);
    assert!(taken(&delays).is_empty(), "a verdict wakes nothing");
}

/// Regression: a head that kept failing without a verdict was tried again every 5 min for as
/// long as its page stayed open, each try writing the file and pushing older lines out of the
/// log. The timer tries it again `MAX_RETRIES` times (10 s doubling to 5 min, about ten
/// minutes), then sets no retry and wakes nothing; the chip and the menu keep the way on.
#[test]
fn a_head_that_keeps_failing_stops_retrying_on_a_timer() {
    let (key, mut upkeep) = (key(), Upkeep::default());
    let ctx = egui::Context::default();
    let delays = delays_asked(&ctx);
    let mut now = 100.0;
    let mut waits = Vec::new();
    for _ in 0..=MAX_RETRIES {
        upkeep.starts(&key, "def");
        upkeep.updated(key.clone(), Some(lock_failure()), &ctx, now);
        waits.extend(taken(&delays));
        match upkeep.retry_at(&key, "def") {
            Some(retry_at) => now = retry_at,
            None => break,
        }
    }
    let expected = [10, 20, 40, 80, 160, 300].map(Duration::from_secs);
    assert_eq!(waits, expected, "six tries on the timer, then no wake");
    assert_eq!(upkeep.retry_at(&key, "def"), None, "no retry after the last");
    assert!(!upkeep.wants_update(&key, "def", 1.0e9), "the timer is done with this head");
    let status = upkeep.status(&key).expect("the failure has a status");
    assert!(status.blocked.is_some(), "still blocked, so chip and menu keep the way on");
    assert!(upkeep.wants_update(&key, "abc", now), "a new head starts again");

    // The user's "Update checkout" gives the timer its tries again, from the first wait, and its
    // attempt is no repeat: the Log panel shows it even when it fails as the one before it.
    upkeep.count_again(&key);
    upkeep.starts(&key, "def");
    let change = upkeep.updated(key.clone(), Some(lock_failure()), &ctx, now);
    assert_eq!(taken(&delays), [Duration::from_secs(10)], "the count starts again by hand");
    assert!(matches!(change, Change::Stayed { .. }), "the user's attempt reaches the log");
    upkeep.starts(&key, "def");
    let change = upkeep.updated(key.clone(), Some(lock_failure()), &ctx, now + 10.0);
    assert!(matches!(change, Change::Repeated { .. }), "the timer's next try is a repeat again");
}

/// `Checkouts::follow_head` on a head whose retry is not due yet starts nothing and asks the
/// app's context for the wake at the retry's time; a mutant that drops the wake there, or asks
/// for it at once, fails here.
#[test]
fn following_a_head_before_its_retry_asks_for_the_wake_at_the_retry() {
    let dir = ScratchDir::new("checkouts-follow-wake");
    let paths = dir.app_paths();
    let origin = dir.path().join("origin");
    std::fs::create_dir_all(&origin).expect("origin folder");
    git(&origin, &["init", "-q", "-b", "main"]);
    let remote = GitRemote { clone_url: file_url(&origin), authorization_header: None };
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build();
    let mirror = runtime
        .expect("a runtime for the mirror")
        .block_on(GitMirror::open(&dir.path().join("mirrors"), &remote))
        .expect("mirror");
    let mirror = Arc::new(mirror);
    let ctx = egui::Context::default();
    let background = Background::new(ctx.clone());
    // After the runtime, which installs an observer of its own.
    let delays = delays_asked(&ctx);
    let (mut checkouts, error) = Checkouts::open(&paths);
    assert_eq!(error, None);
    checkouts.records.put(record(&[])).expect("saved");

    let key = key();
    checkouts.upkeep.starts(&key, "def");
    checkouts.upkeep.updated(key.clone(), Some(lock_failure()), &ctx, 100.0);
    taken(&delays);

    checkouts.follow_head(&key, &mirror, "def", 104.0, &background);
    assert!(!checkouts.is_busy(&key), "no update before the retry");
    assert_eq!(taken(&delays), [Duration::from_secs(6)], "the wake is at the retry");
    checkouts.follow_head(&key, &mirror, "abc", 104.0, &background);
    assert!(taken(&delays).is_empty(), "the recorded head has nothing to follow");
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

/// The wait before the next try doubles from 10 s and stops growing at 5 min.
#[test]
fn the_retry_backoff_doubles_from_10_s_and_stops_at_5_min() {
    let waits: Vec<f64> = [1, 2, 3, 4, 5, 6, 7, 40, u32::MAX].map(super::retry_delay).to_vec();
    assert_eq!(waits, [10.0, 20.0, 40.0, 80.0, 160.0, 300.0, 300.0, 300.0, 300.0]);
}

/// A frame before the retry asks for the wake at the retry's time, not at once and not never;
/// another head and a head with a verdict ask for nothing.
#[test]
fn a_frame_before_the_retry_asks_for_the_wake_at_its_time() {
    let (key, mut upkeep) = (key(), Upkeep::default());
    let ctx = egui::Context::default();
    let delays = delays_asked(&ctx);
    upkeep.starts(&key, "def");
    upkeep.updated(key.clone(), Some(lock_failure()), &ctx, 100.0);
    assert_eq!(taken(&delays), [Duration::from_secs(10)], "the landing frame asks first");

    upkeep.wake_for_retry(&key, "def", 105.0, &ctx);
    assert_eq!(taken(&delays), [Duration::from_secs(5)], "the wake is at the retry");
    upkeep.wake_for_retry(&key, "abc", 105.0, &ctx);
    assert!(taken(&delays).is_empty(), "another head has no retry to wake for");

    upkeep.starts(&key, "def");
    let local = Ok(UpdateOutcome::Blocked(Blocked::LocalCommits(vec!["abc1234  Notes".into()])));
    upkeep.updated(key.clone(), Some(result(local)), &ctx, 200.0);
    upkeep.wake_for_retry(&key, "def", 205.0, &ctx);
    assert!(taken(&delays).is_empty(), "a verdict never wakes the window");
}

/// A repository with `main` and a commit on top of it at `refs/pull`; that commit's id.
fn repository_one_ahead(dir: &Path) -> String {
    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["commit", "-q", "--allow-empty", "-m", "Start"]);
    git(dir, &["commit", "-q", "--allow-empty", "-m", "Ahead"]);
    let ahead = git(dir, &["rev-parse", "HEAD"]);
    git(dir, &["update-ref", "refs/pull", &ahead]);
    git(dir, &["reset", "-q", "--hard", "HEAD~1"]);
    ahead
}

fn request(clone: PathBuf, branch: &str, head: &str) -> UpdateRequest {
    UpdateRequest {
        clone,
        branch: branch.to_owned(),
        head: head.to_owned(),
        recorded: None,
        pull_ref: "refs/pull".to_owned(),
    }
}

/// Regression guard for the chip: a distance git cannot count (the head never reached the clone,
/// the branch is gone) is none, never zero, which the chip would show as a plain "Checked out".
#[tokio::test]
async fn an_unreadable_distance_is_none_not_zero() {
    let dir = ScratchDir::new("checkouts-behind");
    let ahead = repository_one_ahead(dir.path());
    let clone = dir.path().to_path_buf();
    assert_eq!(super::behind(&request(clone.clone(), "main", &ahead)).await, Some(1));
    let unknown = "0123456789abcdef0123456789abcdef01234567";
    assert_eq!(super::behind(&request(clone.clone(), "main", unknown)).await, None);
    assert_eq!(super::behind(&request(clone, "missing", &ahead)).await, None);
}

fn record(log: &[&str]) -> CheckoutRecord {
    CheckoutRecord {
        connection_id: "gh".into(),
        repository_key: "acme/app".into(),
        number: 7,
        clone: PathBuf::from("/dev/app"),
        path: PathBuf::from("/dev/app-wt/pr-7-x"),
        kind: CheckoutKind::Worktree,
        branch: "feature/x".into(),
        is_own_branch: true,
        pull_ref: "refs/codeview/pull/7/head".into(),
        head: "abc".into(),
        last_opened: OpenWith::Nothing,
        took_ms: 1_000,
        merged_here: false,
        log: log.iter().map(|line| (*line).to_owned()).collect(),
    }
}

/// Regression: every retry of a failing head wrote its progress lines and its "Not updated" line
/// again and saved the file, so the log soon held only retries. A repeat brings only its line,
/// and a line that says what the log's last line says adds nothing and saves nothing.
#[test]
fn a_repeated_identical_failure_leaves_the_log_and_the_file_as_they_are() {
    let (key, mut upkeep) = (key(), Upkeep::default());
    let ctx = egui::Context::default();
    let progress = |outcome| UpdateResult { log: vec!["$ git fetch".into()], ..result(outcome) };
    let failed = || Err(CheckoutError::Git("error: cannot lock ref".into()));
    upkeep.starts(&key, "def");
    let Change::Stayed { log, .. } =
        upkeep.updated(key.clone(), Some(progress(failed())), &ctx, 0.0)
    else {
        panic!("the first failure writes its progress");
    };
    assert_eq!(log.len(), 2, "progress and the Not updated line: {log:?}");
    upkeep.starts(&key, "def");
    let repeat = upkeep.updated(key.clone(), Some(progress(failed())), &ctx, 10.0);
    let Change::Repeated { line, .. } = &repeat else {
        panic!("a second failure of the head is a repeat");
    };
    assert!(line.ends_with("Not updated: git refused: error: cannot lock ref"), "{line}");

    let dir = ScratchDir::new("checkouts-repeat");
    let file = dir.path().join("checkouts.json");
    let mut records = CheckoutRecords::load(file.clone()).expect("no file yet");
    let earlier = "09:00:00.000  Not updated: git refused: error: cannot lock ref";
    records.put(record(&["08:00:00.000  Checked out", earlier])).expect("saved");
    std::fs::remove_file(&file).expect("the file goes, so a save would show");
    repeat.apply(&mut records).expect("nothing to save");
    let kept = &records.all()[0].log;
    assert_eq!(kept, &["08:00:00.000  Checked out", earlier], "the log stays as it was");
    assert!(!file.exists(), "nothing was saved");

    let other =
        Change::Repeated { key, line: "09:05:00.000  Not updated: the branch is gone".into() };
    other.apply(&mut records).expect("saved");
    assert_eq!(records.all()[0].log.len(), 3, "a new reason is a new line");
    assert!(file.exists(), "and is saved");
}
