//! The agent's open requests as cards under the running turn, oldest first: what it asks for
//! (the whole command, the file change with its lines, its questions with their options) and
//! the answers its CLI takes. A command or file change offers "Allow", "Allow for this
//! conversation" when the CLI has it, and "Deny" with the reviewer's words when the CLI takes
//! them; a request the CLI lets Code View only refuse offers "Decline". A question offers its
//! options, a typed answer, "Send answer" and "Skip".
//!
//! A card answers only by a click on its buttons, or by Enter or Space while a button has the
//! focus: no shortcut of its own, so typing in the composer never reaches it and Esc keeps its
//! meaning (Stop). What the reviewer typed or chose lives in egui's memory under the
//! conversation, by the request's id, and leaves with the card; a typed answer goes with the
//! options chosen on its question.

use std::collections::HashMap;

use cv_base::theme::{self, icons, style};
use cv_widgets::{buttons, glyph};
use egui::{Align, Context, Id, Label, Layout, RichText, ScrollArea, TextEdit, Ui};
use review_agent::{Ask, AskAnswer, AskKind, AskQuestion, Hunk};

use super::activity::detail;
use super::bubble;
use crate::Action;

/// The hint of the field that goes with a refusal.
pub(crate) const REASON_HINT: &str = "Tell the agent why (optional)";
/// The hint of a question's typed answer.
pub(crate) const ANSWER_HINT: &str = "Or type an answer";
/// What a skipped question tells the agent.
pub(crate) const SKIPPED: &str = "The reviewer skipped the question.";
/// The tallest a command or a raw request grows before it scrolls: our own bound.
const BLOCK_HEIGHT: f32 = 200.0;

/// A button of a card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Choice {
    Allow,
    AllowForSession,
    Deny,
    Decline,
    SendAnswer,
    Skip,
}

impl Choice {
    fn label(self) -> &'static str {
        match self {
            Self::Allow => "Allow",
            Self::AllowForSession => "Allow for this conversation",
            Self::Deny => "Deny",
            Self::Decline => "Decline",
            Self::SendAnswer => "Send answer",
            Self::Skip => "Skip",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::Allow => icons::CHECK,
            Self::AllowForSession => icons::CHECK_CIRCLE,
            Self::Deny | Self::Decline => icons::PROHIBIT,
            Self::SendAnswer => icons::PAPER_PLANE_RIGHT,
            Self::Skip => icons::SKIP_FORWARD,
        }
    }
}

/// The buttons `ask` offers, the primary one first.
fn choices(ask: &Ask) -> Vec<Choice> {
    if matches!(ask.kind, AskKind::Question { .. }) {
        return vec![Choice::SendAnswer, Choice::Skip];
    }
    if !ask.can_allow {
        return vec![Choice::Decline];
    }
    let mut offered = vec![Choice::Allow];
    if ask.can_allow_for_session {
        offered.push(Choice::AllowForSession);
    }
    offered.push(Choice::Deny);
    offered
}

/// Whether the card of `ask` has the field for the reviewer's words with a refusal.
fn has_reason(ask: &Ask) -> bool {
    ask.takes_reason && !matches!(ask.kind, AskKind::Question { .. })
}

/// What the reviewer typed and chose on one card.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Draft {
    reason: String,
    /// Per question, per option: whether it is chosen.
    picked: Vec<Vec<bool>>,
    /// Per question: the typed answer.
    typed: Vec<String>,
}

impl Draft {
    /// Gives every question of `questions` its options and its text.
    fn fit(&mut self, questions: &[AskQuestion]) {
        self.picked.resize(questions.len(), Vec::new());
        for (picked, question) in self.picked.iter_mut().zip(questions) {
            picked.resize(question.options.len(), false);
        }
        self.typed.resize(questions.len(), String::new());
    }
}

/// The answers of `draft` to `questions`, per question id: the chosen labels, then the typed text
/// when there is one; a question without either is left out.
fn answers(questions: &[AskQuestion], draft: &Draft) -> Vec<(String, Vec<String>)> {
    let no_picks = Vec::new();
    questions
        .iter()
        .enumerate()
        .filter_map(|(index, question)| {
            let picked = draft.picked.get(index).unwrap_or(&no_picks);
            let typed =
                draft.typed.get(index).map(|text| text.trim()).filter(|text| !text.is_empty());
            let labels: Vec<String> = (question.options.iter().zip(picked))
                .filter(|(_, is_picked)| **is_picked)
                .map(|(option, _)| option.label.clone())
                .chain(typed.map(str::to_owned))
                .collect();
            (!labels.is_empty()).then(|| (question.id.clone(), labels))
        })
        .collect()
}

