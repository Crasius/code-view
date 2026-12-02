//! The header button's face before the checkout is done, and the chip after the branch line that
//! says a checkout exists (and how far behind it is).

use egui::{Rect, Response, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use review_git::checkout::Blocked;
use review_store::checkouts::CheckoutRecord;

use super::{REMOVAL_ID, is_removable};
use cv_base::mailbox;
use cv_base::theme::{self, icons, motion, style};
use cv_runtime::route::PullRequestKey;
use cv_services::Services;
use cv_services::checkouts::{Status, reason};
use cv_widgets::numbers::counted;
use cv_widgets::{buttons, elide, focus, row};

const BAR_HEIGHT: f32 = 2.0;
const REMOVE_LINK: &str = "Remove worktree…";

/// Where the checkout stands before it is done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Face {
    Idle,
    Running { done: usize, total: usize },
    Failed,
}

/// The header button: a secondary button with an icon (none while running), its label, a caret,
/// and a thin progress bar along its bottom while a checkout runs. A `compact` button with an icon
/// shows the label only as its tooltip, so a narrow header keeps room for the title.
pub(super) fn face(ui: &mut Ui, state: Face, is_open: bool, compact: bool) -> Response {
    let palette = theme::palette(ui.ctx());
    let (icon, label, icon_color, share) = match state {
        Face::Idle => (Some(icons::GIT_BRANCH), "Check out".to_owned(), palette.text, None),
        Face::Running { done, total } => {
            let share = if total == 0 { 0.0 } else { done as f32 / total as f32 };
            (None, format!("Checking out… {done}/{total}"), palette.text, Some(share))
        }
        Face::Failed => (Some(icons::WARNING), "Checkout failed".to_owned(), palette.error, None),
    };
    let label = label.as_str();
    let is_icon_only = compact && icon.is_some();
    let galley = ui.painter().layout_no_wrap(
        if is_icon_only { String::new() } else { label.to_owned() },
        egui::FontId::proportional(style::BODY_SIZE),
        palette.text,
    );
    let icon_width = match icon {
        Some(_) if is_icon_only => icons::SIZE,
        Some(_) => icons::SIZE + 6.0,
        None => 0.0,
    };
    let width = style::SPACE_M
        + icon_width
        + galley.size().x
        + style::SPACE_S
        + icons::SIZE_SMALL
        + style::SPACE_M;
    let (rect, response) =
        ui.allocate_exact_size(vec2(width, style::CONTROL_HEIGHT), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    let response = if is_icon_only { response.on_hover_text(label) } else { response };
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let fill = row::state_fill(ui, &response, palette.surface);
    ui.painter().rect(
        rect,
        style::RADIUS_CONTROL,
        fill,
        Stroke::new(1.0, palette.border_strong),
        StrokeKind::Inside,
    );
    let mut x = rect.left() + style::SPACE_M;
    if let Some(icon) = icon {
        ui.painter().text(
            pos2(x + icons::SIZE / 2.0, rect.center().y),
            egui::Align2::CENTER_CENTER,
            icon,
            icons::rest_font(&palette, icons::SIZE),
            icon_color,
        );
        x += icon_width;
    }
    ui.painter().galley(pos2(x, rect.center().y - galley.size().y / 2.0), galley, palette.text);
    let caret = if is_open { icons::CARET_UP } else { icons::CARET_DOWN };
    ui.painter().text(
        pos2(rect.right() - style::SPACE_M - icons::SIZE_SMALL / 2.0, rect.center().y),
        egui::Align2::CENTER_CENTER,
        caret,
        icons::rest_font(&palette, icons::SIZE_SMALL),
        palette.text_secondary,
    );
    if let Some(share) = share {
        let track = Rect::from_min_max(
            pos2(rect.left() + 1.0, rect.bottom() - BAR_HEIGHT - 1.0),
            pos2(rect.right() - 1.0, rect.bottom() - 1.0),
        );
        ui.painter().rect_filled(track, 1.0, palette.border);
        let shown = motion::glide(ui.ctx(), response.id.with("share"), share, motion::MEDIUM);
        let filled = Rect::from_min_size(track.min, vec2(track.width() * shown, BAR_HEIGHT));
        ui.painter().rect_filled(filled, 1.0, palette.accent);
    }
    focus::ring(ui, &response, rect);
    response
}

/// The chip after the branches: "Checked out", or in the warning colors "Checked out · 2 commits
/// behind" or, for any other blocked update ([`ChipState::NotUpdated`]), "Checked out · Not
/// updated" with the reason in its tooltip; the path in its tooltip.
/// Nothing without a checkout. Once the pull request is merged or closed (`is_finished`), a
/// worktree the app made offers its removal beside it when it did not go by itself
/// ([`cv_services::checkouts::finished`]); the tooltip says why.
pub(crate) fn chip(ui: &mut Ui, key: &PullRequestKey, services: &Services, is_finished: bool) {
    let Some(record) = services.checkouts.record(key) else {
        return;
    };
    if let Some(reason) = offered_removal(record, key, services, is_finished)
        && buttons::text_link(ui, REMOVE_LINK, reason).clicked()
    {
        mailbox::post(ui.ctx(), egui::Id::unique(REMOVAL_ID), key.clone());
    }
    let palette = theme::palette(ui.ctx());
    let path = record.path.display().to_string();
    let (text, fill, color, tooltip) = match chip_state(services.checkouts.status(key)) {
        ChipState::Current => {
            ("Checked out".to_owned(), palette.surface_subtle, palette.success, path)
        }
        ChipState::Behind(behind) => (
            format!("Checked out · {} behind", counted(behind, "commit", "commits")),
            palette.warning_surface,
            palette.warning,
            path,
        ),
        ChipState::NotUpdated(why) => (
            NOT_UPDATED.to_owned(),
            palette.warning_surface,
            palette.warning,
            format!("{path}\nNot updated: {why}"),
        ),
    };
    let response = cv_widgets::badges::pill(ui, &text, fill, color);
    response.on_hover_text(tooltip);
}

const NOT_UPDATED: &str = "Checked out · Not updated";

/// What the chip says about the last update. The menu offers "Update checkout" exactly when the
/// chip is not plain ([`update_entry`]).
#[derive(Debug, PartialEq, Eq)]
enum ChipState {
    /// No blocked update, or local commits on a branch that holds the head already.
    Current,
    /// A blocked update and the commits the checkout lacks.
    Behind(usize),
    /// A blocked update with nothing behind that still has work to do (changed files or a
    /// refusal after a force-push back) or whose distance could not be told (git failed before
    /// it could, or the branch is gone), and why it was blocked.
    NotUpdated(String),
}

fn chip_state(status: Option<&Status>) -> ChipState {
    let Some(Status { blocked: Some(blocked), behind, .. }) = status else {
        return ChipState::Current;
    };
    match behind {
        Some(0) if matches!(blocked, Blocked::LocalCommits(_)) => ChipState::Current,
        Some(behind) if *behind > 0 => ChipState::Behind(*behind),
        _ => ChipState::NotUpdated(reason(blocked)),
    }
}

/// The second line of the menu's "Update checkout", which the menu offers exactly when the chip
/// is not plain: "2 behind · {reason}" for a known distance, the reason alone otherwise.
pub(super) fn update_entry(status: Option<&Status>) -> Option<String> {
    match chip_state(status) {
        ChipState::Current => None,
        ChipState::Behind(behind) => {
            let blocked = status?.blocked.as_ref()?;
            Some(format!("{behind} behind · {}", reason(blocked)))
        }
        ChipState::NotUpdated(why) => Some(why),
    }
}

/// The chip's width (and its removal link's), reserved before the branches take the line's room.
pub(crate) fn chip_width(
    ui: &Ui,
    key: &PullRequestKey,
    services: &Services,
    is_finished: bool,
) -> f32 {
    let Some(record) = services.checkouts.record(key) else {
        return 0.0;
    };
    let width =
        |text: &str, size: f32| elide::text_width(ui, text, &egui::FontId::proportional(size));
    let link = if offered_removal(record, key, services, is_finished).is_some() {
        width(REMOVE_LINK, style::BODY_SIZE) + style::SPACE_S
    } else {
        0.0
    };
    let text = width("Checked out · 99 commits behind", style::SMALL_SIZE)
        .max(width(NOT_UPDATED, style::SMALL_SIZE));
    text + style::SPACE_M * 2.0 + link
}

/// The removal link's tooltip, when the page offers the removal.
fn offered_removal<'a>(
    record: &CheckoutRecord,
    key: &PullRequestKey,
    services: &'a Services,
    is_finished: bool,
) -> Option<&'a str> {
    if !is_finished || !is_removable(record) {
        return None;
    }
    let offer = services.checkouts.offer(key)?;
    Some(offer.kept.as_deref().unwrap_or("The pull request is done; its worktree can go"))
}

