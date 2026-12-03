//! The list behind "Show" of a partly failed list: one line per failed source with its own
//! action, "Retry all" on top when one can be retried.

use cv_base::theme::{self, icons, style};
use egui::{Response, RichText, Ui, WidgetInfo};

use super::words::action;
use super::{ChipAction, FailedSource, Freshness, SEPARATOR, SourceAction};
use crate::{buttons, time_text};

/// The least width of the list.
const WIDTH: f32 = 280.0;

/// Opens and closes the list on clicks of `show` and returns the action picked in it.
pub(super) fn popup(show: &Response, freshness: &Freshness<'_>) -> Option<ChipAction> {
    let Freshness::PartlyFailed { sources, can_retry, .. } = *freshness else {
        return None;
    };
    let popup = egui::Popup::menu(show).accessible_name("Sources not updated");
    popup.show(|ui| list(ui, sources, can_retry)).and_then(|shown| shown.inner)
}

fn list(ui: &mut Ui, sources: &[FailedSource<'_>], can_retry: bool) -> Option<ChipAction> {
    ui.set_min_width(WIDTH);
    let palette = theme::palette(ui.ctx());
    let mut picked = None;
    if can_retry && buttons::subtle(ui, icons::ARROW_CLOCKWISE, "Retry all").clicked() {
        picked = Some(ChipAction::RetryAll);
    }
    for (index, source) in sources.iter().enumerate() {
        ui.add_space(style::SPACE_XS);
        ui.label(RichText::new(source.name).strong());
        let detail = match source.age {
            Some(age) => {
                super::tick(ui, time_text::until_next_change(age));
                format!("{}{SEPARATOR}checked {}", source.message, time_text::age(age))
            }
            None => source.message.to_owned(),
        };
        ui.label(RichText::new(detail).size(style::SMALL_SIZE).color(palette.text_secondary));
        let Some((icon, words, action)) = action_of(source.action, index) else {
            continue;
        };
        let response = buttons::subtle(ui, icon, words);
        let name = source.name;
        response.widget_info(|| {
            WidgetInfo::labeled(egui::Role::Button, true, format!("{words} {name}"))
        });
        if response.clicked() {
            picked = Some(action);
        }
    }
    picked
}

/// The button of a source's way out: its icon, its words and what it answers.
fn action_of(
    action: SourceAction,
    index: usize,
) -> Option<(&'static str, &'static str, ChipAction)> {
    match action {
        SourceAction::Retry => {
            Some((icons::ARROW_CLOCKWISE, action::RETRY, ChipAction::RetrySource(index)))
        }
        SourceAction::Authorize => {
            Some((icons::KEY, action::AUTHORIZE, ChipAction::AuthorizeSource(index)))
        }
        SourceAction::RemoveStar => {
            Some((icons::STAR, action::REMOVE_STAR, ChipAction::RemoveStarOf(index)))
        }
        SourceAction::OpenRepositories => {
            Some((icons::BOOKS, action::OPEN_REPOSITORIES, ChipAction::OpenRepositoriesOf(index)))
        }
        SourceAction::None => None,
    }
}
