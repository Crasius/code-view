//! The merge guard and the overlays, through the store a page reads.

use std::sync::Arc;
use std::time::Duration;

use review_core::listing::{Reports, ReviewerReport};
use review_core::{
    DiffStat, Label, PullRequestState, PullRequestSummary, ReviewVote, Reviewer, RunStatus,
    StateFilter, UserIdentity,
};

use crate::lists::fixture::{
    at, full, key, planned, planned_reporting, pr, row, shown, store, unit_key, updated,
};
use crate::lists::{Observation, Overlay, Source, Want};

/// What a write asks of the units that list its row.
const AFTER_WRITE: Want = Want { by_user: false, class: 1 };

/// A source that reports everything (GitHub's full search node).
const FULL: Reports =
    Reports { checks: true, line_counts: true, reviewers: ReviewerReport::WithVotes };

/// A source that names every reviewer without votes and nothing else (GitLab's listings).
const ASKED: Reports = Reports { reviewers: ReviewerReport::Asked, ..Reports::NOTHING };

/// GitHub's REST listing: it names the pending review requests and nothing else.
const REST: Reports = Reports { reviewers: ReviewerReport::Requested, ..Reports::NOTHING };

/// GitHub's slim owner node: checks and line counts, no reviewers.
const SLIM: Reports = Reports { reviewers: ReviewerReport::Unreported, ..FULL };

/// A source that names every reviewer with their vote and no checks (Azure DevOps).
const VOTES: Reports = Reports { reviewers: ReviewerReport::WithVotes, ..Reports::NOTHING };

fn merged(row: PullRequestSummary) -> PullRequestSummary {
    PullRequestSummary { state: PullRequestState::Merged, ..row }
}

/// An overlay that merges pull request `number`, written at `written` for two minutes.
fn merge_written(number: u64, written: u64) -> Overlay {
    Overlay {
        row: pr(number),
        apply: Arc::new(|row: &mut PullRequestSummary| {
            let is_changed = row.state != PullRequestState::Merged;
            row.state = PullRequestState::Merged;
            is_changed
        }),
        written: at(written),
        expires: at(written + 120),
    }
}

/// The pull request page saw the merge (host time 10 min). The search index, asked later, still
/// lists the pull request open with its earlier host time: the open list does not show it again.
#[test]
fn a_lagging_answer_does_not_reopen_a_merged_row() {
    let (store, _clock) = store();
    let open = key(StateFilter::Open);
    planned(&store, &open, &["search"]);
    store.merge_answer(&unit_key("search"), at(0), full(vec![updated(row(1), 5), row(2)]));
    assert_eq!(shown(&store, &open), [1, 2]);

    store.learn_row(&pr(1), merged(updated(row(1), 10)), at(20));
    assert_eq!(shown(&store, &open), [2], "the merge leaves the open list without a request");

    store.merge_answer(&unit_key("search"), at(30), full(vec![updated(row(1), 5), row(2)]));
    assert_eq!(shown(&store, &open), [2], "the lagging index does not reopen it");
    assert_eq!(
        store.observation(&pr(1)),
        Some(Observation { asked: at(20), source: Source::Detail }),
        "the page's copy is held"
    );
}

/// Two units list the same pull request. The answer asked for earlier lands last: by the host's
/// time and, at the same host time, by the ask, the later copy stays.
#[test]
fn an_older_observation_never_replaces_a_newer_one() {
    let (store, clock) = store();
    // Every ask lies in the past: an ask after now is one from before the clock was set back.
    clock.advance(Duration::from_secs(30));
    let open = key(StateFilter::Open);
    planned(&store, &open, &["overview", "repository"]);
    let renamed = PullRequestSummary { title: "Renamed".into(), ..updated(row(1), 5) };
    store.merge_answer(&unit_key("overview"), at(20), full(vec![renamed]));

    store.merge_answer(&unit_key("repository"), at(15), full(vec![updated(row(1), 5)]));
    assert_eq!(store.row(&pr(1)).unwrap().title, "Renamed", "same host time, asked earlier");
    store.merge_answer(&unit_key("repository"), at(25), full(vec![updated(row(1), 2)]));
    assert_eq!(store.row(&pr(1)).unwrap().title, "Renamed", "an older host time, asked later");

    let newer = PullRequestSummary { title: "Newer".into(), ..updated(row(1), 9) };
    store.merge_answer(&unit_key("repository"), at(26), full(vec![newer]));
    assert_eq!(store.row(&pr(1)).unwrap().title, "Newer", "a newer host time wins");
}

