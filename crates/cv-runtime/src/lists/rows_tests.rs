//! The merge guard and the overlays, through the store a page reads.

use std::sync::Arc;
use std::time::Duration;

use review_core::{DiffStat, PullRequestState, PullRequestSummary, RunStatus, StateFilter};

use crate::lists::fixture::{at, full, key, planned, pr, row, shown, store, unit_key, updated};
use crate::lists::{Observation, Overlay, Source, Want};

/// What a write asks of the units that list its row.
const AFTER_WRITE: Want = Want { by_user: false, class: 1 };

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

/// A slim listing node carries no checks, reviewers or line counts: they stay while the head is the
/// same and go with a new head.
#[test]
fn fields_a_slim_row_lacks_stay_while_the_head_is_the_same() {
    let (store, _clock) = store();
    planned(&store, &key(StateFilter::Open), &["repository", "owner"]);
    let head = |sha: &str, row: PullRequestSummary| PullRequestSummary {
        head_sha: Some(sha.into()),
        ..row
    };
    let full_node = PullRequestSummary {
        checks: Some(RunStatus::Succeeded),
        diff_stat: DiffStat::new(3, 1, 2),
        ..head("a", updated(row(1), 1))
    };
    store.merge_answer(&unit_key("repository"), at(10), full(vec![full_node]));

    store.merge_answer(&unit_key("owner"), at(20), full(vec![updated(row(1), 2)]));
    let held = store.row(&pr(1)).unwrap();
    assert_eq!((held.checks, held.diff_stat), (Some(RunStatus::Succeeded), DiffStat::new(3, 1, 2)));
    assert_eq!(held.head_sha.as_deref(), Some("a"), "a node without a head keeps the known one");
    assert_eq!(held.updated_at, updated(row(1), 2).updated_at);

    store.merge_answer(&unit_key("owner"), at(30), full(vec![head("b", updated(row(1), 3))]));
    let held = store.row(&pr(1)).unwrap();
    assert_eq!((held.checks, held.diff_stat), (None, DiffStat::default()), "a new head");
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