/// The answer `choice` gives with `draft`; `None` for "Send answer" with nothing chosen or typed.
fn answer_of(choice: Choice, ask: &Ask, draft: &Draft) -> Option<AskAnswer> {
    match choice {
        Choice::Allow => Some(AskAnswer::Allow),
        Choice::AllowForSession => Some(AskAnswer::AllowForSession),
        Choice::Deny | Choice::Decline => Some(AskAnswer::Deny(draft.reason.trim().to_owned())),
        Choice::Skip => Some(AskAnswer::Deny(SKIPPED.to_owned())),
        Choice::SendAnswer => {
            let AskKind::Question { questions } = &ask.kind else {
                return None;
            };
            let answers = answers(questions, draft);
            (!answers.is_empty()).then_some(AskAnswer::Answers(answers))
        }
    }
}

type Drafts = HashMap<String, Draft>;

/// Draws one card per open request of `asks`, oldest first, with `agent` the CLI's name; returns
/// the reviewer's answer to one. The drafts live under `conversation`, the id of the
/// conversation the requests belong to, so drawing another tab's conversation keeps them; drafts
/// of requests that are gone are dropped.
pub(super) fn show(ui: &mut Ui, conversation: Id, asks: &[Ask], agent: &str) -> Option<Action> {
    let mut drafts = open_drafts(ui.ctx(), conversation, asks);
    let mut action = None;
    for ask in asks {
        let draft = drafts.entry(ask.id.clone()).or_default();
        ui.add_space(style::SPACE_S);
        if let Some(answer) = card(ui, conversation.with(ask.id.as_str()), ask, agent, draft) {
            drafts.remove(&ask.id);
            action = Some(Action::AnswerAsk(ask.id.clone(), answer));
        }
    }
    if !asks.is_empty() {
        ui.add_space(style::SPACE_S);
    }
    keep_drafts(ui.ctx(), conversation, drafts);
    action
}

/// The drafts kept under `conversation` of the requests still open in `asks`.
fn open_drafts(ctx: &Context, conversation: Id, asks: &[Ask]) -> Drafts {
    let mut drafts: Drafts = ctx.data(|data| data.get_temp(conversation)).unwrap_or_default();
    drafts.retain(|id, _| asks.iter().any(|ask| ask.id == *id));
    drafts
}

/// Keeps `drafts` under `conversation`, or nothing when there are none.
fn keep_drafts(ctx: &Context, conversation: Id, drafts: Drafts) {
    if drafts.is_empty() {
        ctx.data_mut(|data| data.remove::<Drafts>(conversation));
    } else {
        ctx.data_mut(|data| data.insert_temp(conversation, drafts));
    }
}

/// The card of `ask`, its widgets keyed by `key`: its title, what it asks for, the reason field,
/// the buttons.
fn card(ui: &mut Ui, key: Id, ask: &Ask, agent: &str, draft: &mut Draft) -> Option<AskAnswer> {
    let title = ask.title(agent);
    bubble(ui, &title, |ui| {
        let palette = theme::palette(ui.ctx());
        let icon = match ask.kind {
            AskKind::Question { .. } => icons::CHAT_CIRCLE_TEXT,
            _ => icons::SHIELD_CHECK,
        };
        let text = RichText::new(format!("{icon}  {title}")).strong().color(palette.text);
        let label = ui.add(Label::new(text).wrap());
        glyph::speak_as(&label, &title);
        ui.add_space(style::SPACE_S);
        body(ui, key, &ask.kind, draft);
        if has_reason(ask) {
            ui.add_space(style::SPACE_S);
            let field = TextEdit::singleline(&mut draft.reason)
                .id(key.with("reason"))
                .hint_text(REASON_HINT)
                .desired_width(f32::INFINITY);
            ui.add(field);
        }
        ui.add_space(style::SPACE_M);
        choice_buttons(ui, ask, draft)
    })
}

/// What `kind` asks for.
fn body(ui: &mut Ui, key: Id, kind: &AskKind, draft: &mut Draft) {
    match kind {
        AskKind::Command { line, purpose, reason, .. } => {
            code(ui, key.with("command"), line);
            for text in [purpose, reason] {
                if !text.trim().is_empty() {
                    detail::quiet(ui, text);
                }
            }
        }
        AskKind::File { path, hunks, .. } => {
            let (added, removed) = Hunk::counts(hunks);
            detail::quiet(ui, &detail::counts_heading(path, added, removed));
            detail::hunk_lines(ui, key.with("hunks"), hunks);
        }
        AskKind::Question { questions } => {
            draft.fit(questions);
            for (index, question) in questions.iter().enumerate() {
                if index > 0 {
                    ui.add_space(style::SPACE_M);
                }
                question_view(ui, key.with(index), question, draft, index);
            }
        }
        AskKind::Other { detail, .. } => code(ui, key.with("detail"), detail),
    }
}