/// A merge of the user's at 15; the list's answer, asked at 12, cannot show it. The merge stays and
/// keeps the row out of the open list, the answer's other rows come in. A later answer that still
/// lags keeps the overlay, and so does one that shows the merge: only an answer asked at or after
/// its expiry ends it.
#[test]
fn an_answer_asked_before_a_write_keeps_the_write() {
    let (store, clock) = store();
    let (open, all) = (key(StateFilter::Open), key(StateFilter::All));
    planned(&store, &open, &["search"]);
    planned(&store, &all, &["search"]);
    store.merge_answer(&unit_key("search"), at(10), full(vec![row(1)]));
    store.overlay(merge_written(1, 15), AFTER_WRITE);

    store.merge_answer(&unit_key("search"), at(12), full(vec![row(1), row(2)]));
    assert_eq!(shown(&store, &open), [2], "the merged row stays out, the new one comes in");
    assert_eq!(store.row(&pr(1)).unwrap().state, PullRequestState::Merged);

    clock.advance(Duration::from_secs(30));
    store.merge_answer(&unit_key("search"), at(30), full(vec![row(1), row(2)]));
    assert_eq!(store.row(&pr(1)).unwrap().state, PullRequestState::Merged, "the index lags");

    store.merge_answer(&unit_key("search"), at(40), full(vec![merged(row(1)), row(2)]));
    store.merge_answer(&unit_key("search"), at(50), full(vec![row(1), row(2)]));
    assert_eq!(
        store.row(&pr(1)).unwrap().state,
        PullRequestState::Merged,
        "the answer at 40 showed the merge; the overlay still outlasts the lagging one at 50"
    );
    assert_eq!(shown(&store, &open), [2]);

    clock.advance(Duration::from_secs(105));
    assert_eq!(store.row(&pr(1)).unwrap().state, PullRequestState::Merged, "past 135 it waits");
    store.merge_answer(&unit_key("search"), at(135), full(vec![row(1), row(2)]));
    assert_eq!(store.row(&pr(1)).unwrap().state, PullRequestState::Open, "asked at 135");
    assert_eq!(shown(&store, &all), [1, 2]);
}

/// A source that does not report checks and line counts (a REST listing) leaves them out: they
/// stay while the head is the same and go with a new head.
#[test]
fn a_source_that_does_not_report_checks_keeps_them_while_the_head_is_the_same() {
    let (store, _clock) = store();
    planned_reporting(&store, &key(StateFilter::Open), &[("search", FULL), ("rest", REST)]);
    let head = |sha: &str, row: PullRequestSummary| PullRequestSummary {
        head_sha: Some(sha.into()),
        ..row
    };
    let full_node = PullRequestSummary {
        checks: Some(RunStatus::Succeeded),
        diff_stat: DiffStat::new(3, 1, 2),
        ..head("a", updated(row(1), 1))
    };
    store.merge_answer(&unit_key("search"), at(10), full(vec![full_node]));

    store.merge_answer(&unit_key("rest"), at(20), full(vec![updated(row(1), 2)]));
    let held = store.row(&pr(1)).unwrap();
    assert_eq!((held.checks, held.diff_stat), (Some(RunStatus::Succeeded), DiffStat::new(3, 1, 2)));
    assert_eq!(held.head_sha.as_deref(), Some("a"), "a node without a head keeps the known one");
    assert_eq!(held.updated_at, updated(row(1), 2).updated_at);

    store.merge_answer(&unit_key("rest"), at(30), full(vec![head("b", updated(row(1), 3))]));
    let held = store.row(&pr(1)).unwrap();
    assert_eq!((held.checks, held.diff_stat), (None, DiffStat::default()), "a new head");
}

