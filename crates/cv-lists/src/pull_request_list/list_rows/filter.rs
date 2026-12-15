//! Which loaded rows a list shows and in what order: the overview's repository choice, a
//! repository list's person and the labels of every list ([`RowFilter`]), and the starred
//! repositories first ([`favorites_first`]).
//!
//! The label filter narrows the rows already loaded, like the person filter: every host's listing
//! names each pull request's labels, so a pick asks the host nothing. It narrows what the listings
//! brought, which reach as far as the host's limits (a cut card keeps its footer).

use cv_base::theme::icons;
use review_core::{Label, PullRequestSummary};
use review_store::{Favorites, carries_labels};

use super::super::person::PersonMatch;
use super::ListAction;

/// The overview's repository choice, a repository list's person and the label filter, applied to
/// loaded rows.
#[derive(Clone, PartialEq)]
pub(crate) struct RowFilter {
    repository: Option<(String, String)>,
    person: Option<PersonMatch>,
    /// Labels a row must carry, every one ([`review_store::ListFilters::labels`]).
    labels: Vec<Label>,
}

impl RowFilter {
    pub(crate) fn new(
        repository: Option<&(String, String)>,
        person: Option<PersonMatch>,
        labels: &[Label],
    ) -> Self {
        Self { repository: repository.cloned(), person, labels: labels.to_vec() }
    }

    pub(super) fn matches(&self, connection_id: &str, pull_request: &PullRequestSummary) -> bool {
        let in_repository =
            self.repository.as_ref().is_none_or(|(wanted_connection, wanted_repository)| {
                wanted_connection == connection_id
                    && *wanted_repository == pull_request.repository_key
            });
        in_repository
            && self.person.as_ref().is_none_or(|person| person.matches(pull_request))
            && carries_labels(&pull_request.labels, &self.labels)
    }

    /// The note of a card whose rows this filter hid, and the button that lifts it: (text, icon,
    /// label, action). The labels lead: a click in a row set them, so they are the likelier cause.
    pub(super) fn empty_note(&self) -> (String, &'static str, &'static str, ListAction) {
        if !self.labels.is_empty() {
            return (labels_note(&self.labels), icons::X, CLEAR_LABELS, ListAction::ClearLabels);
        }
        match &self.person {
            Some(person) => {
                (person.empty_note(), icons::X, "Clear person filter", ListAction::ClearPerson)
            }
            None => (
                "No pull requests in the chosen repository.".to_owned(),
                icons::X,
                "Clear filters",
                ListAction::ClearFilters,
            ),
        }
    }
}

/// The label filter's button that lifts it, in a card's note and the header's label bar.
pub(crate) const CLEAR_LABELS: &str = "Clear label filter";

/// "No pull requests with the label bug." or "… with the labels bug and ui." for `labels`.
fn labels_note(labels: &[Label]) -> String {
    let names: Vec<&str> = labels.iter().map(|label| label.name.as_str()).collect();
    match names.split_last() {
        Some((last, [])) => format!("No pull requests with the label {last}."),
        Some((last, rest)) => {
            format!("No pull requests with the labels {} and {last}.", rest.join(", "))
        }
        None => "No pull requests in this view.".to_owned(),
    }
}

/// Moves the rows of starred repositories to the top of a card of `connection_id`, keeping the
/// order within both groups: the overview's order while its Favorites lane is hidden.
pub(super) fn favorites_first(
    rows: &mut [&PullRequestSummary],
    connection_id: &str,
    favorites: &Favorites,
) {
    rows.sort_by_key(|row| !favorites.contains(connection_id, &row.repository_key));
}

#[cfg(test)]
mod tests {
    use review_core::Label;
    use review_store::Favorites;

    use super::{RowFilter, favorites_first};
    use crate::pull_request_list::list_rows::ListAction;
    use crate::pull_request_list::list_rows::tests::row;

    fn label(name: &str) -> Label {
        Label { name: name.to_owned(), color: None, description: None }
    }

    /// The labels narrow on top of the repository choice: a row shows only with every label of
    /// the filter, in the chosen repository; the empty note lifts the labels first.
    #[test]
    fn labels_narrow_together_and_with_the_repository() {
        let mut rows: Vec<_> = (1..=4).map(row).collect();
        rows[0].labels = vec![label("bug")];
        rows[1].labels = vec![label("Bug"), label("ui")];
        rows[2].labels = vec![label("bug"), label("ui")];
        rows[2].repository_key = "group/api".into();
        let shown = |filter: &RowFilter| -> Vec<u64> {
            rows.iter().filter(|row| filter.matches("gl", row)).map(|row| row.number).collect()
        };
        let repository = ("gl".to_owned(), "group/app".to_owned());
        let cases = [
            (None, vec![], vec![1, 2, 3, 4], "no filter"),
            (None, vec![label("bug")], vec![1, 2, 3], "one label, any case"),
            (None, vec![label("bug"), label("UI")], vec![2, 3], "both labels"),
            (Some(&repository), vec![label("bug"), label("ui")], vec![2], "and the repository"),
        ];
        for (repository, labels, expected, case) in cases {
            assert_eq!(shown(&RowFilter::new(repository, None, &labels)), expected, "{case}");
        }
        let both = RowFilter::new(Some(&repository), None, &[label("bug"), label("ui")]);
        let (text, _, _, action) = both.empty_note();
        assert_eq!(text, "No pull requests with the labels bug and ui.");
        assert!(matches!(action, ListAction::ClearLabels));
    }

    #[test]
    fn starred_rows_lead_in_their_own_order() {
        let mut rows: Vec<_> = (1..=5).map(row).collect();
        for (number, repository) in [(2, "team/api"), (4, "team/api"), (5, "team/web")] {
            rows[number - 1].repository_key = repository.into();
        }
        let mut favorites = Favorites::default();
        favorites.toggle("gl", "team/api");
        favorites.toggle("gh", "group/app");
        let mut order: Vec<_> = rows.iter().collect();
        favorites_first(&mut order, "gl", &favorites);
        let numbers: Vec<u64> = order.iter().map(|row| row.number).collect();
        assert_eq!(numbers, [2, 4, 1, 3, 5], "a star of another connection lifts nothing");
    }
}
