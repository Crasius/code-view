use std::time::Duration;

use cv_testkit::clock::ManualClock;
use cv_testkit::samples;
use review_core::{PipelineRun, PullRequestState, PullRequestSummary, RepositoryInfo};

use super::*;

impl PageValue for String {}
impl PageValue for Vec<String> {}
impl PageValue for u32 {}

const START: WallTime = WallTime::from_unix_millis(1_700_000_000_000);

fn row(number: u64, title: &str) -> PullRequestSummary {
    PullRequestSummary { title: title.to_owned(), ..samples::summary("acme/app", number) }
}

/// `row`, updated on the host `minutes` after it was created.
fn updated(row: PullRequestSummary, minutes: u64) -> PullRequestSummary {
    let at = row.created_at + Duration::from_secs(60 * minutes);
    PullRequestSummary { updated_at: Some(at), ..row }
}

#[test]
fn returns_what_was_stored_and_tracks_age() {
    let mut cache = PageCache::default();
    cache.put("a", vec!["one".to_owned()], 10.0);
    assert_eq!(cache.stored_at("a"), Some(10.0));
    assert_eq!(cache.stored_at("missing"), None);
    assert_eq!(cache.get::<Vec<String>>("a"), Some(vec!["one".to_owned()]));
    assert_eq!(cache.get::<u32>("a"), None, "another type under the same key is a miss");
    assert!(!cache.is_stale("a", 10.0 + REVISIT_FRESH.as_secs_f64() - 1.0));
    assert!(cache.is_stale("a", 10.0 + REVISIT_FRESH.as_secs_f64()));
    assert!(cache.is_stale("missing", 0.0));
}

#[test]
fn saved_answers_come_back_stale_and_memory_only_ones_stay_out() {
    let dir = cv_testkit::ScratchDir::new("page-cache-cold");
    let cold = ColdTier::new(&dir.app_paths());
    let repositories = vec![RepositoryInfo {
        key: "group/app".into(),
        name: "app".into(),
        description: None,
        web_url: "https://example.com/group/app".into(),
        default_branch: Some("main".into()),
    }];
    let mut cache = PageCache::with_cold(cold.clone());
    cache.put("runs", Arc::<[PipelineRun]>::from([]), 10.0);
    cache.put("repositories", repositories.clone(), 10.0);
    cold.flush();
    assert!(cold.read(COLD_KIND, COLD_VERSION, "repositories").is_some(), "on the disk");
    assert_eq!(cold.read(COLD_KIND, COLD_VERSION, "runs"), None, "pipelines stay in memory");
    let mut restarted = PageCache::with_cold(cold);
    assert_eq!(restarted.get::<Vec<RepositoryInfo>>("repositories"), Some(repositories));
    assert!(restarted.is_stale("repositories", 0.0), "a saved answer refreshes at once");
    assert_eq!(restarted.stored_at("repositories"), None, "it arrived in no frame of this run");
    assert_eq!(restarted.get::<Arc<[PipelineRun]>>("runs"), None);
}

/// A saved answer comes back with the wall-clock time it arrived in the earlier run, before and
/// after it is decoded, and says it is a saved copy until an answer of this run replaces it.
#[test]
fn a_saved_answer_keeps_its_wall_time() {
    let dir = cv_testkit::ScratchDir::new("page-cache-wall-time");
    let cold = ColdTier::new(&dir.app_paths());
    let clock = ManualClock::new(START);
    let mut cache = PageCache::with_cold(cold.clone());
    cache.set_clock(Arc::new(clock.clone()));
    cache.put("list", vec![row(1, "saved")], 10.0);
    assert_eq!((cache.answered_wall("list"), cache.is_saved("list")), (Some(START), false));
    cold.flush();

    clock.advance(Duration::from_secs(3_600));
    let mut restarted = PageCache::with_cold(cold);
    restarted.set_clock(Arc::new(clock));
    assert_eq!(restarted.answered_wall("list"), Some(START), "read without decoding");
    assert!(restarted.is_saved("list"));
    assert_eq!(restarted.get::<Vec<PullRequestSummary>>("list"), Some(vec![row(1, "saved")]));
    assert_eq!((restarted.answered_wall("list"), restarted.is_saved("list")), (Some(START), true));

    restarted.put("list", vec![row(1, "answered")], 1.0);
    let answered = START.plus(Duration::from_secs(3_600));
    assert_eq!(
        (restarted.answered_wall("list"), restarted.is_saved("list")),
        (Some(answered), false)
    );
    assert_eq!(restarted.answered_wall("missing"), None);
}