/// Regression (prl-feeds fix round 3, review finding 2): a GitHub search row names no head, so
/// after a push to a commit that starts no workflow the search's row without a rollup kept the old
/// commit's result for good. A source that reports checks and line counts is the answer, a
/// missing value included.
#[test]
fn a_source_that_reports_checks_clears_them_when_it_brings_none() {
    let (store, _clock) = store();
    planned_reporting(&store, &key(StateFilter::Open), &[("search", FULL)]);
    let checked = PullRequestSummary {
        checks: Some(RunStatus::Succeeded),
        diff_stat: DiffStat::new(3, 1, 2),
        ..updated(row(1), 1)
    };
    store.merge_answer(&unit_key("search"), at(10), full(vec![checked]));

    store.merge_answer(&unit_key("search"), at(20), full(vec![updated(row(1), 2)]));
    let held = store.row(&pr(1)).unwrap();
    assert_eq!((held.checks, held.diff_stat), (None, DiffStat::default()), "the source's answer");
}

/// `row` with the head commit `sha`.
fn at_head(sha: &str, row: PullRequestSummary) -> PullRequestSummary {
    PullRequestSummary { head_sha: Some(sha.into()), ..row }
}

/// A search row and a REST row of head a (minute 1), then a push: the search brings the new
/// commit's checks and line counts at minute 2 and names no head, so the held head a stays.
fn pushed_while_the_rest_listing_held_head_a() -> crate::lists::ListStore {
    let (store, _clock) = store();
    planned_reporting(&store, &key(StateFilter::Open), &[("search", FULL), ("rest", REST)]);
    let old = PullRequestSummary {
        checks: Some(RunStatus::Succeeded),
        diff_stat: DiffStat::new(3, 1, 2),
        ..updated(row(1), 1)
    };
    store.merge_answer(&unit_key("search"), at(10), full(vec![old]));
    store.merge_answer(&unit_key("rest"), at(20), full(vec![at_head("a", updated(row(1), 1))]));
    let pushed = PullRequestSummary {
        checks: Some(RunStatus::Running),
        diff_stat: DiffStat::new(10, 2, 4),
        ..updated(row(1), 2)
    };
    store.merge_answer(&unit_key("search"), at(30), full(vec![pushed]));
    let held = store.row(&pr(1)).unwrap();
    assert_eq!((held.checks, held.head_sha.as_deref()), (Some(RunStatus::Running), Some("a")));
    store
}

/// Regression (second review of prl-row-reports, entry 3): a REST answer with the update time a
/// search already brought and the new head b met the head a the search row kept, read that as
/// another commit and dropped the current commit's checks and line counts until the next search
/// answer. Another commit is proven only as a detail proves it: both name a head, they differ, and
/// the held copy is older.
#[test]
fn a_rest_answer_at_the_search_time_keeps_the_search_checks_after_a_push() {
    let store = pushed_while_the_rest_listing_held_head_a();

    store.merge_answer(&unit_key("rest"), at(40), full(vec![at_head("b", updated(row(1), 2))]));
    let held = store.row(&pr(1)).unwrap();
    assert_eq!((held.checks, held.diff_stat), (Some(RunStatus::Running), DiffStat::new(10, 2, 4)));
    assert_eq!(held.head_sha.as_deref(), Some("b"), "the REST row's head");
}

/// A REST answer with another head and a newer update time than the held copy proves another
/// commit: the old commit's checks and line counts go.
#[test]
fn a_newer_rest_answer_with_another_head_drops_the_old_checks() {
    let store = pushed_while_the_rest_listing_held_head_a();

    store.merge_answer(&unit_key("rest"), at(40), full(vec![at_head("b", updated(row(1), 3))]));
    let held = store.row(&pr(1)).unwrap();
    assert_eq!((held.checks, held.diff_stat), (None, DiffStat::default()), "another commit");
}

/// `login` as a reviewer with `vote`.
fn reviewer(login: &str, vote: ReviewVote) -> Reviewer {
    let identity =
        UserIdentity { id: login.into(), login: Some(login.into()), ..UserIdentity::default() };
    Reviewer { identity, vote, is_required: false, is_group: false }
}

/// `row` naming `reviewers`.
fn reviewed(row: PullRequestSummary, reviewers: &[Reviewer]) -> PullRequestSummary {
    PullRequestSummary { reviewers: reviewers.to_vec(), ..row }
}

/// The reviewers the row of `number` shows, with their votes.
fn reviewers_of(store: &crate::lists::ListStore, number: u64) -> Vec<(String, ReviewVote)> {
    let row = store.row(&pr(number)).unwrap();
    row.reviewers.iter().map(|it| (it.identity.id.clone(), it.vote)).collect()
}

