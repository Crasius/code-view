//! The prompt the conversation started with, in place of the transcript (the chip menu's "Show
//! this conversation's prompt"): its mode, its instructions and how long ago it went out, a line
//! when the conversation now runs in another mode, the stored text to read, select and copy, and
//! the way back. It is what Code View sent at the start ([`review_store::StartedPrompt`]), never
//! what the CLI adds on its own: one line says what the view cannot show, by agent and mode.
//! Before the first question, and in a conversation of a version that kept no prompt, it says so
//! and offers the way on. Everything shown is in the chat in memory already.

use cv_base::theme::{self, icons, style};
use cv_runtime::intents::{self, SettingsSection};
use cv_widgets::states::{self, Action as StateAction};
use cv_widgets::{buttons, time_text};
use egui::{RichText, Ui};
use review_agent::{AccessMode, AgentKind};
use review_store::{Chat, InstructionsKind};

use super::Room;
use crate::chip::EDIT_INSTRUCTIONS;
use crate::{Action, Assistant, transcript};

/// The view's title.
const TITLE: &str = "The prompt this conversation started with";
/// The view's name in the accessibility tree.
const LABEL: &str = "Conversation prompt";
const COPY: &str = "Copy prompt";
const BACK: &str = "Back to the conversation";
const NEW_CONVERSATION: &str = "New conversation";
/// A conversation with turns but no stored prompt.
const BEFORE: &str = "This conversation started before Code View kept prompts.";
/// A conversation before its first question.
const NOT_YET: &str = "The prompt is built when the first question is sent.";
const CLAUDE_AUTO: &str = concat!(
    "Claude Code adds its own system prompt and your own CLAUDE.md and skills; ",
    "Code View cannot show those."
);
const CLAUDE_READ_ONLY: &str = "Claude Code adds its own system prompt; Code View cannot show it.";
const CODEX: &str =
    "Codex adds its own system prompt and your own AGENTS.md; Code View cannot show those.";

/// What the view shows for a conversation.
#[derive(Debug, PartialEq, Eq)]
enum PromptLines<'a> {
    Started {
        /// "Read only · Default instructions · started 5 min ago".
        facts: String,
        /// The mode the conversation runs in now, when it is not the one it started in.
        switched: Option<String>,
        /// What the CLI adds that the view cannot show.
        unseen: &'static str,
        /// The prompt as stored, a cut one with its marker.
        text: &'a str,
    },
    /// Turns, but no stored prompt.
    Before,
    /// No question yet.
    NotYet,
}

/// The texts the view shows for `chat` at `now_ms` (Unix milliseconds).
fn lines(chat: &Chat, now_ms: u64) -> PromptLines<'_> {
    let Some(started) = &chat.started_with else {
        return if chat.turns.is_empty() { PromptLines::NotYet } else { PromptLines::Before };
    };
    let instructions = match started.kind {
        InstructionsKind::Default => "Default instructions",
        InstructionsKind::Edited => "Edited instructions",
        InstructionsKind::Empty => "No instructions",
    };
    let facts = format!(
        "{} · {instructions} · started {}",
        started.access.label(),
        age(started.at_ms, now_ms)
    );
    let switched = chat.access_seen.filter(|seen| *seen != started.access).map(|mode| {
        format!(
            "This conversation now runs in {}. The agent was told so with the first question \
             after the switch.",
            mode.label()
        )
    });
    PromptLines::Started {
        facts,
        switched,
        unseen: unseen(chat.agent, started.access),
        text: &started.text,
    }
}

/// How long before `now_ms` the prompt went out at `at_ms`, in the words the other views use for
/// a moment ([`time_text::relative`]: "just now", "5 min ago", a date past a month). `relative`
/// reads the clock itself, so the moment is placed that long before the clock's now.
fn age(at_ms: u64, now_ms: u64) -> String {
    let elapsed = now_ms.saturating_sub(at_ms);
    let seconds = transcript::now_ms().saturating_sub(elapsed) / 1000;
    time_text::relative(time_text::from_unix(i64::try_from(seconds).unwrap_or(i64::MAX)))
}