/// The warm-up's detail, asked for before the page's own and arriving after it, never replaces
/// it; the page's answer stays fresh.
#[test]
fn an_answer_asked_for_earlier_never_replaces_a_later_one() {
    let mut cache = PageCache::default();
    cache.put_answer("detail", "the page's, asked at 12".to_owned(), 12.0, 13.0);
    cache.put_answer("detail", "the warm-up's, asked at 10".to_owned(), 10.0, 40.0);
    assert_eq!(cache.get::<String>("detail").as_deref(), Some("the page's, asked at 12"));
    assert!(cache.is_stale("detail", 40.0), "the warm-up made nothing fresh");
    cache.put_answer("detail", "a refresh, asked at 30".to_owned(), 30.0, 41.0);
    assert_eq!(cache.get::<String>("detail").as_deref(), Some("a refresh, asked at 30"));
    assert!(!cache.is_stale("detail", 42.0), "fresh from its arrival");
}

/// A list answer asked for before the one held is refused, and the caller hears so: it must not
/// show what the cache does not hold.
#[test]
fn an_older_answer_is_reported_dropped() {
    let clock = ManualClock::new(START);
    let mut cache = PageCache::default();
    cache.set_clock(Arc::new(clock.clone()));
    let stored = cache.put_answer("list", vec![row(1, "asked at 12")], 12.0, 13.0);
    assert_eq!(stored, Stored::Kept);
    let revision = cache.revision("list");

    clock.advance(Duration::from_secs(30));
    let stored = cache.put_answer("list", vec![row(1, "asked at 10")], 10.0, 40.0);
    assert_eq!(stored, Stored::Dropped);
    assert_eq!(cache.get::<Vec<PullRequestSummary>>("list"), Some(vec![row(1, "asked at 12")]));
    assert_eq!(cache.revision("list"), revision, "nothing changed");
    assert_eq!(cache.answered_wall("list"), Some(START), "the held answer's time stays");
}

/// The repository's list was asked for at 15; the overview, asked at 20, patched a row of it before
/// that answer arrived. The row keeps the overview's newer copy; the rest is the list's answer.
#[test]
fn an_older_answer_does_not_overwrite_rows_a_later_answer_patched() {
    let mut cache = PageCache::default();
    cache.put_answer("repository", vec![updated(row(1, "old"), 0)], 10.0, 11.0);
    let newer = updated(row(1, "renamed"), 5);
    assert!(cache.patch("repository", 20.0, |rows: &mut Vec<PullRequestSummary>| {
        rows[0] = newer.clone();
        true
    }));

    let answer = vec![updated(row(1, "old"), 0), updated(row(2, "new"), 1)];
    let stored = cache.put_answer("repository", answer, 15.0, 30.0);
    assert_eq!(stored, Stored::Reconciled);
    let held: Vec<PullRequestSummary> = cache.get("repository").expect("held");
    assert_eq!(held, [newer.clone(), updated(row(2, "new"), 1)]);
    assert!(!cache.is_stale("repository", 31.0), "an answer all the same: fresh from its arrival");

    let later = updated(row(1, "renamed again"), 9);
    let stored = cache.put_answer("repository", vec![later.clone()], 16.0, 32.0);
    assert_eq!(stored, Stored::Reconciled);
    assert_eq!(cache.get::<Vec<PullRequestSummary>>("repository"), Some(vec![later]), "newer");
    let stored = cache.put_answer("repository", vec![row(3, "after")], 21.0, 33.0);
    assert_eq!(stored, Stored::Kept, "asked after the patch");
}

/// Azure DevOps rows carry no update time. The overview, asked at 20, patched row 1; the list's
/// answer, asked at 15, keeps that row and brings the host's change of row 2, which nothing
/// patched.
#[test]
fn an_older_answer_keeps_only_the_patched_rows_without_update_times() {
    let mut cache = PageCache::default();
    cache.put_answer("repository", vec![row(1, "old"), row(2, "old")], 10.0, 11.0);
    assert!(cache.patch("repository", 20.0, |rows: &mut Vec<PullRequestSummary>| {
        rows[0] = row(1, "renamed by the overview");
        true
    }));

    let answer = vec![row(1, "old"), row(2, "renamed on the host")];
    let stored = cache.put_answer("repository", answer, 15.0, 30.0);
    assert_eq!(stored, Stored::Reconciled);
    let held: Vec<PullRequestSummary> = cache.get("repository").expect("held");
    assert_eq!(held, [row(1, "renamed by the overview"), row(2, "renamed on the host")]);

    let answer = vec![row(1, "old"), row(2, "renamed again")];
    assert_eq!(cache.put_answer("repository", answer, 16.0, 31.0), Stored::Reconciled);
    let held: Vec<PullRequestSummary> = cache.get("repository").expect("held");
    assert_eq!(held, [row(1, "renamed by the overview"), row(2, "renamed again")], "still");
}