/// Regression (second review of the Azure DevOps units, "A pull request stays in Review requested
/// after the user was removed as its only reviewer"): an empty reviewer list read as "not
/// reported", so the removed reviewer stayed. A source that names every reviewer with their vote
/// answers an empty list as no reviewer.
#[test]
fn a_source_with_votes_and_no_reviewer_names_none() {
    let (store, _clock) = store();
    planned_reporting(&store, &key(StateFilter::Open), &[("org", VOTES)]);
    let asked = reviewed(updated(row(1), 1), &[reviewer("ann", ReviewVote::None)]);
    store.merge_answer(&unit_key("org"), at(10), full(vec![asked]));
    assert_eq!(reviewers_of(&store, 1), [("ann".to_owned(), ReviewVote::None)]);

    store.merge_answer(&unit_key("org"), at(20), full(vec![updated(row(1), 2)]));
    assert_eq!(reviewers_of(&store, 1), [], "the last reviewer was removed");
}

/// ann approved and cy, who commented without a vote: the full row's reviewers.
fn ann_and_cy() -> [Reviewer; 2] {
    [reviewer("ann", ReviewVote::Approved), reviewer("cy", ReviewVote::None)]
}

/// [`ann_and_cy`] as [`reviewers_of`] reads them.
fn ann_and_cy_read() -> [(String, ReviewVote); 2] {
    [("ann".to_owned(), ReviewVote::Approved), ("cy".to_owned(), ReviewVote::None)]
}

/// The full search row of pull request 1 at minute 1, with [`ann_and_cy`], its checks and its line
/// counts; a slim owner row of it carries the same checks and line counts and no reviewers.
fn full_row() -> PullRequestSummary {
    let row = PullRequestSummary {
        checks: Some(RunStatus::Succeeded),
        diff_stat: DiffStat::new(3, 1, 2),
        ..updated(row(1), 1)
    };
    reviewed(row, &ann_and_cy())
}

/// A listing's observation from a unit that reports `reports`, asked at `seconds`.
fn from_listing(reports: Reports, seconds: u64) -> Observation {
    Observation { asked: at(seconds), source: Source::Listing(reports) }
}

/// Regression (fix round of prl-row-reports, blocking finding, and the final review, entries 1 and
/// 7): GitHub's full row names reviewers who are not asked and carry no vote (a commenter), and its
/// REST listing names only the pending requests, mapped otherwise for a bot or past the full
/// node's twenty requests. At the update time the held copy names nothing changed on the host: the
/// held reviewers stay, so the turns of the two sources change nothing.
#[test]
fn a_requests_listing_at_the_held_update_time_keeps_the_reviewers() {
    let mut rows = super::Rows::default();
    let dee = reviewed(updated(row(1), 1), &[reviewer("dee", ReviewVote::None)]);
    assert!(
        rows.observe(&pr(1), full_row(), from_listing(FULL, 10), 100, at(10)),
        "the first copy"
    );
    let first = Arc::clone(rows.shown(&pr(1)).unwrap());

    for (step, reports, asked, row) in [
        ("REST naming dee", REST, 20, dee.clone()),
        ("the full answer again", FULL, 30, full_row()),
        ("REST naming dee again", REST, 40, dee),
    ] {
        let is_changed = rows.observe(&pr(1), row, from_listing(reports, asked), 100, at(asked));
        assert!(!is_changed, "{step}: no change reported");
        let shown = rows.shown(&pr(1)).unwrap();
        assert!(Arc::ptr_eq(&first, shown), "{step}: the same row: {shown:?}");
        assert_eq!(rows.observation(&pr(1)).map(|it| it.asked), Some(at(asked)), "{step}: taken");
    }
}

/// Regression (final review of prl-row-reports, entries 1 and 3): the REST listing kept held votes
/// and requests while a unit with votes held the row, or kept the votes for good once none did.
/// At a newer update time the pull request changed and this source cannot say what the votes are
/// now: its requests are the reviewers, none included.
#[test]
fn a_requests_listing_at_a_newer_update_time_names_the_requests() {
    let (store, _clock) = store();
    planned_reporting(&store, &key(StateFilter::Open), &[("search", FULL), ("rest", REST)]);
    let held = [reviewer("ann", ReviewVote::Approved), reviewer("me", ReviewVote::None)];
    let searched = reviewed(updated(row(1), 1), &held);
    store.merge_answer(&unit_key("search"), at(10), full(vec![searched]));

    store.merge_answer(&unit_key("rest"), at(20), full(vec![updated(row(1), 2)]));
    assert_eq!(reviewers_of(&store, 1), [], "no request is pending; the approval may be gone");
    let bob = reviewed(updated(row(1), 3), &[reviewer("bob", ReviewVote::None)]);
    store.merge_answer(&unit_key("rest"), at(30), full(vec![bob]));
    assert_eq!(reviewers_of(&store, 1), [("bob".to_owned(), ReviewVote::None)], "bob alone");
}