#[cfg(test)]
mod tests {
    use review_git::checkout::Blocked;

    use super::{ChipState, Status, chip_state, update_entry};

    /// Regression: a failed update left `behind` at 0 and the chip said a clean "Checked out"
    /// on a stale checkout. A blocked update whose distance is unknown says "Not updated" with
    /// git's reason; a known distance says how far behind.
    #[test]
    fn the_chip_names_a_blocked_update_also_when_its_distance_is_unknown() {
        let blocked = |behind| Status {
            behind,
            blocked: Some(Blocked::Refused("cannot lock ref".into())),
            is_updating: false,
        };
        assert_eq!(chip_state(None), ChipState::Current);
        assert_eq!(chip_state(Some(&Status::default())), ChipState::Current);
        assert_eq!(
            chip_state(Some(&blocked(Some(0)))),
            ChipState::NotUpdated("git refused: cannot lock ref".into())
        );
        assert_eq!(chip_state(Some(&blocked(Some(2)))), ChipState::Behind(2));
        assert_eq!(
            chip_state(Some(&blocked(None))),
            ChipState::NotUpdated("git refused: cannot lock ref".into())
        );
        // A branch that is gone has no distance either: the chip says so instead of a clean
        // "Checked out", and "Update checkout" stays offered for once the branch is back.
        let gone = Status { behind: None, blocked: Some(Blocked::NoBranch), is_updating: false };
        assert_eq!(chip_state(Some(&gone)), ChipState::NotUpdated("the branch is gone".into()));
    }

