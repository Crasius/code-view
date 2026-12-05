//! Row statuses through the lists service (`status.rs`): one request per row across pages, the
//! answer from the request's own task, the user's writes on the status's reviewers, and no file
//! written for a status.

use std::path::Path;
use std::time::{Duration, SystemTime};

use cv_runtime::background::Task;
use cv_runtime::lists::{StatusPart, Under, Via};
use cv_testkit::ScratchDir;
use cv_testkit::provider::{Hold, UnitAnswers, unit};
use review_core::{Check, CheckState, ReviewVote, Reviewer, RowStatus, UserIdentity, WallTime};

use super::super::{Begun, StatusFeed};
use super::{Rig, Units, pr, row};
use crate::writes::{self, Added, Effect};

/// A status that passed, with `reviewers` where it names them, asked at `asked`.
fn part(reviewers: Option<Vec<Reviewer>>, asked: WallTime) -> StatusPart {
    let checks = vec![Check::new("build", CheckState::Passed)];
    let status = RowStatus { checks, reviewers, ..RowStatus::default() };
    let under = Under { head: None, rollup: None, via: Via::Request { mark: 0, listed_at: None } };
    StatusPart { status: Some(status), asked, under }
}

/// A started app whose shown list of connection `gh` listed pull requests 1 and 2.
fn listed(dir: &ScratchDir) -> (Rig, Units) {
    let units = Units::new(UnitAnswers::default().rows("mine:open", vec![row(1), row(2)]));
    let mut rig = Rig::new(dir, &[("gh", &units)]);
    let key = rig.key("gh");
    rig.show(&key, vec![unit("mine:open")]);
    rig.frame();
    rig.settle();
    (rig, units)
}

/// The reviewers the lists show with the status of pull request `number` of `gh`.
fn status_reviewers(rig: &Rig, number: u64) -> Option<Vec<Reviewer>> {
    let (_, held) = rig.services.lists.statuses(&[pr("gh", number)]);
    let held = held.into_iter().next().flatten()?;
    held.part.status.as_ref()?.reviewers.clone()
}

fn me() -> UserIdentity {
    UserIdentity {
        id: "1".into(),
        display_name: "Ada".into(),
        login: Some("ada".into()),
        avatar_url: None,
    }
}

/// Every file under `dir` with its length and modification time.
fn files(dir: &Path) -> Vec<(String, u64, Option<SystemTime>)> {
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return found;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(files(&path));
        } else if let Ok(meta) = entry.metadata() {
            found.push((path.display().to_string(), meta.len(), meta.modified().ok()));
        }
    }
    found.sort();
    found
}

/// Waits until the lists' two disk writers wrote all they were handed: the cold tier's and the
/// journal's own thread.
fn written(rig: &Rig) {
    let lists = &rig.services.lists;
    assert!(lists.cold.flush_within(Duration::from_secs(30)), "the writer is stuck");
    assert!(lists.journal.flush_within(Duration::from_secs(30)), "the journal's writer is stuck");
}

/// Regression for the brief's decision 1: a status is never saved, so status answers on an idle
/// list write no file, also once the time-only save of an unchanged unit would be due.
///
/// The shown list's own refresh falls due inside the six minutes (its interval, 120 s and its
/// jitter) and its answer moves the change count from the background task, whenever that runs: the
/// host holds that answer until the end, so only the status answers can move the count here.
///
/// The first load's journal line reaches `lists.log` through the journal's own thread, so the
/// files are read once both writers are done: read earlier, the journal file could appear between
/// the two readings (seen once in the CI's test job).
#[test]
fn an_idle_list_with_status_answers_writes_no_file() {
    let dir = ScratchDir::new("lists-status-no-file");
    let (mut rig, units) = listed(&dir);
    let hold = Hold::default();
    units.answer_with(
        UnitAnswers::default().rows("mine:open", vec![row(1), row(2)]).held("mine:open", &hold),
    );
    written(&rig);
    let before = files(dir.path());
    let changes = rig.services.lists.changes();
    for minute in 1..=6 {
        rig.clock.advance(Duration::from_mins(1));
        let asked = rig.services.wall_now();
        let parts = vec![(pr("gh", 1), part(None, asked)), (pr("gh", 2), part(None, asked))];
        rig.services.lists.status_feed().learn(parts);
        rig.frame();
        assert_eq!(rig.services.lists.changes(), changes, "minute {minute}: no change count");
    }
    assert!(!rig.services.lists.quiet(), "the list's own refresh fell due and is held");
    written(&rig);
    assert_eq!(files(dir.path()), before);
    hold.release();
    rig.settle();
}

/// Two pages want one row: the second waits for the first's request, and the row is free again
/// once that request's hold is dropped.
#[test]
fn a_row_asked_for_is_taken_by_one_request() {
    let dir = ScratchDir::new("lists-status-one-request");
    let (rig, _units) = listed(&dir);
    let feed = rig.services.lists.status_feed();
    let Begun::Granted { asking, heads } = feed.begin(vec![(pr("gh", 1), None)]) else {
        panic!("the first request takes the row");
    };
    assert_eq!(heads, [None], "the row names no head");
    let Begun::Held(flight) = feed.begin(vec![(pr("gh", 2), None), (pr("gh", 1), None)]) else {
        panic!("a request with a taken row waits");
    };
    assert!(!flight.has_ended());
    drop(asking);
    assert!(flight.has_ended(), "the drop ends the flight");
    assert!(matches!(feed.begin(vec![(pr("gh", 1), None)]), Begun::Granted { .. }), "free again");
    assert_eq!(feed.requests(), 2);
}