/// One question: its header and text, its options, its typed answer.
fn question_view(ui: &mut Ui, key: Id, question: &AskQuestion, draft: &mut Draft, index: usize) {
    let palette = theme::palette(ui.ctx());
    if !question.header.trim().is_empty() {
        let header = RichText::new(&question.header).size(style::SMALL_SIZE).strong();
        ui.label(header.color(palette.text_secondary));
    }
    ui.add(Label::new(RichText::new(&question.text).color(palette.text)).wrap());
    ui.add_space(style::SPACE_XS);
    if let Some(picked) = draft.picked.get_mut(index) {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(style::SPACE_S, style::SPACE_S);
            for (option_index, option) in question.options.iter().enumerate() {
                let mut is_picked = picked.get(option_index).copied().unwrap_or(false);
                let response = if question.is_multi {
                    ui.checkbox(&mut is_picked, &option.label)
                } else {
                    ui.toggle_value(&mut is_picked, &option.label)
                };
                let response = if option.description.trim().is_empty() {
                    response
                } else {
                    response.on_hover_text(&option.description)
                };
                if response.changed() || response.clicked() {
                    pick(picked, option_index, is_picked, question.is_multi);
                }
            }
        });
    }
    if let Some(typed) = draft.typed.get_mut(index) {
        ui.add_space(style::SPACE_XS);
        let field = TextEdit::singleline(typed)
            .id(key.with("typed"))
            .hint_text(ANSWER_HINT)
            .desired_width(f32::INFINITY);
        ui.add(field);
    }
}

/// Sets option `index` of `picked` to `is_picked`; a question of one answer keeps only it.
fn pick(picked: &mut [bool], index: usize, is_picked: bool, is_multi: bool) {
    for (other, slot) in picked.iter_mut().enumerate() {
        if other == index {
            *slot = is_picked;
        } else if !is_multi && is_picked {
            *slot = false;
        }
    }
}

/// The buttons of `ask`, right-aligned with the primary one at the right; the answer one gave.
fn choice_buttons(ui: &mut Ui, ask: &Ask, draft: &Draft) -> Option<AskAnswer> {
    let layout = Layout::right_to_left(Align::Min).with_main_wrap(true);
    ui.with_layout(layout, |ui| {
        ui.spacing_mut().item_spacing = egui::vec2(style::SPACE_S, style::SPACE_S);
        let mut answered = None;
        for (index, choice) in choices(ask).into_iter().enumerate() {
            let answer = answer_of(choice, ask, draft);
            let is_enabled = choice != Choice::SendAnswer || answer.is_some();
            let clicked = ui
                .add_enabled_ui(is_enabled, |ui| {
                    if index == 0 {
                        buttons::primary_icon(ui, choice.icon(), choice.label())
                    } else {
                        buttons::secondary_icon(ui, choice.icon(), choice.label())
                    }
                })
                .inner
                .clicked();
            if clicked {
                answered = answer;
            }
        }
        answered
    })
    .inner
}

/// `text` in the code font on the conversation's surface (the card's own tint is the bubble's),
/// selectable, scrolling past [`BLOCK_HEIGHT`].
fn code(ui: &mut Ui, id: Id, text: &str) {
    let fill = theme::palette(ui.ctx()).surface;
    detail::code_frame(ui, fill, |ui| {
        ScrollArea::vertical()
            .id_salt(id)
            .max_height(BLOCK_HEIGHT)
            .auto_shrink([false, true])
            .show(ui, |ui| detail::code_text(ui, text));
    });
}

#[cfg(test)]
mod tests {
    use egui::{Context, Id};
    use review_agent::{Ask, AskAnswer, AskKind, AskOption, AskQuestion};

    use super::{
        Choice, Draft, Drafts, SKIPPED, answer_of, answers, choices, has_reason, keep_drafts,
        open_drafts, pick,
    };

    fn command() -> Ask {
        Ask {
            id: "r1".into(),
            step: None,
            tool: "Bash".into(),
            kind: AskKind::Command {
                line: "git push".into(),
                purpose: String::new(),
                reason: String::new(),
                is_input: false,
            },
            can_allow: true,
            can_allow_for_session: false,
            takes_reason: true,
        }
    }

    fn question(id: &str, labels: &[&str], is_multi: bool) -> AskQuestion {
        let options = labels
            .iter()
            .map(|label| AskOption { label: (*label).into(), description: String::new() })
            .collect();
        AskQuestion { id: id.into(), header: "Pick".into(), text: id.into(), options, is_multi }
    }