/// A REST row without an update time cannot show that nothing changed: its requests stand, over a
/// held copy with an update time and over one without.
#[test]
fn a_requests_listing_without_an_update_time_stands() {
    let (store, _clock) = store();
    planned_reporting(&store, &key(StateFilter::Open), &[("search", FULL), ("rest", REST)]);
    store.merge_answer(&unit_key("search"), at(10), full(vec![full_row()]));

    let dee = reviewed(row(1), &[reviewer("dee", ReviewVote::None)]);
    store.merge_answer(&unit_key("rest"), at(20), full(vec![dee]));
    assert_eq!(reviewers_of(&store, 1), [("dee".to_owned(), ReviewVote::None)], "over a time");
    store.merge_answer(&unit_key("rest"), at(30), full(vec![row(1)]));
    assert_eq!(reviewers_of(&store, 1), [], "over a copy without one");
}

/// GitLab's listings name every reviewer without votes: each answer stands, an empty list
/// included, at the held update time too and whichever unit of that kind answers.
#[test]
fn a_listing_of_every_reviewer_stands() {
    let (store, _clock) = store();
    planned_reporting(&store, &key(StateFilter::Open), &[("mine", ASKED), ("project", ASKED)]);
    let naming = |login: &str| reviewed(updated(row(1), 1), &[reviewer(login, ReviewVote::None)]);
    store.merge_answer(&unit_key("mine"), at(10), full(vec![naming("ann")]));
    assert_eq!(reviewers_of(&store, 1), [("ann".to_owned(), ReviewVote::None)]);

    store.merge_answer(&unit_key("project"), at(20), full(vec![naming("bob")]));
    assert_eq!(reviewers_of(&store, 1), [("bob".to_owned(), ReviewVote::None)], "another unit");
    store.merge_answer(&unit_key("mine"), at(30), full(vec![updated(row(1), 1)]));
    assert_eq!(reviewers_of(&store, 1), [], "the last reviewer was removed");
}

/// Second review of prl-row-reports, entry 9: a slim owner answer between a full and a REST answer
/// leaves the row as the full answer had it, and so does the REST answer after it.
#[test]
fn a_slim_answer_between_a_full_and_a_rest_answer_keeps_the_row() {
    let (store, _clock) = store();
    let units = [("search", FULL), ("owner", SLIM), ("rest", REST)];
    planned_reporting(&store, &key(StateFilter::Open), &units);
    store.merge_answer(&unit_key("search"), at(10), full(vec![full_row()]));
    let first = store.row(&pr(1)).unwrap();
    let slim = PullRequestSummary { reviewers: Vec::new(), ..full_row() };

    for (step, unit, asked, row) in [
        ("the slim answer", "owner", 20, slim),
        ("REST naming nobody", "rest", 30, updated(row(1), 1)),
        ("the full answer again", "search", 40, full_row()),
    ] {
        store.merge_answer(&unit_key(unit), at(asked), full(vec![row]));
        assert_eq!(reviewers_of(&store, 1), ann_and_cy_read(), "{step}");
        assert!(Arc::ptr_eq(&first, &store.row(&pr(1)).unwrap()), "{step}: the row stays the same");
    }
}