    /// Regression: a blocked update with nothing behind showed a plain "Checked out" chip while
    /// the menu offered "Update checkout". Nothing behind is current only when the branch holds
    /// the head already (local commits on top of it); changed files or a refusal after a
    /// force-push back still have work to do, so the chip says "Not updated".
    #[test]
    fn nothing_behind_is_current_only_when_the_branch_holds_the_head() {
        let at_zero =
            |blocked| Status { behind: Some(0), blocked: Some(blocked), is_updating: false };
        let local = at_zero(Blocked::LocalCommits(vec!["abc1234  Notes".into()]));
        assert_eq!(chip_state(Some(&local)), ChipState::Current);
        assert_eq!(update_entry(Some(&local)), None, "the menu agrees: nothing to update");
        let changed = at_zero(Blocked::Changed(vec!["a.rs".into()]));
        assert_eq!(
            chip_state(Some(&changed)),
            ChipState::NotUpdated("1 changed file in the checkout".into())
        );
        assert_eq!(update_entry(Some(&changed)).as_deref(), Some("1 changed file in the checkout"));
        let unknown = Status { behind: None, ..local };
        assert_eq!(
            chip_state(Some(&unknown)),
            ChipState::NotUpdated("1 local commit not in the pull request".into())
        );
        assert!(update_entry(Some(&unknown)).is_some(), "an unknown distance keeps the entry");
    }

    /// The menu offers "Update checkout" whenever an update is blocked and the chip is not plain;
    /// its second line puts a known distance before the reason and gives the reason alone for an
    /// unknown one or nothing behind.
    #[test]
    fn the_menu_offers_the_update_whenever_it_is_blocked() {
        let refused = |behind| Status {
            behind,
            blocked: Some(Blocked::Refused("cannot lock ref".into())),
            is_updating: false,
        };
        assert_eq!(update_entry(None), None);
        assert_eq!(update_entry(Some(&Status::default())), None, "nothing blocked, no entry");
        let entry = |status: &Status| update_entry(Some(status));
        assert_eq!(entry(&refused(None)).as_deref(), Some("git refused: cannot lock ref"));
        assert_eq!(entry(&refused(Some(0))).as_deref(), Some("git refused: cannot lock ref"));
        assert_eq!(
            entry(&refused(Some(2))).as_deref(),
            Some("2 behind · git refused: cannot lock ref")
        );
        let gone = Status { behind: None, blocked: Some(Blocked::NoBranch), is_updating: false };
        assert_eq!(entry(&gone).as_deref(), Some("the branch is gone"));
    }
}
