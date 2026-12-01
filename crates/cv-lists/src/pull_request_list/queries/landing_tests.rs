use std::sync::Arc;
use std::time::Duration;

use cv_runtime::cache::page_cache::Stored;
use cv_services::Services;
use cv_testkit::clock::ManualClock;
use cv_testkit::{ScratchDir, poll_until, samples};
use review_core::{
    ProviderKind, PullRequestQuery, PullRequestScope, PullRequestState, PullRequestSummary,
    StateFilter, WallTime,
};

use super::{finished_keys, poll_results};
use crate::pull_request_list::queries::{
    ConnectionResult, ListRequest, PAGE_SIZE, query_cache_key, tests,
};

fn row(number: u64, title: &str) -> PullRequestSummary {
    let row = crate::pull_request_list::list_rows::tests::row;
    PullRequestSummary { title: title.into(), repository_key: "cli/cli".into(), ..row(number) }
}

/// Lets `result`'s load, asked for at input time `asked_at`, answer `rows`.
fn answer(
    services: &Services,
    result: &mut ConnectionResult,
    rows: Vec<PullRequestSummary>,
    asked_at: f64,
) {
    result.asked_at = asked_at;
    result.load.start(&services.background, async move { Ok(rows) });
}

#[test]
fn merged_and_closed_rows_are_reported_as_finished() {
    let finished = |number, state| PullRequestSummary { state, ..row(number, "") };
    let rows = [
        finished(1, PullRequestState::Open),
        finished(2, PullRequestState::Merged),
        finished(3, PullRequestState::Closed),
    ];
    let finished = ["gh-1|cli/cli|2", "gh-1|cli/cli|3"];
    assert_eq!(finished_keys("gh-1", Stored::Kept, &rows), finished);
    assert_eq!(finished_keys("gh-1", Stored::Reconciled, &rows), finished);
    assert!(finished_keys("gh-1", Stored::Dropped, &rows).is_empty(), "a refused answer");
}

/// The card's answer was asked at 10, another page's for the same list at 12 and is held. The
/// card's answer arrives last: the card shows the held rows, never its own, and its answer times
/// stay. Its next answer, asked later, lands with the clock's time.
#[test]
fn a_dropped_answer_is_never_shown() {
    let scratch = ScratchDir::new("lists-dropped-answer");
    let mut services = tests::services(&scratch);
    let start = WallTime::from_unix_millis(1_700_000_000_000);
    let clock = ManualClock::new(start);
    services.set_clock(Arc::new(clock.clone()));
    let connection = samples::connection("gl", ProviderKind::GitLab, "https://gitlab.example.com");
    let query = PullRequestQuery::in_repository(
        "cli/cli".into(),
        PullRequestScope::Visible,
        StateFilter::Open,
        PAGE_SIZE,
    );
    let key = query_cache_key(&connection, Some("cli/cli"), query.scope, query.state);
    let held = vec![row(1, "held, asked at 12")];
    services.cache.put_answer(&key, held.clone(), 12.0, 13.0);
    let mut result =
        ConnectionResult::new(&mut services, &connection, key, ListRequest::Query(query));
    let seeded = result.answered_wall();
    assert_eq!(seeded, Some(start));

    clock.advance(Duration::from_secs(60));
    answer(&services, &mut result, vec![row(1, "own, asked at 10")], 10.0);
    poll_until("the older answer", || {
        poll_results(std::slice::from_mut(&mut result), &mut services);
        !result.load.is_loading()
    });
    assert_eq!(result.load.ready(), Some(&held), "the held rows, not the refused answer");
    assert_eq!(result.answered_wall(), seeded, "a refused answer moves no answer time");
    assert!(result.answered_at.abs() < f64::EPSILON);
    assert!(!result.demand.is_wanted(), "the held answer was asked later: nothing to ask again");

    answer(&services, &mut result, vec![row(1, "own, asked at 20")], 20.0);
    poll_until("the later answer", || {
        poll_results(std::slice::from_mut(&mut result), &mut services);
        !result.load.is_loading()
    });
    assert_eq!(result.load.ready(), Some(&vec![row(1, "own, asked at 20")]));
    assert_eq!(result.answered_wall(), Some(start.plus(Duration::from_secs(60))));
    assert!(!result.is_saved());
}
