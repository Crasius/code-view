//! The row a card ends with when a unit of its list stopped at its row limit: how many pull
//! requests show, and one way to the rest. The count is the list's own rows, never the rows other
//! lists brought beside them; the host's total only when exactly one unit is cut
//! (`cv_runtime::lists::ListView::truncated`).
//!
//! - A connection's card of the overview lists the newest pull requests across its repositories:
//!   "Choose repository" opens the overview's repository picker, whose choice lists that
//!   repository's own newest rows.
//! - A card of one repository (the repository page, a Favorites card, the overview filter's own
//!   list) lists the most recently updated ones, or the newest created where its rows carry no
//!   update time (Azure DevOps; the rule of the section header, `sections::has_update_time`):
//!   "Open in browser" opens the repository on its host, where its web address is at hand (the
//!   Repositories page's cached first page); without one the footer only says how many show.
//! - A cut card that shows no row (a repository of a cut batched search whose rows the search never
//!   reached) names no order and no count: it says the list stopped at its limit.
//!
//! It keeps the insets of the notes above it and, as part of the card's body, never shows on a
//! collapsed card.

use cv_base::theme::icons;
use cv_widgets::buttons;
use cv_widgets::freshness::action;
use egui::{Rect, Ui, WidgetInfo};
use review_core::listing::Truncated;

use super::super::super::filters::REPOSITORY_PICKER;
use super::super::super::queries::ConnectionResult;
use super::super::super::toolbar::open_picker;
use super::super::notes::note_with_button;
use super::sections::has_update_time;

/// The footer of a cut card.
#[derive(Clone, Copy)]
pub(crate) struct Footer<'a> {
    truncated: Truncated,
    /// The repository the card lists and its web address, where known; `None` for a connection's
    /// card of the overview.
    repository: Option<(&'a str, Option<&'a str>)>,
    /// The Favorites card mixes repositories: the text names the cut one.
    names_repository: bool,
    /// A row of the card carries the host's update time; else the host listed the newest created.
    has_update_time: bool,
}

impl<'a> Footer<'a> {
    /// The footer of `card`, when a unit of its list is cut.
    pub(crate) fn of(card: &'a ConnectionResult) -> Option<Self> {
        let truncated = card.truncated()?;
        let repository = card.repository().map(|key| (key, card.web_url()));
        let has_update_time = has_update_time(card.rows().unwrap_or_default());
        Some(Self { truncated, repository, names_repository: false, has_update_time })
    }

    /// The footer of the Favorites card's `card`, when a unit of its list is cut: the rows of
    /// several repositories mix there, so the text names the cut one.
    pub(crate) fn in_lane(card: &'a ConnectionResult) -> Option<Self> {
        Some(Self { names_repository: true, ..Self::of(card)? })
    }

    /// What the footer says.
    fn text(&self) -> String {
        let Truncated { shown, total } = self.truncated;
        let named = match self.repository {
            Some((repository, _)) if self.names_repository => format!("{repository}: "),
            _ => String::new(),
        };
        if shown == 0 {
            // No row to read an order from, and a cut batch may hold none of this card's rows.
            return format!(
                "{named}The list stopped at its limit before showing any pull request."
            );
        }
        let noun = if shown == 1 { "pull request" } else { "pull requests" };
        if self.repository.is_none() {
            return format!("Showing the newest {shown} {noun}.");
        }
        let of = total.map(|total| format!(" of {total}")).unwrap_or_default();
        let which = if self.has_update_time {
            format!("the {shown} most recently updated {noun}")
        } else {
            format!("the newest {shown} {noun}")
        };
        format!("{named}Showing {which}{of}.")
    }
}

/// Paints `footer` in `rect` and carries out its action.
pub(crate) fn paint(ui: &mut Ui, rect: Rect, footer: &Footer<'_>) {
    let text = footer.text();
    match footer.repository {
        None => {
            let chooses = note_with_button(ui, rect, &text, &text, |ui| {
                buttons::subtle(ui, icons::FUNNEL, action::CHOOSE_REPOSITORY).clicked()
            });
            if chooses {
                open_picker(ui.ctx(), REPOSITORY_PICKER);
            }
        }
        Some((repository, Some(url))) => {
            let opens = note_with_button(ui, rect, &text, &text, |ui| {
                let response =
                    buttons::subtle(ui, icons::ARROW_SQUARE_OUT, action::OPEN_IN_BROWSER);
                let name = format!("Open {repository} in browser");
                response.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, &name));
                response.on_hover_text(url).clicked()
            });
            if opens {
                ui.ctx().open_url(egui::OpenUrl::new_tab(url));
            }
        }
        Some((_, None)) => {
            note_with_button(ui, rect, &text, &text, |_| false);
        }
    }
}

#[cfg(test)]
mod tests {
    use review_core::listing::Truncated;

    use super::Footer;

    fn text(shown: usize, total: Option<u64>, repository: Option<&str>, names: bool) -> String {
        let truncated = Truncated { shown, total };
        let repository = repository.map(|key| (key, None));
        Footer { truncated, repository, names_repository: names, has_update_time: true }.text()
    }

    /// The footer of a repository's card whose rows carry no update time (Azure DevOps).
    fn created_text(shown: usize, total: Option<u64>, names: bool) -> String {
        let truncated = Truncated { shown, total };
        let repository = Some(("acme/app", None));
        Footer { truncated, repository, names_repository: names, has_update_time: false }.text()
    }

    #[test]
    fn a_footer_says_how_many_rows_show_and_of_what() {
        assert_eq!(text(100, Some(240), None, false), "Showing the newest 100 pull requests.");
        let one = "Showing the 100 most recently updated pull requests of 240.";
        assert_eq!(text(100, Some(240), Some("acme/app"), false), one);
        let unknown = "Showing the 100 most recently updated pull requests.";
        assert_eq!(text(100, None, Some("acme/app"), false), unknown);
        let lane = "acme/app: Showing the 100 most recently updated pull requests.";
        assert_eq!(text(100, None, Some("acme/app"), true), lane);
        assert_eq!(text(1, None, None, false), "Showing the newest 1 pull request.");
        assert_eq!(created_text(100, None, false), "Showing the newest 100 pull requests.");
        let lane = "acme/app: Showing the newest 100 pull requests of 240.";
        assert_eq!(created_text(100, Some(240), true), lane);
        let none = "acme/app: The list stopped at its limit before showing any pull request.";
        assert_eq!(text(0, None, Some("acme/app"), true), none);
        assert_eq!(created_text(0, Some(240), true), none);
        let none = "The list stopped at its limit before showing any pull request.";
        assert_eq!(text(0, Some(240), Some("acme/app"), false), none);
        assert_eq!(text(0, None, None, false), none);
    }
}
