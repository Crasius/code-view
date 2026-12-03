use std::time::Duration;

use cv_testkit::clock::ManualClock;
use cv_testkit::samples;
use review_core::{PipelineRun, PullRequestSummary, RepositoryInfo, WallTime};

use super::*;

impl PageValue for String {}
impl PageValue for Vec<String> {}
impl PageValue for u32 {}

const START: WallTime = WallTime::from_unix_millis(1_700_000_000_000);

fn row(number: u64, title: &str) -> PullRequestSummary {
    PullRequestSummary { title: title.to_owned(), ..samples::summary("acme/app", number) }
}

fn repository() -> RepositoryInfo {
    RepositoryInfo {
        key: "group/app".into(),
        name: "app".into(),
        description: None,
        web_url: "https://example.com/group/app".into(),
        default_branch: Some("main".into()),
    }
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
    let repositories = vec![repository()];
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

/// A read borrows the answer held in memory and one saved by an earlier run alike, and leaves the
/// answer there for the next read: what a picker open on every frame reads without a copy.
#[test]
fn a_read_borrows_the_answer_held_and_the_one_saved() {
    let dir = cv_testkit::ScratchDir::new("page-cache-read");
    let cold = ColdTier::new(&dir.app_paths());
    let mut cache = PageCache::with_cold(cold.clone());
    cache.put("repositories", vec![repository()], 10.0);
    let keys = |cache: &mut PageCache| {
        cache.read("repositories", |held: &Vec<RepositoryInfo>| {
            held.iter().map(|info| info.key.clone()).collect::<Vec<_>>()
        })
    };
    assert_eq!(keys(&mut cache), Some(vec!["group/app".to_owned()]));
    assert_eq!(cache.read("missing", |held: &Vec<RepositoryInfo>| held.len()), None);
    assert_eq!(cache.read("repositories", |held: &u32| *held), None, "another type is a miss");
    cold.flush();

    let mut restarted = PageCache::with_cold(cold);
    assert_eq!(keys(&mut restarted), Some(vec!["group/app".to_owned()]), "decoded from the disk");
    assert_eq!(keys(&mut restarted), Some(vec!["group/app".to_owned()]), "and held after that");
    assert!(restarted.is_stale("repositories", 0.0), "a saved answer still refreshes at once");
}

/// Regression (second review of the list switch, finding 16): the list answers an earlier version
/// saved under the page kind stayed on the disk and were read into memory at every start, though
/// nothing asks for them since the lists have a store of their own. The format version moved on:
/// every older file is dropped at the first start, and a detail costs one miss.
#[test]
fn saved_list_answers_of_earlier_runs_are_dropped() {
    let dir = cv_testkit::ScratchDir::new("page-cache-old-lists");
    let cold = ColdTier::new(&dir.app_paths());
    let saved = |key: &str, value: Vec<u8>| {
        cold.write(COLD_KIND, 2, key.to_owned(), move || Some(envelope(START, &value)));
    };
    let rows = serde_json::to_vec(&vec![row(1, "listed")]).expect("rows encode");
    saved("pulls|gh|Open", rows);
    saved("pr|gh|acme/app|1|detail", b"{}".to_vec());
    cold.flush();
    assert!(cold.read(COLD_KIND, 2, "pulls|gh|Open").is_some(), "saved by the earlier version");

    let _started = PageCache::with_cold(cold.clone());
    assert_eq!(cold.read(COLD_KIND, 2, "pulls|gh|Open"), None, "the old list answer is gone");
    assert_eq!(cold.read(COLD_KIND, 2, "pr|gh|acme/app|1|detail"), None, "a detail misses once");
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

/// An answer asked for before the one held is refused, and the caller hears so: it must not
/// show what the cache does not hold.
#[test]
fn an_older_answer_is_reported_dropped() {
    let clock = ManualClock::new(START);
    let mut cache = PageCache::default();
    cache.set_clock(Arc::new(clock.clone()));
    let stored = cache.put_answer("detail", "asked at 12".to_owned(), 12.0, 13.0);
    assert_eq!(stored, Stored::Kept);

    clock.advance(Duration::from_secs(30));
    let stored = cache.put_answer("detail", "asked at 10".to_owned(), 10.0, 40.0);
    assert_eq!(stored, Stored::Dropped);
    assert_eq!(cache.get::<String>("detail").as_deref(), Some("asked at 12"));
    let answered = cache.stamps("detail").map(|stamps| stamps.answered);
    assert_eq!(answered, Some(START), "the held answer's time stays");
}

/// An answer too large for the memory tier still lives on the disk. A write on it after a restart
/// keeps the time it was answered at.
#[test]
fn a_write_on_an_answer_too_large_for_memory_keeps_its_time() {
    let dir = cv_testkit::ScratchDir::new("page-cache-large-write");
    let cold = ColdTier::new(&dir.app_paths());
    let clock = ManualClock::new(START);
    let large = vec![RepositoryInfo { description: Some("long ".repeat(600_000)), ..repository() }];
    let mut cache = PageCache::with_cold(cold.clone());
    cache.set_clock(Arc::new(clock.clone()));
    cache.put("repositories", large, 10.0);
    cold.flush();

    clock.advance(Duration::from_secs(3_600));
    let mut restarted = PageCache::with_cold(cold.clone());
    restarted.set_clock(Arc::new(clock));
    assert!(restarted.update("repositories", 1.0, |held: &mut Vec<RepositoryInfo>| {
        held[0].name = "renamed".to_owned();
        true
    }));
    cold.flush();

    let again = PageCache::with_cold(cold);
    assert_eq!(again.stamps("repositories").map(|stamps| stamps.answered), Some(START));
}

/// A merge of the user's changed the detail at 15; an answer asked at 12 cannot show it and stays
/// out, and the detail stays outdated.
#[test]
fn an_answer_asked_before_a_write_keeps_the_write() {
    let mut cache = PageCache::default();
    cache.put("detail", "before".to_owned(), 10.0);
    assert!(cache.update("detail", 15.0, |detail: &mut String| {
        *detail = "written".to_owned();
        true
    }));
    let stored = cache.put_answer("detail", "asked before".to_owned(), 12.0, 20.0);
    assert_eq!(stored, Stored::Dropped, "the write stays");
    assert_eq!(cache.get::<String>("detail").as_deref(), Some("written"));
    assert!(cache.is_stale("detail", 20.5), "the next visit still asks the host");
    let stored = cache.put_answer("detail", "asked after".to_owned(), 16.0, 21.0);
    assert_eq!(stored, Stored::Kept);
}

/// A write changes the answer in place and makes it stale; an answer asked for before the
/// write cannot show it and stays out.
#[test]
fn an_update_after_a_write_is_outdated_and_shuts_out_older_answers() {
    let mut cache = PageCache::default();
    cache.put("pr|gh|1|threads", vec!["open".to_owned()], 10.0);
    cache.put("pr|gl|1|threads", vec!["open".to_owned()], 10.0);
    let changed = cache.update("pr|gh|1|threads", 15.0, |rows: &mut Vec<String>| {
        rows[0] = "resolved".to_owned();
        true
    });
    assert!(changed);
    assert!(!cache.update("pr|gh|1|threads", 15.0, |_: &mut Vec<String>| false));
    assert!(cache.is_stale("pr|gh|1|threads", 15.5), "the next visit asks the host");
    cache.put("pr|gh|1|threads", vec!["open".to_owned()], 12.0);
    assert_eq!(cache.get::<Vec<String>>("pr|gh|1|threads"), Some(vec!["resolved".to_owned()]));

    assert!(!cache.is_stale("pr|gl|1|threads", 15.5));
    cache.mark_outdated("pr|gl|");
    assert!(cache.is_stale("pr|gl|1|threads", 15.5));
}
