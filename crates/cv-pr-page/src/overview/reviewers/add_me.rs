//! "Add me as reviewer" in the reviewers card ("Assign me" where the reviewers are assignees,
//! [`self_review::people`]): whether it is offered, its state this frame, and its controls, with
//! the way to a token where the connection has none. The card places them in its last row and
//! starts the add.

use egui::Ui;
use review_core::PullRequestDetail;

use cv_base::theme::{self, icons};
use cv_pr_session::actions::{ActionRunner, Ticket};
use cv_pr_session::lifecycle::self_review_id;
use cv_pr_session::session::PullRequestSession;
use cv_services::Services;
use cv_services::self_review::{self, Identities, Me, Standing};
use cv_widgets::buttons;

#[cfg(test)]
mod user_retry_check;

/// The card's way to a token where "Add me as reviewer" is off without one.
const ADD_TOKEN: &str = "Add a token";

/// "Add me as reviewer" as the card shows it this frame.
pub(super) struct AddMe {
    /// The signed-in user's name as their row will show it, once known.
    pub(super) name: String,
    pub(super) can_click: bool,
    is_running: bool,
    /// Why the last request was refused; the button then offers to try again.
    pub(super) failure: Option<String>,
}

/// "Add me as reviewer" is offered while the signed-in user is neither the author nor a reviewer.
/// Off with its reason and the way to a token where the connection has none; its icon turns while
/// the request runs; a refused request keeps it, with the reason right under its row and a click
/// to try again. Once added, the refreshed list shows the user.
pub(super) fn offer(
    ui: &Ui,
    session: &PullRequestSession,
    detail: &PullRequestDetail,
    services: &mut Services,
    actions: &ActionRunner,
) -> Option<AddMe> {
    let connection_id = &session.key.connection_id;
    // Asked every frame: a read that failed without a denial is read again after its wait.
    if session.has_token {
        services.identities.ask(connection_id);
        Identities::start_asked(services);
    }
    let identities = &services.identities;
    let ticket = ui.ctx().data(|data| data.get_temp::<Ticket>(self_review_id(session)));
    let is_running = ticket.is_some_and(|ticket| actions.is_running(ticket));
    let has_added = ticket.and_then(|ticket| actions.outcome(ticket)) == Some(true);
    let failure = ticket.and_then(|ticket| actions.failure(ticket)).map(str::to_owned);
    let is_me_loading = matches!(identities.state(connection_id), Some(Me::Asked | Me::Loading));
    let me = identities.known(connection_id);
    let is_offered = match self_review::standing(&detail.summary, me.as_ref()) {
        _ if is_running => true,
        Standing::Author | Standing::Reviewer(_) => false,
        // Added; the refreshed pull request lists the user in a moment.
        Standing::Outside => !has_added,
        // Without a token nobody is asked: the disabled button says why.
        Standing::Unknown => !session.has_token || !is_me_loading,
    };
    let can_click = session.has_token && !actions.is_busy();
    // Before the platform said who the user is, the skeleton's name bar takes a typical width.
    let label = self_review::people(session.kind).add_me;
    let name = me.map_or_else(|| label.to_owned(), |me| me.display_name);
    is_offered.then_some(AddMe { name, can_click, is_running, failure })
}

/// Without a token: the button, off, and the way to a token right beside it (the header's votes
/// offer it too), or under it where the column is too narrow for both. In one row regardless, a
/// wide font made the row wider than the card and the card wider than the side column. Returns
/// whether the button was clicked.
pub(super) fn without_token(ui: &mut Ui, session: &PullRequestSession, add_me: &AddMe) -> bool {
    let both = buttons::icon_button_width(ui, self_review::people(session.kind).add_me)
        + ui.spacing().item_spacing.x
        + buttons::subtle_width(ui, ADD_TOKEN);
    if both <= ui.available_width() {
        return ui
            .horizontal(|ui| {
                let clicked = button(ui, session, add_me);
                token_button(ui, session);
                clicked
            })
            .inner;
    }
    let clicked = button(ui, session, add_me);
    ui.add_space(theme::style::SPACE_XS);
    token_button(ui, session);
    clicked
}

/// The way to a token for the connection, where it has none.
fn token_button(ui: &mut Ui, session: &PullRequestSession) {
    if buttons::subtle(ui, icons::KEY, ADD_TOKEN).clicked() {
        cv_runtime::intents::request_fix(ui.ctx(), &session.key.connection_id);
    }
}

/// "Add me as reviewer", off with its reason without a token. Returns whether it was clicked.
pub(super) fn button(ui: &mut Ui, session: &PullRequestSession, add_me: &AddMe) -> bool {
    let words = self_review::people(session.kind);
    let is_failed = add_me.failure.is_some();
    let icon = if is_failed { icons::ARROW_CLOCKWISE } else { icons::USER_PLUS };
    let tooltip = if is_failed { "Click to try again." } else { words.add_me_tooltip };
    let reason = if session.has_token {
        "Another change to this pull request is still being saved."
    } else {
        words.no_token
    };
    let response = ui
        .add_enabled_ui(add_me.can_click || add_me.is_running, |ui| {
            buttons::secondary_busy(ui, icon, words.add_me, add_me.is_running)
        })
        .inner;
    response.on_hover_text(tooltip).on_disabled_hover_text(reason).clicked()
}