/// What the agent's CLI adds to the prompt, which Code View never sees.
fn unseen(agent: AgentKind, access: AccessMode) -> &'static str {
    match (agent, access) {
        (AgentKind::Claude, AccessMode::Auto) => CLAUDE_AUTO,
        (AgentKind::Claude, AccessMode::ReadOnly) => CLAUDE_READ_ONLY,
        (AgentKind::Codex, _) => CODEX,
    }
}

/// The view, `height` tall in the transcript's place; a group named "Conversation prompt".
pub(super) fn show(ui: &mut Ui, assistant: &Assistant, room: Room, height: f32) -> Option<Action> {
    let size = egui::vec2(ui.available_width(), height);
    let shown = ui.allocate_ui_with_layout(size, egui::Layout::top_down(egui::Align::Min), |ui| {
        ui.set_min_size(size);
        ui.label(RichText::new(TITLE).font(theme::fonts::semibold_font(style::SECTION_SIZE)));
        match lines(&assistant.chat, transcript::now_ms()) {
            PromptLines::Started { facts, switched, unseen, text } => {
                let notes = [Some(facts.as_str()), switched.as_deref(), Some(unseen)];
                // The panel's text takes the mouse wheel always, the card's once armed, as the
                // transcript does.
                let takes_wheel = room == Room::Panel || assistant.wheel.is_armed();
                started(ui, notes.into_iter().flatten(), text, room, takes_wheel)
            }
            PromptLines::Before => before(ui),
            PromptLines::NotYet => not_yet(ui),
        }
    });
    ui.interact(
        shown.response.rect,
        ui.scope_id().with(("assistant_prompt", room)),
        egui::Sense::hover(),
    )
    .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Group, true, LABEL));
    shown.inner
}

/// The notes under the title, Copy and Back, and the text in the rest of the height.
fn started<'a>(
    ui: &mut Ui,
    notes: impl Iterator<Item = &'a str>,
    text: &str,
    room: Room,
    takes_wheel: bool,
) -> Option<Action> {
    let palette = theme::palette(ui.ctx());
    ui.add_space(style::SPACE_XS);
    for note in notes {
        ui.add(egui::Label::new(RichText::new(note).color(palette.text_secondary)).wrap());
    }
    ui.add_space(style::SPACE_M);
    let mut action = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = style::SPACE_S;
        if buttons::secondary_icon(ui, icons::COPY, COPY).clicked() {
            ui.ctx().copy_text(text.to_owned());
        }
        if buttons::secondary_icon(ui, icons::ARROW_LEFT, BACK).clicked() {
            action = Some(Action::ShowPrompt(false));
        }
    });
    ui.add_space(style::SPACE_M);
    let frame = egui::Frame::new()
        .fill(palette.surface_subtle)
        .corner_radius(style::RADIUS_CARD)
        .inner_margin(egui::Margin::same(12));
    frame.show(ui, |ui| {
        let source =
            egui::scroll_area::ScrollSource { mouse_wheel: takes_wheel, ..Default::default() };
        egui::ScrollArea::vertical()
            .scroll_source(source)
            .id_salt(("assistant_prompt_text", room))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let shown = RichText::new(text)
                    .font(theme::fonts::code_font(style::BODY_SIZE))
                    .color(palette.text);
                ui.add(egui::Label::new(shown).selectable(true).wrap());
            });
    });
    action
}

/// A conversation of a version that kept no prompt: a new one keeps it.
fn before(ui: &mut Ui) -> Option<Action> {
    let actions = [
        StateAction::primary(icons::PLUS, NEW_CONVERSATION),
        StateAction::secondary(icons::ARROW_LEFT, BACK),
    ];
    match states::message_with_actions(ui, icons::FILE_TEXT, BEFORE, "", &actions)? {
        0 => Some(Action::NewConversation),
        _ => Some(Action::ShowPrompt(false)),
    }
}

/// Before the first question: the instructions it will carry are edited in Settings.
fn not_yet(ui: &mut Ui) -> Option<Action> {
    let actions = [
        StateAction::secondary(icons::GEAR, EDIT_INSTRUCTIONS),
        StateAction::secondary(icons::ARROW_LEFT, BACK),
    ];
    match states::message_with_actions(ui, icons::FILE_TEXT, NOT_YET, "", &actions)? {
        0 => {
            intents::request_settings_section(ui.ctx(), SettingsSection::Assistant);
            None
        }
        _ => Some(Action::ShowPrompt(false)),
    }
}