/// A merge of the user's at 15 moved row 2 out of the open list. The list's answer, asked at 12,
/// still lists it: it stays out, and the answer's new row comes in.
#[test]
fn an_answer_asked_before_a_write_keeps_the_rows_it_moved_out() {
    let mut cache = PageCache::default();
    cache.put_answer("open", vec![row(1, "open"), row(2, "merged")], 10.0, 11.0);
    assert!(cache.update("open", 15.0, |rows: &mut Vec<PullRequestSummary>| {
        rows.retain(|row| row.number != 2);
        true
    }));

    let answer = vec![row(1, "open"), row(2, "merged"), row(3, "new")];
    assert_eq!(cache.put_answer("open", answer, 12.0, 20.0), Stored::Reconciled);
    let held: Vec<PullRequestSummary> = cache.get("open").expect("held");
    assert_eq!(held, [row(1, "open"), row(3, "new")]);
}

/// An answer too large for the memory tier still lives on the disk. A write on it after a restart
/// keeps the time it was answered at, and it stays a saved copy.
#[test]
fn a_write_on_an_answer_too_large_for_memory_keeps_its_time() {
    let dir = cv_testkit::ScratchDir::new("page-cache-large-write");
    let cold = ColdTier::new(&dir.app_paths());
    let clock = ManualClock::new(START);
    let large = vec![row(1, &"long title ".repeat(300_000))];
    let mut cache = PageCache::with_cold(cold.clone());
    cache.set_clock(Arc::new(clock.clone()));
    cache.put("list", large, 10.0);
    cold.flush();

    clock.advance(Duration::from_secs(3_600));
    let mut restarted = PageCache::with_cold(cold.clone());
    restarted.set_clock(Arc::new(clock));
    assert!(restarted.update("list", 1.0, |rows: &mut Vec<PullRequestSummary>| {
        rows[0].state = PullRequestState::Merged;
        true
    }));
    cold.flush();

    let again = PageCache::with_cold(cold);
    assert_eq!((again.answered_wall("list"), again.is_saved("list")), (Some(START), true));
}

/// A merge of the user's changed a row at 15; the list's answer, asked at 12, cannot show it. The
/// merge stays (the host gives both the same update time), the list's other rows come in, and the
/// list stays outdated.
#[test]
fn an_answer_asked_before_a_write_keeps_the_write() {
    let mut cache = PageCache::default();
    cache.put_answer("list", vec![row(1, "change")], 10.0, 11.0);
    assert!(cache.update("list", 15.0, |rows: &mut Vec<PullRequestSummary>| {
        rows[0].state = PullRequestState::Merged;
        true
    }));

    let stored = cache.put_answer("list", vec![row(1, "change"), row(2, "new")], 12.0, 20.0);
    assert_eq!(stored, Stored::Reconciled);
    let held: Vec<PullRequestSummary> = cache.get("list").expect("held");
    assert_eq!(
        held.iter().map(|row| row.state).collect::<Vec<_>>(),
        [PullRequestState::Merged, PullRequestState::Open]
    );
    assert!(cache.is_stale("list", 20.5), "the next visit still asks the host");

    cache.put("detail", "before".to_owned(), 10.0);
    assert!(cache.update("detail", 15.0, |detail: &mut String| {
        *detail = "written".to_owned();
        true
    }));
    let stored = cache.put_answer("detail", "asked before".to_owned(), 12.0, 20.0);
    assert_eq!(stored, Stored::Dropped, "a kind that cannot reconcile keeps the write");
}

