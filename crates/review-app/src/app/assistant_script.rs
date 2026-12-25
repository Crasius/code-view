//! The scripted assistant the assistant walkthroughs share: a Claude Code CLI that is installed
//! with two models ([`cv_services::agents::FakeAgents`] in place of the real CLI), the composer's
//! question, the waits for the started session and its prompts, and a plain answer; and
//! [`answered`], the pull request whose answer the mini chat and the model chip walkthroughs open;
//! [`running_turn`], a question its agent is still answering; and the chip ([`chip`]) and its
//! menu ([`open_chip_menu`]). The agent's requests ([`command_ask`], [`file_ask`],
//! [`question_ask`]) and a turn that ends with refused calls ([`refused_turn`]).

use std::fmt::Write as _;

use egui::Key;
use egui_kittest::Harness;
use review_agent::{AgentEvent, AgentKind, FakeAgent, ModelInfo, SessionConfig, Usage};

use super::ReviewApp;
use super::github_mock::{ExtraFile, GitHubHost, open_pull_request};
use super::walkthrough::{
    app, click_now, type_into, wait_for, wait_for_link, wait_per_frame, wait_until,
};
use cv_services::agents::FakeCli;
use cv_testkit::ScratchDir;

/// The empty composer's placeholder.
pub(super) const PLACEHOLDER: &str = "Ask anything about this pull request";

/// The models the scripted CLI lists: Haiku, then Sonnet.
pub(super) fn models() -> Vec<ModelInfo> {
    let model = |id: &str, name: &str| ModelInfo {
        id: id.to_owned(),
        display_name: name.to_owned(),
        description: String::new(),
        is_default: false,
        efforts: Vec::new(),
    };
    vec![model("claude-haiku", "Haiku"), model("claude-sonnet", "Sonnet")]
}

/// Claude Code is installed with [`models`], signed in or not.
pub(super) fn install_claude(harness: &Harness<'_, ReviewApp>, is_signed_in: bool) {
    let cli = FakeCli::Installed { models: models(), is_signed_in };
    harness.state().services.agents.fake.set(AgentKind::Claude, cli);
}

/// Types `question` into the empty composer and sends it with Enter.
pub(super) fn ask(harness: &mut Harness<'_, ReviewApp>, question: &str) {
    type_into(harness, PLACEHOLDER, question);
    harness.key_press(Key::Enter);
    harness.step();
}

/// The session the question started, with its agent.
pub(super) fn wait_for_session(harness: &mut Harness<'_, ReviewApp>) -> (SessionConfig, FakeAgent) {
    let take =
        |harness: &Harness<'_, ReviewApp>| harness.state().services.agents.fake.take_session();
    wait_for(harness, "a session", take, |_| {})
}

/// The prompts that reached `agent` since the last call, once there is one.
pub(super) fn wait_for_prompts(
    harness: &mut Harness<'_, ReviewApp>,
    agent: &mut FakeAgent,
) -> Vec<Option<String>> {
    let take =
        |_: &Harness<'_, ReviewApp>| Some(agent.take_prompts()).filter(|asked| !asked.is_empty());
    wait_per_frame(harness, "the prompt", take)
}

/// The agent's whole answer to the running question: `text`, and the turn's end.
pub(super) fn answer_text(agent: &FakeAgent, text: &str) {
    agent.emit(AgentEvent::Started { session_id: "s-1".into(), model: "claude-haiku".into() });
    agent.emit(AgentEvent::Text(text.to_owned()));
    agent.emit(AgentEvent::TurnDone(Usage::default()));
}

/// The 120 lines of a long file; the head changes line 2, so lines far below sit in a collapsed
/// gap of the diff.
pub(super) fn long_file(head: bool) -> Vec<u8> {
    (1..=120)
        .fold(String::new(), |mut text, line| {
            let word = if head && line == 2 { "Changed" } else { "Line" };
            writeln!(text, "/// {word} {line} of the long file.").unwrap();
            text
        })
        .into_bytes()
}

/// The path of [`long_file`] in [`answered`]'s pull request.
pub(super) const LONG: &str = "src/long.rs";
/// In the checkout, not changed by the pull request.
pub(super) const NOTES: &str = "docs/notes.md";
/// Four references, each alone in its paragraph so a click on the paragraph's middle hits it.
const ANSWER: &str = "The greeting:\n\nsrc/lib.rs:2\n\nThe long file:\n\nsrc/long.rs:60-62\n\n\
                      The notes:\n\ndocs/notes.md:2\n\nAnd its end:\n\nsrc/long.rs:100";
