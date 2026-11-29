//! The parts above the conversation: the menu of the title line's chip, a blocking state with its
//! fix ([`super::blocks`]), the line about a conversation that started anew and the note about new
//! commits. A block that can send the question to the other agent offers it only once that agent
//! is installed.

use cv_base::theme::{icons, style};
use cv_pr_session::session::PullRequestSession;
use cv_services::Services;
use cv_services::agents::Detection;
use cv_widgets::states::{self, Action as StateAction};
use egui::{Response, Ui};
use review_agent::AgentKind;

use super::blocks;
use crate::{Action, Assistant, Block, chip, transcript};

/// The menu of the chip in the title line, a blocking state, the line about a conversation that
/// started anew and the note about new commits.
pub(super) fn head(
    ui: &mut Ui,
    assistant: &mut Assistant,
    session: &PullRequestSession,
    services: &mut Services,
    chip: &Response,
) -> Option<Action> {
    let mut action = chip::conversation_menu(chip, assistant, services);
    if let Some(block) = assistant.block.clone() {
        let seen = blocks::Seen {
            other: other_agent(&block, assistant.chat.agent, services),
            now: transcript::now_ms() / 1000,
        };
        action = action.or(blocks::block_state(ui, &block, &seen));
        ui.add_space(style::SPACE_S);
    }
    if assistant.resume.earlier().is_some() {
        action = action.or(blocks::restarted(ui, assistant.chat.agent));
        ui.add_space(style::SPACE_S);
    }
    if assistant.has_new_commits(session) {
        let actions = [StateAction::primary(icons::ARROW_CLOCKWISE, "Update the agent")];
        let note = "New commits since this conversation started";
        if states::warning_with_actions(ui, note, &actions).is_some() {
            action = Some(Action::UpdateAgent);
        }
        ui.add_space(style::SPACE_S);
    }
    action
}

/// The installed agent other than `current`, which a usage limit and the blocks about the
/// checkout's configuration offer; the other blocks do not ask.
fn other_agent(block: &Block, current: AgentKind, services: &mut Services) -> Option<AgentKind> {
    let offers_other = matches!(
        block,
        Block::Limit { .. } | Block::CheckoutConfig { .. } | Block::ConfigNotReported { .. }
    );
    if !offers_other {
        return None;
    }
    let other = AgentKind::ALL.into_iter().find(|kind| *kind != current)?;
    let detection = services.agents.detection(other, &services.background);
    matches!(detection, Detection::Installed(_)).then_some(other)
}