/// Second review of prl-row-reports, entry 9: the page's detail between a full and a REST answer
/// keeps the full answer's reviewers, and so does the REST answer after it.
#[test]
fn a_detail_between_a_full_and_a_rest_answer_keeps_the_row() {
    let (store, _clock) = store();
    planned_reporting(&store, &key(StateFilter::Open), &[("search", FULL), ("rest", REST)]);
    store.merge_answer(&unit_key("search"), at(10), full(vec![full_row()]));
    let detail = PullRequestSummary { reviewers: Vec::new(), ..detail_of(full_row()) };
    store.learn_row(&pr(1), detail, at(20));
    assert_eq!(reviewers_of(&store, 1), ann_and_cy_read(), "the detail");
    let read = store.row(&pr(1)).unwrap();

    for (step, unit, asked, row) in [
        ("REST naming nobody", "rest", 30, updated(row(1), 1)),
        ("the full answer again", "search", 40, full_row()),
    ] {
        store.merge_answer(&unit_key(unit), at(asked), full(vec![row]));
        assert_eq!(reviewers_of(&store, 1), ann_and_cy_read(), "{step}");
        assert!(Arc::ptr_eq(&read, &store.row(&pr(1)).unwrap()), "{step}: the row stays the same");
    }
}

/// Known and not built (review of the third round of prl-row-reports, blocking entry): a detail or
/// a slim answer at a newer update time keeps the held reviewers and takes the new time, so a REST
/// answer at that time keeps reviewers reported for the older state, where the same REST answer
/// landing first names its requests. Both orders are pinned; the exact rule needs the update time
/// the held reviewers were reported for, which the record does not keep.
#[test]
fn a_requests_listing_after_a_newer_copy_without_reviewers_depends_on_the_order() {
    let dee = || reviewed(updated(row(1), 2), &[reviewer("dee", ReviewVote::None)]);
    let dee_read = [("dee".to_owned(), ReviewVote::None)];
    let detail = PullRequestSummary { reviewers: Vec::new(), ..detail_of(updated(full_row(), 2)) };
    let slim = PullRequestSummary { reviewers: Vec::new(), ..updated(full_row(), 2) };
    for (between, is_detail, copy) in [("a detail", true, detail), ("a slim answer", false, slim)] {
        let fully_listed = || {
            let (listed, _clock) = store();
            let units = [("search", FULL), ("owner", SLIM), ("rest", REST)];
            planned_reporting(&listed, &key(StateFilter::Open), &units);
            listed.merge_answer(&unit_key("search"), at(10), full(vec![full_row()]));
            listed
        };
        let take = |listed: &crate::lists::ListStore, asked: u64| {
            if is_detail {
                listed.learn_row(&pr(1), copy.clone(), at(asked));
            } else {
                listed.merge_answer(&unit_key("owner"), at(asked), full(vec![copy.clone()]));
            }
        };

        let first = fully_listed();
        take(&first, 20);
        first.merge_answer(&unit_key("rest"), at(30), full(vec![dee()]));
        assert_eq!(reviewers_of(&first, 1), ann_and_cy_read(), "{between} first: the old ones");

        let last = fully_listed();
        last.merge_answer(&unit_key("rest"), at(20), full(vec![dee()]));
        take(&last, 30);
        assert_eq!(reviewers_of(&last, 1), dee_read, "the REST answer before {between}");
    }
}

/// A source that does not report reviewers (GitHub's slim owner node) names none: the held list
/// stays.
#[test]
fn a_source_that_reports_no_reviewers_keeps_them() {
    let (store, _clock) = store();
    planned_reporting(&store, &key(StateFilter::Open), &[("search", FULL), ("owner", SLIM)]);
    let searched = reviewed(updated(row(1), 1), &[reviewer("ann", ReviewVote::Approved)]);
    store.merge_answer(&unit_key("search"), at(10), full(vec![searched]));

    store.merge_answer(&unit_key("owner"), at(20), full(vec![updated(row(1), 2)]));
    assert_eq!(reviewers_of(&store, 1), [("ann".to_owned(), ReviewVote::Approved)]);
}

/// The row a GitHub search lists: checks and line counts, the author's name, a label, no commits.
fn searched() -> PullRequestSummary {
    PullRequestSummary {
        author: UserIdentity {
            login: Some("jdoe".into()),
            display_name: "Jane Doe".into(),
            ..UserIdentity::default()
        },
        labels: vec![Label { name: "Urgent".into(), color: None, description: None }],
        checks: Some(RunStatus::Succeeded),
        diff_stat: DiffStat::new(3, 1, 2),
        ..updated(row(1), 5)
    }
}