/// A page read no status of a row whose status the store holds now, or read one of a row the
/// table no longer holds: it reads again before it asks.
#[test]
fn a_request_does_not_leave_over_a_status_the_page_has_not_read() {
    let dir = ScratchDir::new("lists-status-moved");
    let (rig, _units) = listed(&dir);
    let asked = rig.services.wall_now();
    rig.services.lists.status_feed().learn(vec![(pr("gh", 1), part(None, asked))]);
    let feed = rig.services.lists.status_feed();
    assert!(matches!(feed.begin(vec![(pr("gh", 1), None)]), Begun::Moved), "a newer status");
    assert!(matches!(feed.begin(vec![(pr("gh", 9), None)]), Begun::Moved), "no such row");
    let read = feed.begin(vec![(pr("gh", 1), Some(asked)), (pr("gh", 2), None)]);
    assert!(matches!(read, Begun::Granted { .. }), "what the page read");
    assert_eq!(feed.requests(), 1);
}

/// A dropped task handle neither cancels the request's task nor keeps its rows: the task still
/// writes what it learned, and its hold on the rows ends with it. That the page's request writes
/// its own answer from its task is the page's test (`an_answer_after_its_page_left_reaches_the_lists`
/// in `cv-lists`), which runs the real request.
#[test]
fn a_dropped_task_handle_neither_cancels_the_request_nor_keeps_its_rows() {
    let dir = ScratchDir::new("lists-status-dropped-handle");
    let (rig, _units) = listed(&dir);
    let feed: StatusFeed = rig.services.lists.status_feed().clone();
    let Begun::Granted { asking, .. } = feed.begin(vec![(pr("gh", 1), None)]) else {
        panic!("granted");
    };
    let hold = Hold::default();
    let (task_feed, task_hold, asked) = (feed.clone(), hold.clone(), rig.services.wall_now());
    let task: Task<()> = rig.services.background.spawn(async move {
        let _asking = asking;
        task_hold.wait().await;
        task_feed.learn(vec![(pr("gh", 1), part(Some(Vec::new()), asked))]);
    });
    drop(task);
    hold.release();
    rig.idle();
    assert_eq!(status_reviewers(&rig, 1), Some(Vec::new()), "the answer is in the store");
    assert!(matches!(feed.begin(vec![(pr("gh", 1), Some(asked))]), Begun::Granted { .. }));
}

/// An answer brought the reviewers (an empty list): "Add me as reviewer" shows me there at once,
/// pending, once; an answer without reviewers keeps the listing's, which the write changes itself.
#[test]
fn adding_me_as_reviewer_shows_me_where_the_answer_brought_the_reviewers() {
    let dir = ScratchDir::new("lists-status-add-me");
    let (mut rig, _units) = listed(&dir);
    let asked = rig.services.wall_now();
    rig.services.lists.status_feed().learn(vec![
        (pr("gh", 1), part(Some(Vec::new()), asked)),
        (pr("gh", 2), part(None, asked)),
    ]);
    for number in [1, 2] {
        let added = Effect::ReviewerAdded(Added::Me);
        assert!(writes::record(&mut rig.services, &pr("gh", number), added, Some(me())));
    }
    let shown = status_reviewers(&rig, 1).expect("the answer's reviewers");
    assert_eq!(shown.len(), 1, "listed once: {shown:?}");
    assert_eq!((shown[0].identity.clone(), shown[0].vote), (me(), ReviewVote::None));
    assert_eq!(status_reviewers(&rig, 2), None, "the answer named none");
    let row = rig.services.lists.row(&pr("gh", 2)).expect("listed");
    assert_eq!(row.reviewers.len(), 1, "the listing's reviewers show the write");

    // A later answer that does not show the write yet still shows it.
    rig.clock.advance(Duration::from_secs(5));
    let later = rig.services.wall_now();
    rig.services.lists.status_feed().learn(vec![(pr("gh", 1), part(Some(Vec::new()), later))]);
    assert_eq!(status_reviewers(&rig, 1).map(|shown| shown.len()), Some(1));
}

/// A reviewer the user removed stays removed from the reviewers a row's status brought.
#[test]
fn a_removed_reviewer_stays_removed_from_a_rows_status() {
    let dir = ScratchDir::new("lists-status-removed");
    let (mut rig, _units) = listed(&dir);
    let bea = UserIdentity {
        id: "3".into(),
        display_name: "Bea".into(),
        login: Some("bea".into()),
        avatar_url: None,
    };
    let votes = vec![Reviewer {
        identity: bea,
        vote: ReviewVote::Approved,
        is_required: false,
        is_group: false,
    }];
    let asked = rig.services.wall_now();
    rig.services.lists.status_feed().learn(vec![(pr("gh", 1), part(Some(votes), asked))]);
    let removed = Effect::ReviewerRemoved("3".into());
    assert!(writes::record(&mut rig.services, &pr("gh", 1), removed, None));
    assert_eq!(status_reviewers(&rig, 1), Some(Vec::new()));
}