/// The first reference of [`answered`]'s answer.
pub(super) const FIRST: &str = "src/lib.rs:2";

/// The pull request with the long file changed and the notes unchanged, its answer to the first
/// question in the Overview's card, the mini chat on or off.
pub(super) fn answered(
    name: &str,
    mini_chat: bool,
) -> (Harness<'static, ReviewApp>, FakeAgent, ScratchDir) {
    let scratch = ScratchDir::new(name);
    let notes = b"# Notes\nSee the greeting.\nNothing else.\n".to_vec();
    let files = [
        ExtraFile { path: LONG, base: long_file(false), head: long_file(true) },
        ExtraFile { path: NOTES, base: notes.clone(), head: notes },
    ];
    let host = GitHubHost::with_pull_request_files(scratch.path(), &files);
    let mut harness = app(&scratch, &[host.connection("gh", "Acme")]);
    install_claude(&harness, true);
    harness.state_mut().services.settings.assistant.mini_chat = mini_chat;
    open_pull_request(&mut harness);
    ask(&mut harness, "Where is the greeting?");
    let (_, mut agent) = wait_for_session(&mut harness);
    wait_for_prompts(&mut harness, &mut agent);
    answer_text(&agent, ANSWER);
    wait_for_link(&mut harness, FIRST);
    (harness, agent, scratch)
}

/// Codex is installed and signed in, with one model of its own.
pub(super) fn install_codex(harness: &Harness<'_, ReviewApp>) {
    let model = ModelInfo {
        id: "gpt-5-codex".to_owned(),
        display_name: "GPT-5 Codex".to_owned(),
        description: String::new(),
        is_default: true,
        efforts: Vec::new(),
    };
    let cli = FakeCli::Installed { models: vec![model], is_signed_in: true };
    harness.state().services.agents.fake.set(AgentKind::Codex, cli);
}

/// The reasoning efforts each model of [`models_with_efforts`] lists.
pub(super) const EFFORTS: [&str; 2] = ["low", "high"];

/// [`models`], each listing [`EFFORTS`], with Haiku described as fast, so "Fastest" picks it.
pub(super) fn models_with_efforts() -> Vec<ModelInfo> {
    models()
        .into_iter()
        .map(|model| ModelInfo {
            description: if model.id == "claude-haiku" {
                "Fast".to_owned()
            } else {
                model.description
            },
            efforts: EFFORTS.map(str::to_owned).to_vec(),
            ..model
        })
        .collect()
}

/// Claude Code is installed and signed in with [`models_with_efforts`].
pub(super) fn install_claude_with_efforts(harness: &Harness<'_, ReviewApp>) {
    let cli = FakeCli::Installed { models: models_with_efforts(), is_signed_in: true };
    harness.state().services.agents.fake.set(AgentKind::Claude, cli);
}

/// The composer's placeholder once the conversation has turns.
pub(super) const FOLLOW_UP_HINT: &str = "Follow up…";

/// Types `question` into the composer of a conversation with turns and sends it with Enter.
pub(super) fn follow_up(harness: &mut Harness<'_, ReviewApp>, question: &str) {
    type_into(harness, FOLLOW_UP_HINT, question);
    harness.key_press(Key::Enter);
    harness.step();
}

/// The question [`running_turn`] asks.
pub(super) const RUNNING_QUESTION: &str = "What does this PR change?";

/// The pull request open with Claude Code installed and signed in, [`RUNNING_QUESTION`] asked and
/// its prompt arrived at the started session; the turn runs until the agent ends it.
pub(super) fn running_turn(name: &str) -> (Harness<'static, ReviewApp>, FakeAgent, ScratchDir) {
    let scratch = ScratchDir::new(name);
    let host = GitHubHost::with_pull_request(scratch.path());
    let mut harness = app(&scratch, &[host.connection("gh", "Acme")]);
    install_claude(&harness, true);
    open_pull_request(&mut harness);
    ask(&mut harness, RUNNING_QUESTION);
    let (_, mut agent) = wait_for_session(&mut harness);
    assert_eq!(wait_for_prompts(&mut harness, &mut agent), [Some(RUNNING_QUESTION.to_owned())]);
    (harness, agent, scratch)
}