    #[test]
    fn each_request_offers_the_buttons_its_cli_takes() {
        use Choice::{Allow, AllowForSession, Decline, Deny, SendAnswer, Skip};
        assert_eq!(choices(&command()), [Allow, Deny]);
        let session = Ask { can_allow_for_session: true, ..command() };
        assert_eq!(choices(&session), [Allow, AllowForSession, Deny]);
        let refuse_only = Ask { can_allow: false, ..session };
        assert_eq!(choices(&refuse_only), [Decline]);
        let asked = Ask { kind: AskKind::Question { questions: Vec::new() }, ..command() };
        assert_eq!(choices(&asked), [SendAnswer, Skip]);

        assert!(has_reason(&command()));
        assert!(!has_reason(&Ask { takes_reason: false, ..command() }));
        assert!(!has_reason(&asked), "a question has its own text line");
    }

    #[test]
    fn a_refusal_carries_the_typed_words_and_a_skip_says_so() {
        let draft = Draft { reason: "  Not now. ".into(), ..Draft::default() };
        assert_eq!(
            answer_of(Choice::Deny, &command(), &draft),
            Some(AskAnswer::Deny("Not now.".into()))
        );
        assert_eq!(
            answer_of(Choice::Decline, &command(), &Draft::default()),
            Some(AskAnswer::Deny(String::new()))
        );
        assert_eq!(
            answer_of(Choice::Skip, &command(), &draft),
            Some(AskAnswer::Deny(SKIPPED.into()))
        );
        assert_eq!(answer_of(Choice::Allow, &command(), &draft), Some(AskAnswer::Allow));
    }

    /// Chosen labels go per question id, the typed text after them; a question without either is
    /// left out, and with none answered there is nothing to send.
    #[test]
    fn chosen_labels_and_typed_text_become_the_answers() {
        let questions = vec![
            question("Colour?", &["Red", "Blue"], false),
            question("Days?", &["Mon", "Tue", "Wed"], true),
            question("Why?", &["Because"], false),
        ];
        let mut draft = Draft::default();
        draft.fit(&questions);
        let asked = Ask { kind: AskKind::Question { questions: questions.clone() }, ..command() };
        assert_eq!(answer_of(Choice::SendAnswer, &asked, &draft), None, "nothing chosen yet");

        pick(&mut draft.picked[0], 0, true, false);
        pick(&mut draft.picked[0], 1, true, false);
        pick(&mut draft.picked[1], 0, true, true);
        pick(&mut draft.picked[1], 2, true, true);
        assert_eq!(draft.picked[0], [false, true], "one answer keeps only the last pick");
        draft.typed[2] = " My own words ".into();
        let expected = vec![
            ("Colour?".to_owned(), vec!["Blue".to_owned()]),
            ("Days?".to_owned(), vec!["Mon".to_owned(), "Wed".to_owned()]),
            ("Why?".to_owned(), vec!["My own words".to_owned()]),
        ];
        assert_eq!(answers(&questions, &draft), expected);
        assert_eq!(
            answer_of(Choice::SendAnswer, &asked, &draft),
            Some(AskAnswer::Answers(expected))
        );
    }

    /// Regression: a typed text replaced the options chosen on the same question, so the agent
    /// never got the pick.
    #[test]
    fn a_typed_text_goes_with_the_chosen_options() {
        let questions = vec![question("Mode?", &["Fast", "Strict"], false)];
        let mut draft = Draft::default();
        draft.fit(&questions);
        pick(&mut draft.picked[0], 1, true, false);
        draft.typed[0] = "but keep the old API".into();
        let both = vec!["Strict".to_owned(), "but keep the old API".to_owned()];
        assert_eq!(answers(&questions, &draft), [("Mode?".to_owned(), both)]);
    }

    /// Regression: the drafts sat under one id for every tab, so drawing another tab's
    /// conversation dropped what was typed on a card still open in this one.
    #[test]
    fn drafts_stay_with_their_conversation() {
        let ctx = Context::default();
        let (here, there) = (Id::unique("tab a"), Id::unique("tab b"));
        let draft = Draft { reason: "Not now.".into(), ..Draft::default() };
        keep_drafts(&ctx, here, Drafts::from([("r1".to_owned(), draft.clone())]));
        let other = open_drafts(&ctx, there, &[]);
        keep_drafts(&ctx, there, other);
        let open = open_drafts(&ctx, here, &[command()]);
        assert_eq!(open.get("r1"), Some(&draft), "another tab's drawing keeps this tab's draft");
        assert!(open_drafts(&ctx, here, &[]).is_empty(), "a card that left drops its draft");
    }
}