/// The row the page learns from GitHub's REST detail of `searched`: the login for the name, its
/// own reading of the labels (here with a description the search row lacks, so the test tells
/// the two apart), no checks, no line counts (`learned_row` strips them), both commits.
fn detail_of(row: PullRequestSummary) -> PullRequestSummary {
    let label = Label { name: "Urgent".into(), color: None, description: Some("detail".into()) };
    PullRequestSummary {
        author: UserIdentity { display_name: "jdoe".into(), ..row.author.clone() },
        labels: vec![label],
        checks: None,
        diff_stat: DiffStat::default(),
        head_sha: Some("a".into()),
        target_sha: Some("base".into()),
        ..row
    }
}

/// Regression (prl-feeds re-check, entries 1, 2, 6 and 7): the page's detail replaced the whole
/// row, so a GitHub row lost its checks and line counts and swapped the author's name for the
/// login, and the next listing marked it changed. A detail changes only what a detail owns.
#[test]
fn a_detail_changes_only_what_a_detail_owns() {
    let (store, _clock) = store();
    planned(&store, &key(StateFilter::Open), &["search"]);
    store.merge_answer(&unit_key("search"), at(10), full(vec![searched()]));

    let renamed = PullRequestSummary { title: "Renamed".into(), ..searched() };
    store.learn_row(&pr(1), detail_of(renamed), at(20));
    let held = store.row(&pr(1)).unwrap();
    assert_eq!(held.title, "Renamed", "the detail's title");
    assert_eq!((held.head_sha.as_deref(), held.target_sha.as_deref()), (Some("a"), Some("base")));
    assert_eq!((held.checks, held.diff_stat), (Some(RunStatus::Succeeded), DiffStat::new(3, 1, 2)));
    assert_eq!(held.author.display_name, "Jane Doe", "the listing's author");
    assert_eq!(held.labels, searched().labels, "the listing's labels");
    assert_eq!(store.search("jane", 5).len(), 1, "found by the author's name");

    let listed = PullRequestSummary { title: "Renamed".into(), ..searched() };
    store.merge_answer(&unit_key("search"), at(30), full(vec![listed]));
    let after = store.row(&pr(1)).unwrap();
    assert!(Arc::ptr_eq(&held, &after), "the next listing changes nothing: {after:?}");

    // The record's weight: a detail over a held row keeps the held copy's.
    let mut rows = super::Rows::default();
    let read = Observation { asked: at(20), source: Source::Detail };
    rows.observe(&pr(1), searched(), from_listing(FULL, 10), 500, at(10));
    rows.observe(&pr(1), detail_of(updated(searched(), 6)), read, 100, at(20));
    assert_eq!(rows.weight(&pr(1)), Some(500), "the held copy's, not the stripped detail's");
}

/// Regression (prl-feeds fix round 2, review blocking 1): a detail whose update time moved (a
/// comment, a review) over a GitHub search row, which names no head, dropped the checks and line
/// counts; the next listing brought them back and the card marked the row the user had just read.
/// Only a detail that names another head than the held one drops them.
#[test]
fn only_a_detail_of_another_head_drops_the_checks_and_line_counts() {
    let (store, _clock) = store();
    planned(&store, &key(StateFilter::Open), &["search"]);
    let counted = |row: &PullRequestSummary| (row.checks, row.diff_stat);
    let known = (Some(RunStatus::Succeeded), DiffStat::new(3, 1, 2));

    store.merge_answer(&unit_key("search"), at(10), full(vec![searched()]));
    store.learn_row(&pr(1), detail_of(updated(searched(), 6)), at(20));
    let read = store.row(&pr(1)).unwrap();
    assert_eq!(counted(&read), known, "no head held: the detail proves no other commit");

    store.merge_answer(&unit_key("search"), at(30), full(vec![updated(searched(), 6)]));
    let after = store.row(&pr(1)).unwrap();
    assert!(Arc::ptr_eq(&read, &after), "the next listing changes nothing: {after:?}");
    store.learn_row(&pr(1), detail_of(updated(searched(), 6)), at(40));
    assert_eq!(counted(&store.row(&pr(1)).unwrap()), known, "the same head");
    let other = PullRequestSummary { head_sha: Some("b".into()), ..detail_of(searched()) };
    store.learn_row(&pr(1), updated(other, 7), at(50));
    let pushed = counted(&store.row(&pr(1)).unwrap());
    assert_eq!(pushed, (None, DiffStat::default()), "another head, newer than the held copy");
}