/// A write changes the answer in place and makes it stale; an answer asked for before the
/// write cannot show it and stays out.
#[test]
fn an_update_after_a_write_is_outdated_and_shuts_out_older_answers() {
    let mut cache = PageCache::default();
    cache.put("pulls|gh|Open", vec!["open".to_owned()], 10.0);
    cache.put("pulls|gl|Open", vec!["open".to_owned()], 10.0);
    let changed = cache.update("pulls|gh|Open", 15.0, |rows: &mut Vec<String>| {
        rows[0] = "merged".to_owned();
        true
    });
    assert!(changed);
    assert!(!cache.update("pulls|gh|Open", 15.0, |_: &mut Vec<String>| false));
    assert!(cache.is_stale("pulls|gh|Open", 15.5), "the next visit asks the host");
    cache.put("pulls|gh|Open", vec!["open".to_owned()], 12.0);
    assert_eq!(cache.get::<Vec<String>>("pulls|gh|Open"), Some(vec!["merged".to_owned()]));

    assert!(!cache.is_stale("pulls|gl|Open", 15.5));
    cache.mark_outdated("pulls|gl|");
    assert!(cache.is_stale("pulls|gl|Open", 15.5));
    assert_eq!(cache.keys_with_prefix("pulls|gl|"), ["pulls|gl|Open"]);
}

/// Another list's answer patches a held one in place without changing its age, and only when
/// it was asked for later.
#[test]
fn a_patch_keeps_the_age_and_never_comes_from_an_older_answer() {
    let mut cache = PageCache::default();
    cache.put_answer("pulls|gh|Open", vec!["old".to_owned()], 10.0, 11.0);
    let answered = cache.answered_wall("pulls|gh|Open");
    let revision = cache.revision("pulls|gh|Open");
    let rename = |rows: &mut Vec<String>| {
        rows[0] = "new".to_owned();
        true
    };
    assert!(!cache.patch("pulls|gh|Open", 9.0, rename), "asked for before the held answer");
    assert!(!cache.patch("pulls|gh|missing", 20.0, rename), "nothing held");
    assert_eq!(cache.revision("pulls|gh|Open"), revision);
    assert!(cache.patch("pulls|gh|Open", 20.0, rename));
    assert_eq!(cache.get::<Vec<String>>("pulls|gh|Open"), Some(vec!["new".to_owned()]));
    assert_ne!(cache.revision("pulls|gh|Open"), revision);
    assert_eq!(cache.answered_wall("pulls|gh|Open"), answered, "a patch is no answer");
    assert!(!cache.is_stale("pulls|gh|Open", 11.0 + REVISIT_FRESH.as_secs_f64() - 1.0));
    assert!(cache.is_stale("pulls|gh|Open", 11.0 + REVISIT_FRESH.as_secs_f64()), "its age");
}

/// An answer, a write and a patch move their own key's revision and no other's; a dropped answer
/// moves nothing.
#[test]
fn a_put_moves_only_its_keys_revision() {
    let mut cache = PageCache::default();
    assert_eq!(cache.revision("a"), 0, "nothing held");
    cache.put_answer("a", vec!["a".to_owned()], 10.0, 10.0);
    cache.put_answer("b", vec!["b".to_owned()], 10.0, 10.0);
    let (a, b) = (cache.revision("a"), cache.revision("b"));
    assert_ne!(a, 0);

    cache.put_answer("b", vec!["b2".to_owned()], 11.0, 11.0);
    assert_eq!(cache.revision("a"), a, "another key's answer");
    let b2 = cache.revision("b");
    assert_ne!(b2, b);
    cache.put_answer("b", vec!["older".to_owned()], 10.5, 12.0);
    assert_eq!(cache.revision("b"), b2, "a dropped answer");

    let change = |rows: &mut Vec<String>| {
        rows.push("more".to_owned());
        true
    };
    assert!(cache.update("a", 13.0, change));
    let a2 = cache.revision("a");
    assert_ne!(a2, a);
    assert!(cache.patch("b", 14.0, change));
    assert_eq!(cache.revision("a"), a2, "another key's patch");
    assert_ne!(cache.revision("b"), b2);
}

#[test]
fn a_list_key_tells_its_state_filter() {
    let key = list_part("gh|00ff", "acme/app", PullRequestScope::Repository, StateFilter::Merged);
    assert!(key.starts_with(&lists_of("gh")), "{key}");
    assert!(!key.starts_with(&lists_of("g")), "another connection's id is no prefix");
    assert_eq!(list_state(&key), Some(StateFilter::Merged));
    assert_eq!(list_state(&pull_request_part("gh|acme/app|1", "detail")), None);
}
