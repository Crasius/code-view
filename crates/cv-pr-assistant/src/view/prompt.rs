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
use cv_widgets::{buttons, copy_chip, time_text};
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
/// "Copy prompt" for a moment after a click, as "Copy log" confirms its copy.
const COPIED: &str = "Copied";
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
    /// A session ran, but no prompt is stored: a conversation of an earlier version.
    Before,
    /// No session yet: no question, or the first one still waits or failed before its session
    /// started. The next question starts a fresh session, which stores its prompt.
    NotYet,
}

/// The texts the view shows for `chat` running in `runs_in` (the running session's mode, else the
/// one the agent was last told) at `now_ms` (Unix milliseconds).
fn lines(chat: &Chat, runs_in: Option<AccessMode>, now_ms: u64) -> PromptLines<'_> {
    let Some(started) = &chat.started_with else {
        return if chat.session_id.is_none() { PromptLines::NotYet } else { PromptLines::Before };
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
    let switched = runs_in.filter(|mode| *mode != started.access).map(|mode| {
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
/// a moment ([`time_text::relative_to`]: "just now", "5 min ago", a date past a month). It reads
/// no clock: `now_ms` is the caller's.
fn age(at_ms: u64, now_ms: u64) -> String {
    let moment = |ms: u64| time_text::from_unix(i64::try_from(ms / 1000).unwrap_or(i64::MAX));
    time_text::relative_to(moment(at_ms), moment(now_ms))
}

/// What the agent's CLI adds to the prompt, which Code View never sees.
fn unseen(agent: AgentKind, access: AccessMode) -> &'static str {
    match (agent, access) {
        (AgentKind::Claude, AccessMode::Auto) => CLAUDE_AUTO,
        (AgentKind::Claude, AccessMode::ReadOnly) => CLAUDE_READ_ONLY,
        (AgentKind::Codex, _) => CODEX,
    }
}

/// The view in the transcript's place and sized as the transcript is (`height` tall in the card,
/// at most `height` in the panel), so the composer below stays where it is: one scroll area, since
/// title, notes and buttons alone can pass a short card's height. A group named "Conversation
/// prompt".
pub(super) fn show(ui: &mut Ui, assistant: &Assistant, room: Room, height: f32) -> Option<Action> {
    // The panel's view takes the mouse wheel always, the card's once armed, as the transcript.
    let takes_wheel = room == Room::Panel || assistant.wheel.is_armed();
    let source = egui::scroll_area::ScrollSource { mouse_wheel: takes_wheel, ..Default::default() };
    let mut action = None;
    let output = egui::ScrollArea::vertical()
        .scroll_source(source)
        .id_salt(("assistant_prompt", room))
        .max_height(height)
        .min_scrolled_height(if room == Room::Card { height } else { height.min(160.0) })
        .auto_shrink([false, room == Room::Panel])
        .show(ui, |ui| {
            ui.label(RichText::new(TITLE).font(theme::fonts::semibold_font(style::SECTION_SIZE)));
            let runs_in = assistant.session_access.or(assistant.chat.access_seen);
            action = match lines(&assistant.chat, runs_in, transcript::now_ms()) {
                PromptLines::Started { facts, switched, unseen, text } => {
                    let notes = [Some(facts.as_str()), switched.as_deref(), Some(unseen)];
                    started(ui, notes.into_iter().flatten(), text, room)
                }
                PromptLines::Before => before(ui),
                PromptLines::NotYet => not_yet(ui),
            };
        });
    ui.interact(
        output.inner_rect,
        ui.scope_id().with(("assistant_prompt", room)),
        egui::Sense::hover(),
    )
    .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Group, true, LABEL));
    action
}

/// The notes under the title, Copy and Back, and the text below them.
fn started<'a>(
    ui: &mut Ui,
    notes: impl Iterator<Item = &'a str>,
    text: &str,
    room: Room,
) -> Option<Action> {
    let palette = theme::palette(ui.ctx());
    ui.add_space(style::SPACE_XS);
    for note in notes {
        ui.add(egui::Label::new(RichText::new(note).color(palette.text_secondary)).wrap());
    }
    ui.add_space(style::SPACE_M);
    let mut action = None;
    // Wrapped: in a narrow card column Back goes below Copy instead of past the edge.
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(style::SPACE_S, style::SPACE_S);
        let copy_id = ui.scope_id().with(("assistant_prompt_copy", room));
        let copy = if copy_chip::is_showing_copied(ui, copy_id) {
            buttons::secondary_icon(ui, icons::CHECK, COPIED)
        } else {
            buttons::secondary_icon(ui, icons::COPY, COPY)
        };
        if copy.clicked() {
            copy_chip::mark_copied(ui.ctx(), copy_id, text.to_owned());
        }
        if buttons::secondary_icon(ui, icons::ARROW_LEFT, BACK).clicked() {
            action = Some(Action::ShowPrompt(false));
        }
    });
    ui.add_space(style::SPACE_M);
    let frame = egui::Frame::new()
        .fill(palette.surface_subtle)
        .corner_radius(style::RADIUS_CARD)
        .inner_margin(egui::Margin::same(style::SPACE_M as i8));
    frame.show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        let shown =
            RichText::new(text).font(theme::fonts::code_font(style::BODY_SIZE)).color(palette.text);
        ui.add(egui::Label::new(shown).selectable(true).wrap());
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
        running_in(chat, None)
    }

    fn running_in(
        chat: &Chat,
        runs_in: Option<AccessMode>,
    ) -> (String, Option<String>, &'static str, &str) {
        match lines(chat, runs_in, NOW_MS) {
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
            (
                AccessMode::Auto,
                InstructionsKind::Default,
                40 * 86_400_000,
                "Auto · Default instructions · started 2026-12-06",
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
        let switched = chat(AgentKind::Claude, AccessMode::ReadOnly, InstructionsKind::Default, 0);
        let expected = "This conversation now runs in Auto. The agent was told so with the first \
                        question after the switch.";
        let (facts, line, ..) = running_in(&switched, Some(AccessMode::Auto));
        assert_eq!(line.as_deref(), Some(expected));
        assert!(facts.starts_with("Read only · "), "the mode it started in");

        assert_eq!(running_in(&switched, Some(AccessMode::ReadOnly)).1, None, "the same mode");
        assert_eq!(running_in(&switched, None).1, None, "no session and never told");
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
        let old = Chat {
            turns: vec![ChatTurn::default()],
            session_id: Some("s-1".into()),
            ..Chat::default()
        };
        assert_eq!(lines(&old, None, NOW_MS), PromptLines::Before);
        assert_eq!(lines(&Chat::default(), None, NOW_MS), PromptLines::NotYet, "no question");
        // The first question waits for its checkout or failed before a session started: the next
        // question starts the session that stores the prompt.
        let waiting = Chat { turns: vec![ChatTurn::default()], ..Chat::default() };
        assert_eq!(lines(&waiting, None, NOW_MS), PromptLines::NotYet, "no session yet");
        assert_eq!(BEFORE, "This conversation started before Code View kept prompts.");
        assert_eq!(NOT_YET, "The prompt is built when the first question is sent.");
    }
}
