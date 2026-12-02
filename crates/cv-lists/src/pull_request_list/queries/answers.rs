//! A card's rows from the answers of its units ([`review_core::listing`]). Until the list store
//! takes the answers unit by unit, a card stays one listing: the first failing unit fails it, as
//! a failed listing did before units, and the rows of several units merge into one list.

use std::cmp::Reverse;
use std::collections::HashSet;

use review_core::listing::{ListAsk, UnitAnswer};
use review_core::{ProviderError, PullRequestSummary};

/// The rows a card of several groups or organizations shows at most: the page size of every
/// listing before units.
const PAGE_SIZE: usize = 100;

/// The rows of `answers` for `ask`, or the first unit's failure. One unit's rows show as it
/// answered them. Those of several show each pull request once: a set of starred repositories
/// most recently active first, groups and organizations newest created first, at most
/// [`PAGE_SIZE`].
pub(super) fn rows(
    ask: &ListAsk,
    answers: Vec<UnitAnswer>,
) -> Result<Vec<PullRequestSummary>, ProviderError> {
    let several = answers.len() > 1;
    let mut rows = Vec::new();
    for answer in answers {
        rows.extend(answer.outcome?.rows);
    }
    if !several {
        return Ok(rows);
    }
    let mut seen = HashSet::new();
    rows.retain(|row| seen.insert((row.repository_key.clone(), row.number)));
    if ask.repositories.is_empty() {
        rows.sort_by_key(|row| Reverse(row.created_at));
        rows.truncate(PAGE_SIZE);
    } else {
        rows.sort_by_key(|row| Reverse(row.last_activity()));
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use review_core::listing::{ListAsk, UnitAnswer, UnitId, UnitRows};
    use review_core::{ProviderError, PullRequestScope, PullRequestSummary, StateFilter};
    use time::macros::datetime;

    use super::rows;

    fn row(repository: &str, number: u64, created_day: u8) -> PullRequestSummary {
        let created = datetime!(2026-10-01 10:00 UTC).replace_day(created_day).expect("a day");
        PullRequestSummary {
            repository_key: repository.into(),
            created_at: created,
            updated_at: None,
            ..crate::pull_request_list::list_rows::tests::row(number)
        }
    }

    fn answer(unit: &str, outcome: Result<Vec<PullRequestSummary>, ProviderError>) -> UnitAnswer {
        let outcome = outcome.map(|rows| UnitRows::full(rows, usize::MAX));
        UnitAnswer { unit: UnitId::new(unit), outcome }
    }

    fn overview() -> ListAsk {
        super::super::ask(PullRequestScope::Visible, StateFilter::Open, None)
    }

    /// GitLab without groups lists what the user created, is assigned and reviews: one pull
    /// request in two of them shows once, and the card is newest first.
    #[test]
    fn rows_of_several_units_merge_each_once_newest_first() {
        let answers = vec![
            answer("mine:created:open", Ok(vec![row("b/two", 2, 3), row("a/one", 1, 1)])),
            answer("mine:assigned:open", Ok(vec![row("b/two", 2, 3)])),
            answer("mine:review:open", Ok(vec![row("c/three", 9, 2)])),
        ];
        let keys: Vec<(String, u64)> = rows(&overview(), answers)
            .expect("every unit answered")
            .into_iter()
            .map(|row| (row.repository_key, row.number))
            .collect();
        let expected = [("b/two", 2), ("c/three", 9), ("a/one", 1)];
        assert_eq!(keys, expected.map(|(key, number)| (key.to_owned(), number)));
    }

    /// Until the store keeps each unit's answer, one failing unit fails the card.
    #[test]
    fn a_failing_unit_fails_the_card() {
        let offline = ProviderError::Network("offline".into());
        let answers = vec![
            answer("group:a:all:open", Ok(vec![row("a/one", 1, 1)])),
            answer("group:b:all:open", Err(offline.clone())),
        ];
        let failed = rows(&overview(), answers).expect_err("the card fails");
        assert_eq!(failed.to_string(), offline.to_string());
    }
}
