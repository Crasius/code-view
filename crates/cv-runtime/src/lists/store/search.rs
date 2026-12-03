//! The title bar's search over the row table (`ListStore::search`).

use std::cmp;
use std::sync::Arc;

use review_core::PullRequestSummary;

use super::super::state::State;
use crate::route::PullRequestKey;

/// How a row matches the search's text, the best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum SearchRank {
    /// Its number is the text.
    Number,
    /// Its title starts with the text.
    TitleStart,
    /// The text is in its title, author, repository or a label.
    Other,
}

/// A row the search found, by reference into the store.
type Found<'a> = (SearchRank, &'a PullRequestKey, &'a Arc<PullRequestSummary>);

/// Up to `limit` rows of `state` that match `text` (`ListStore::search`).
pub(super) fn search(
    state: &State,
    text: &str,
    limit: usize,
) -> Vec<(PullRequestKey, Arc<PullRequestSummary>)> {
    let needle = text.trim().to_lowercase();
    let number = needle.trim_start_matches(['#', '!']).parse::<u64>().ok();
    let mut found: Vec<Found<'_>> = state
        .rows
        .iter()
        .filter_map(|(key, row)| Some((rank(row, &needle, number)?, key, row)))
        .collect();
    let numbers = found.iter().filter(|(rank, ..)| *rank == SearchRank::Number).count();
    let kept = limit.max(numbers);
    if found.len() > kept {
        found.select_nth_unstable_by(kept, in_search_order);
        found.truncate(kept);
    }
    found.sort_by(in_search_order);
    found.into_iter().map(|(_, key, row)| (key.clone(), Arc::clone(row))).collect()
}

/// How `row` matches `needle` (trimmed and lowercased; `number`: the number it names, without
/// `#`/`!`); `None` when it does not. Every row matches an empty needle.
fn rank(row: &PullRequestSummary, needle: &str, number: Option<u64>) -> Option<SearchRank> {
    if number == Some(row.number) {
        return Some(SearchRank::Number);
    }
    let title = row.title.to_lowercase();
    if title.starts_with(needle) {
        return Some(SearchRank::TitleStart);
    }
    let contains = |text: &str| text.to_lowercase().contains(needle);
    let is_match = title.contains(needle)
        || contains(&row.author.display_name)
        || contains(&row.repository_key)
        || row.labels.iter().any(|label| contains(&label.name));
    is_match.then_some(SearchRank::Other)
}

/// The search's order: by [`SearchRank`], then the newest created, then by repository and number.
fn in_search_order(a: &Found<'_>, b: &Found<'_>) -> cmp::Ordering {
    let (a_rank, a_key, a_row) = a;
    let (b_rank, b_key, b_row) = b;
    a_rank.cmp(b_rank).then_with(|| {
        (b_row.created_at, &a_key.repository_key, a_row.number).cmp(&(
            a_row.created_at,
            &b_key.repository_key,
            b_row.number,
        ))
    })
}