/// The one agent and model chip on screen: a single button, wherever it sits.
pub(super) fn chip(harness: &Harness<'_, ReviewApp>) -> egui::Rect {
    let mut chips = chips(harness);
    let found = chips.next().expect("the agent and model chip");
    assert!(chips.next().is_none(), "one chip, not one in the title line and one below");
    found.rect()
}

/// The buttons whose label starts with an agent's name and " · ": the agent and model chips.
pub(super) fn chips<'a>(
    harness: &'a Harness<'_, ReviewApp>,
) -> impl Iterator<Item = egui_kittest::Node<'a>> + 'a {
    use egui::Role;
    use egui_kittest::kittest::{NodeT, Queryable};
    harness.query_all_by_role(Role::Button).filter(|node| {
        let label = node.accesskit_node().label().unwrap_or_default();
        AgentKind::ALL.iter().any(|kind| label.starts_with(&format!("{} · ", kind.label())))
    })
}

/// Opens the menu of the agent and model chip in the title line.
pub(super) fn open_chip_menu(harness: &mut Harness<'_, ReviewApp>) {
    use egui_kittest::kittest::Queryable;
    let at = chip(harness).center();
    click_now(harness, at);
    wait_until(harness, "the chip's menu", |harness| {
        harness.query_by_label("Model, from the next question").is_some()
    });
}

/// The text in the question composer of the card or the panel.
pub(super) fn composer_text(harness: &Harness<'_, ReviewApp>) -> String {
    use egui::Role;
    use egui_kittest::kittest::{NodeT, Queryable};
    let composer = harness
        .query_by(|node| {
            node.role() == Role::Group && node.label().as_deref() == Some("Question composer")
        })
        .expect("the question composer")
        .rect();
    harness
        .query_all_by_role(Role::MultilineTextInput)
        .find(|node| composer.contains_rect(node.rect()))
        .and_then(|node| node.accesskit_node().value())
        .unwrap_or_default()
}

/// A request `id` of the CLI to run `line`, about no call of its own: Allow and Deny, with the
/// reviewer's words.
pub(super) fn command_ask(id: &str, line: &str) -> review_agent::Ask {
    review_agent::Ask {
        id: id.to_owned(),
        step: None,
        tool: "Bash".to_owned(),
        kind: review_agent::AskKind::Command {
            line: line.to_owned(),
            purpose: String::new(),
            reason: String::new(),
            is_input: false,
        },
        can_allow: true,
        can_allow_for_session: false,
        takes_reason: true,
    }
}

/// A request `id` of the CLI to change `path`, one line replaced.
pub(super) fn file_ask(id: &str, path: &str) -> review_agent::Ask {
    let hunks = vec![review_agent::Hunk::from_edit("let old = 1;", "let new = 2;")];
    let kind = review_agent::AskKind::File { path: path.to_owned(), is_new: false, hunks };
    review_agent::Ask { kind, tool: "Edit".to_owned(), ..command_ask(id, "") }
}

/// A question `id` of the CLI, `text`, of one answer among `options`.
pub(super) fn question_ask(id: &str, text: &str, options: &[&str]) -> review_agent::Ask {
    let options = options
        .iter()
        .map(|label| review_agent::AskOption {
            label: (*label).to_owned(),
            description: format!("Pick {label}"),
        })
        .collect();
    let question = review_agent::AskQuestion {
        id: text.to_owned(),
        header: "Choice".to_owned(),
        text: text.to_owned(),
        options,
        is_multi: false,
    };
    let kind = review_agent::AskKind::Question { questions: vec![question] };
    review_agent::Ask { kind, tool: "AskUserQuestion".to_owned(), ..command_ask(id, "") }
}

/// The reason the CLI gives for a call it refused in Read only.
pub(super) const READ_ONLY_REASON: &str = "Code View runs this conversation in Read only.";

/// The running turn ends with `count` commands the CLI refused for [`READ_ONLY_REASON`].
pub(super) fn refused_turn(agent: &FakeAgent, count: usize) {
    for index in 0..count {
        let id = format!("refused-{index}");
        let command = format!("git push origin fix-{index}");
        let call = review_agent::ToolStep::new(
            id.clone(),
            "Bash".to_owned(),
            review_agent::StepKind::Run,
            &command,
        );
        agent.emit(AgentEvent::Tool(call));
        agent.emit(AgentEvent::Refused { id, reason: READ_ONLY_REASON.to_owned() });
    }
    agent.emit(AgentEvent::TurnDone(Usage::default()));
}