#[cfg(test)]
mod tests {
    use review_agent::{AccessMode, AgentKind};
    use review_store::{Chat, ChatTurn, InstructionsKind, StartedPrompt};

    use super::{BEFORE, CLAUDE_AUTO, CLAUDE_READ_ONLY, CODEX, NOT_YET, PromptLines, lines};

    const NOW_MS: u64 = 1_800_000_000_000;

    fn chat(agent: AgentKind, access: AccessMode, kind: InstructionsKind, ago_ms: u64) -> Chat {
        let started = StartedPrompt::new("Brief.", "Help.", access, kind, NOW_MS - ago_ms);
        Chat {
            agent,
            turns: vec![ChatTurn::default()],
            started_with: Some(started),
            ..Chat::default()
        }
    }

    fn started(chat: &Chat) -> (String, Option<String>, &'static str, &str) {
        match lines(chat, NOW_MS) {
            PromptLines::Started { facts, switched, unseen, text } => {
                (facts, switched, unseen, text)
            }
            other => panic!("a started prompt, not {other:?}"),
        }
    }

    #[test]
    fn the_facts_name_the_mode_the_instructions_and_the_age() {
        let cases = [
            (
                AccessMode::ReadOnly,
                InstructionsKind::Default,
                30_000,
                "Read only · Default instructions · started just now",
            ),
            (
                AccessMode::Auto,
                InstructionsKind::Edited,
                5 * 60_000,
                "Auto · Edited instructions · started 5 min ago",
            ),
            (
                AccessMode::ReadOnly,
                InstructionsKind::Empty,
                3 * 3_600_000,
                "Read only · No instructions · started 3 h ago",
            ),
        ];
        for (access, kind, ago_ms, expected) in cases {
            let chat = chat(AgentKind::Claude, access, kind, ago_ms);
            let (facts, _, _, text) = started(&chat);
            assert_eq!(facts, expected);
            assert_eq!(text, "Brief.");
        }
    }

    #[test]
    fn a_switched_mode_gets_its_own_line() {
        let mut switched =
            chat(AgentKind::Claude, AccessMode::ReadOnly, InstructionsKind::Default, 0);
        switched.access_seen = Some(AccessMode::Auto);
        let expected = "This conversation now runs in Auto. The agent was told so with the first \
                        question after the switch.";
        assert_eq!(started(&switched).1.as_deref(), Some(expected));
        assert!(started(&switched).0.starts_with("Read only · "), "the mode it started in");

        switched.access_seen = Some(AccessMode::ReadOnly);
        assert_eq!(started(&switched).1, None, "the same mode");
        switched.access_seen = None;
        assert_eq!(started(&switched).1, None, "never told");
    }

    #[test]
    fn the_unseen_part_depends_on_agent_and_mode() {
        let kind = InstructionsKind::Default;
        let unseen = |agent, access| started(&chat(agent, access, kind, 0)).2;
        assert_eq!(unseen(AgentKind::Claude, AccessMode::Auto), CLAUDE_AUTO);
        assert_eq!(unseen(AgentKind::Claude, AccessMode::ReadOnly), CLAUDE_READ_ONLY);
        assert_eq!(unseen(AgentKind::Codex, AccessMode::Auto), CODEX);
        assert_eq!(unseen(AgentKind::Codex, AccessMode::ReadOnly), CODEX);
        assert_eq!(
            CLAUDE_AUTO,
            "Claude Code adds its own system prompt and your own CLAUDE.md and skills; Code View \
             cannot show those."
        );
        assert_eq!(
            CODEX,
            "Codex adds its own system prompt and your own AGENTS.md; Code View cannot show those."
        );
    }

    #[test]
    fn without_a_stored_prompt_the_view_says_why() {
        let mut old = Chat { turns: vec![ChatTurn::default()], ..Chat::default() };
        assert_eq!(lines(&old, NOW_MS), PromptLines::Before);
        old.turns.clear();
        assert_eq!(lines(&old, NOW_MS), PromptLines::NotYet);
        assert_eq!(BEFORE, "This conversation started before Code View kept prompts.");
        assert_eq!(NOT_YET, "The prompt is built when the first question is sent.");
    }
}