/// Regression (prl-feeds fix round 3, finding 1): a GitHub search row names no head, so a listing
/// kept the head of an earlier page read while it took the new commit's checks and line counts.
/// The next detail read that stale head as proof of another commit and blanked the current ones,
/// and the listing after it marked the row. At equal update times the held copy already carries a
/// listing's values for the detail's state: they stay.
#[test]
fn a_detail_keeps_the_checks_a_listing_brought_for_its_update_time() {
    let (store, _clock) = store();
    planned(&store, &key(StateFilter::Open), &["search"]);
    let counted = |row: &PullRequestSummary| (row.checks, row.diff_stat);
    let detail = |head: &str, row: PullRequestSummary| PullRequestSummary {
        head_sha: Some(head.into()),
        ..detail_of(row)
    };

    store.merge_answer(&unit_key("search"), at(10), full(vec![searched()]));
    store.learn_row(&pr(1), detail("a", searched()), at(20));
    let pushed = PullRequestSummary {
        checks: Some(RunStatus::Failed),
        diff_stat: DiffStat::new(9, 4, 5),
        ..updated(searched(), 6)
    };
    store.merge_answer(&unit_key("search"), at(30), full(vec![pushed.clone()]));
    store.learn_row(&pr(1), detail("b", updated(searched(), 6)), at(40));
    let read = store.row(&pr(1)).unwrap();
    let current = (Some(RunStatus::Failed), DiffStat::new(9, 4, 5));
    assert_eq!(counted(&read), current, "the listing's values for the detail's update time");
    assert_eq!(read.head_sha.as_deref(), Some("b"), "the detail's head");

    store.merge_answer(&unit_key("search"), at(50), full(vec![pushed]));
    let after = store.row(&pr(1)).unwrap();
    assert!(Arc::ptr_eq(&read, &after), "the next listing changes nothing: {after:?}");
}

/// A write is applied past the time the caller gave, until an answer asked at or after it; then
/// the host's copy shows again.
#[test]
fn an_overlay_ends_with_an_answer_asked_after_its_expiry() {
    let (store, clock) = store();
    let open = key(StateFilter::Open);
    planned(&store, &open, &["search"]);
    store.merge_answer(&unit_key("search"), at(0), full(vec![row(1)]));
    store.overlay(merge_written(1, 0), AFTER_WRITE);
    assert_eq!(shown(&store, &open), Vec::<u64>::new());

    clock.advance(Duration::from_secs(120));
    assert_eq!(shown(&store, &open), Vec::<u64>::new(), "still applied at its expiry");
    let version = store.version(&open);
    store.merge_answer(&unit_key("search"), at(120), full(vec![row(1)]));
    let state = store.row(&pr(1)).map(|row| row.state);
    assert_eq!(state, Some(PullRequestState::Open), "the page's header, no list read first");
    let found = store.search("#1", 1);
    assert_eq!(found[0].1.state, PullRequestState::Open, "the title bar's search");
    assert_eq!(shown(&store, &open), [1], "expired: the host's copy is open");
    assert_ne!(store.version(&open), version);

    store.overlay(merge_written(1, 120), AFTER_WRITE);
    store.retire_overlays();
    assert_eq!(shown(&store, &open), [1], "a reload by hand retires it at once");
}

/// Azure DevOps rows carry no update time: the copy asked for later wins, whichever lands last.
#[test]
fn rows_without_an_update_time_follow_the_later_ask() {
    let (store, clock) = store();
    // Every ask lies in the past (see `an_older_observation_never_replaces_a_newer_one`).
    clock.advance(Duration::from_secs(30));
    planned(&store, &key(StateFilter::Open), &["overview", "repository"]);
    let titled = |title: &str, number| PullRequestSummary { title: title.into(), ..row(number) };
    store.merge_answer(
        &unit_key("repository"),
        at(10),
        full(vec![titled("old", 1), titled("old", 2)]),
    );
    store.merge_answer(&unit_key("overview"), at(20), full(vec![titled("by the overview", 1)]));

    let answer = vec![titled("old", 1), titled("renamed on the host", 2)];
    store.merge_answer(&unit_key("repository"), at(15), full(answer));
    assert_eq!(store.row(&pr(1)).unwrap().title, "by the overview", "asked later");
    assert_eq!(store.row(&pr(2)).unwrap().title, "renamed on the host");
}
