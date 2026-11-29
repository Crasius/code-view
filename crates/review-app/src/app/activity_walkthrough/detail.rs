//! The activity's rows that open in place, end to end against the fake agent: a failed command
//! shows its exit code and opens (Enter) to its output and copies its command; a sub-agent's
//! calls sit under its row, count with it and open to its prompt and report; a refusal and a
//! notice stay when the steps fold; an edit opens to its lines; a cut output says so and copies
//! what is kept; a row of a conversation shown again opens to its stored command; a long turn
//! shows its last 60 rows (and a refused call above them) and, on a click, the rest.
//! No network, no real CLI, no screenshot.

use cv_testkit::Clicks;
use egui::{Key, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use review_agent::{
    AgentEvent, Bounded, Hunk, INPUT_MAX, OUTPUT_HEAD, OUTPUT_TAIL, StepKind, StepOutcome,
    StepOutput, ToolInput, ToolStep, Usage,
};

use super::super::ReviewApp;
use super::super::assistant_script::{install_codex, running_turn};
use super::super::walkthrough::{click_now, copied, press, wait_until};
use super::{label_of, line, step};

/// What an opened row of a conversation shown again says about the rest of its call.
const LOADED_NOTE: &str = "The whole call and its output are kept until Code View closes.";

fn tool(id: &str, tool: &str, kind: StepKind, detail: &str) -> ToolStep {
    ToolStep::new(id.to_owned(), tool.to_owned(), kind, detail)
}

fn done(id: &str, outcome: StepOutcome) -> AgentEvent {
    AgentEvent::ToolDone { id: id.to_owned(), outcome }
}

/// Whether the step row called `label` is expanded; `None` for a row that does not open.
fn expanded(harness: &Harness<'_, ReviewApp>, label: &str) -> Option<bool> {
    let row = |node: &egui_kittest::kittest::AccessKitNode<'_>| {
        node.role() == Role::ListItem && node.label().as_deref() == Some(label)
    };
    harness.query_by(row).and_then(|node| node.accesskit_node().data().is_expanded())
}

fn row_rect(harness: &Harness<'_, ReviewApp>, label: &str) -> egui::Rect {
    harness
        .get_by(|node| node.role() == Role::ListItem && node.label().as_deref() == Some(label))
        .rect()
}

/// A failed command: its row ends with "exit 2"; Enter opens it to its output with the exit and
/// the line count, and "Copy command" copies the whole command.
#[test]
fn a_failed_command_opens_to_its_output_and_copies_its_command() {
    let (mut harness, agent, _scratch) = running_turn("activity-command");
    let command = "cargo test -p review-diff\n  --no-fail-fast";
    let call = tool("t1", "Bash", StepKind::Run, "cargo test -p review-diff")
        .with_input(ToolInput::command(command, "Run the diff tests"));
    agent.emit(AgentEvent::Tool(call));
    let text = Bounded::of("first\nsecond\nthird\n", OUTPUT_HEAD, OUTPUT_TAIL);
    let output = StepOutput { text, exit_code: Some(2), ..StepOutput::default() };
    agent.emit(AgentEvent::Output { id: "t1".into(), output });
    agent.emit(done("t1", StepOutcome::Failed));

    let row = "Ran cargo test -p review-diff · exit 2";
    wait_until(&mut harness, "the failed command", |harness| {
        step(harness, row).as_deref() == Some("failed")
    });
    assert_eq!(expanded(&harness, row), Some(false));
    harness
        .get_by(|node| node.role() == Role::ListItem && node.label().as_deref() == Some(row))
        .focus();
    harness.step();
    harness.key_press(Key::Enter);
    wait_until(&mut harness, "the opened command", |harness| {
        harness.query_by_label("Output · exit 2 · 3 lines").is_some()
    });
    assert_eq!(expanded(&harness, row), Some(true));
    for shown in ["first", "second", "third", "Run the diff tests"] {
        assert!(harness.query_by_label(shown).is_some(), "{shown} shows");
    }
    let copy = harness.get_by_role_and_label(Role::Button, "Copy command").rect();
    harness.click_at(copy);
    assert_eq!(copied(&mut harness).as_deref(), Some(command));
}

/// A sub-agent's calls sit indented under its row; once done, the line counts them with the
/// agent.
#[test]
fn a_sub_agents_calls_sit_under_it() {
    let (mut harness, agent, _scratch) = running_turn("activity-agent");
    let prompt = Bounded::of("Find where hunks are parsed.", INPUT_MAX, 0);
    let input =
        ToolInput::Agent { agent: "Explore".into(), description: "Find the parser".into(), prompt };
    agent.emit(AgentEvent::Tool(
        tool("a1", "Task", StepKind::Agent, "Find the parser").with_input(input),
    ));
    agent.emit(AgentEvent::Tool(tool("c1", "Read", StepKind::Read, "src/parse.rs").under("a1")));
    agent.emit(done("c1", StepOutcome::Ok));
    agent.emit(AgentEvent::Tool(tool("c2", "Grep", StepKind::Search, "fn parse").under("a1")));
    agent.emit(done("c2", StepOutcome::Ok));

    let (parent, children) =
        ("Agent Find the parser · Explore", ["Read src/parse.rs", "Searched fn parse"]);
    wait_until(&mut harness, "the sub-agent's calls", |harness| {
        step(harness, parent).is_some()
            && children.iter().all(|child| step(harness, child).as_deref() == Some("done"))
    });
    let parent_left = row_rect(&harness, parent).left();
    for child in children {
        assert!(row_rect(&harness, child).left() > parent_left, "{child} sits under the agent");
    }

    let report = Bounded::of("The hunks are parsed in src/parse.rs.", OUTPUT_HEAD, OUTPUT_TAIL);
    agent.emit(AgentEvent::Output {
        id: "a1".into(),
        output: StepOutput { text: report, ..StepOutput::default() },
    });
    harness.click_at(row_rect(&harness, parent));
    wait_until(&mut harness, "the opened sub-agent", |harness| {
        [
            "Prompt",
            "Find where hunks are parsed.",
            "Report",
            "The hunks are parsed in src/parse.rs.",
        ]
        .iter()
        .all(|shown| harness.query_by_label(shown).is_some())
    });
    assert_eq!(expanded(&harness, parent), Some(true));

    agent.emit(done("a1", StepOutcome::Ok));
    agent.emit(AgentEvent::Text("In src/parse.rs.".into()));
    agent.emit(AgentEvent::TurnDone(Usage::default()));
    wait_until(&mut harness, "the finished line", |harness| {
        label_of(harness, "1 agent").as_deref() == Some("1 agent with 2 steps")
    });
}

/// A refused call keeps its row and the CLI's reason after the turn ends and its steps fold.
#[test]
fn a_refused_call_stays_when_the_steps_fold() {
    let (mut harness, agent, _scratch) = running_turn("activity-refused");
    let reason = "Read only does not allow git push.";
    let call = tool("t1", "Bash", StepKind::Run, "git push")
        .with_input(ToolInput::command("git push", ""));
    agent.emit(AgentEvent::Tool(call));
    agent.emit(AgentEvent::Refused { id: "t1".into(), reason: reason.into() });
    agent.emit(done("t1", StepOutcome::Failed));
    agent.emit(AgentEvent::Text("I could not push.".into()));
    agent.emit(AgentEvent::TurnDone(Usage::default()));

    wait_until(&mut harness, "the folded turn with its refusal", |harness| {
        line(harness, "Ran 1 command").is_some_and(|(_, open)| open == Some(false))
            && step(harness, "Ran git push").as_deref() == Some("failed")
            && harness.query_by_label(reason).is_some()
    });
}

/// A notice shows its text as it is and copies it with what it is about.
#[test]
fn a_notice_shows_its_text_and_copies_its_details() {
    let (mut harness, agent, _scratch) = running_turn("activity-notice");
    let text = "Claude Code asked elicitation; Code View cannot answer it.";
    let about = "{\"subtype\": \"elicitation\"}";
    agent.emit(AgentEvent::Notice { id: "n1".into(), text: text.into(), detail: about.into() });
    agent.emit(AgentEvent::Text("Done.".into()));
    agent.emit(AgentEvent::TurnDone(Usage::default()));

    wait_until(&mut harness, "the notice", |harness| {
        harness.query_by_label(text).is_some()
            && harness.query_by_role_and_label(Role::Button, "Copy details").is_some()
    });
    let copy = harness.get_by_role_and_label(Role::Button, "Copy details").rect();
    harness.click_at(copy);
    assert_eq!(copied(&mut harness), Some(format!("{text}\n\n{about}")));
}

/// An edit's row counts its lines; opened, it shows the added and the removed line.
#[test]
fn an_edit_opens_to_its_lines() {
    let (mut harness, agent, _scratch) = running_turn("activity-edit");
    let hunks = vec![Hunk::from_edit("let limit = 1;", "let limit = 2;")];
    let input = ToolInput::Edit { path: "src/lib.rs".into(), hunks: hunks.clone() };
    agent
        .emit(AgentEvent::Tool(tool("e1", "Edit", StepKind::Edit, "src/lib.rs").with_input(input)));
    let output = StepOutput { hunks, ..StepOutput::default() };
    agent.emit(AgentEvent::Output { id: "e1".into(), output });
    agent.emit(done("e1", StepOutcome::Ok));

    let row = "Edited src/lib.rs · +1 −1";
    wait_until(&mut harness, "the edit", |harness| step(harness, row).as_deref() == Some("done"));
    harness.click_at(row_rect(&harness, row));
    wait_until(&mut harness, "the opened edit", |harness| {
        harness.query_by_label("src/lib.rs · +1 −1").is_some()
            && harness.query_by_label("+ let limit = 2;").is_some()
            && harness.query_by_label("− let limit = 1;").is_some()
    });
    assert_eq!(expanded(&harness, row), Some(true));
}

/// A cut output says so without a count it cannot know, marks the cut and copies what is kept.
#[test]
fn a_cut_output_says_so_and_copies_what_is_kept() {
    let (mut harness, agent, _scratch) = running_turn("activity-cut");
    let call = tool("t1", "Bash", StepKind::Run, "cargo build")
        .with_input(ToolInput::command("cargo build", ""));
    agent.emit(AgentEvent::Tool(call));
    // 28 bytes; the first 8 and the last 4 are kept, 16 left out.
    let text = Bounded::of("one\ntwo\nthree\nfour\nfive\nsix\n", 8, 4);
    agent.emit(AgentEvent::Output {
        id: "t1".into(),
        output: StepOutput { text, ..StepOutput::default() },
    });
    agent.emit(done("t1", StepOutcome::Ok));

    let row = "Ran cargo build";
    wait_until(&mut harness, "the command", |harness| {
        step(harness, row).as_deref() == Some("done")
    });
    harness.click_at(row_rect(&harness, row));
    let gap = "… 16 B left out …";
    wait_until(&mut harness, "the cut output", |harness| {
        ["Output", "Showing the first and last part of the output.", "one", "two", gap, "six"]
            .iter()
            .all(|shown| harness.query_by_label(shown).is_some())
    });
    assert!(harness.query_by_label("three").is_none(), "the middle was left out");
    let copy = harness.get_by_role_and_label(Role::Button, "Copy what is kept").rect();
    harness.click_at(copy);
    assert_eq!(copied(&mut harness), Some(format!("one\ntwo\n{gap}\nsix")));
    wait_until(&mut harness, "the confirmation", |harness| {
        harness.query_by_role_and_label(Role::Button, "Copied").is_some()
    });
}

/// A row of a conversation shown again (its calls' detail gone with the switch) opens to its
/// stored command, says the whole call is kept only while Code View runs and copies the command.
#[test]
fn a_loaded_row_opens_to_its_stored_command() {
    let (mut harness, agent, _scratch) = running_turn("activity-loaded");
    install_codex(&harness);
    let command = "git log --oneline -5";
    let call =
        tool("t1", "Bash", StepKind::Run, command).with_input(ToolInput::command(command, ""));
    agent.emit(AgentEvent::Tool(call));
    let text = Bounded::of("abc123 First\n", OUTPUT_HEAD, OUTPUT_TAIL);
    agent.emit(AgentEvent::Output {
        id: "t1".into(),
        output: StepOutput { text, ..StepOutput::default() },
    });
    agent.emit(done("t1", StepOutcome::Ok));
    agent.emit(AgentEvent::Text("One commit.".into()));
    agent.emit(AgentEvent::TurnDone(Usage::default()));
    wait_until(&mut harness, "the finished turn", |harness| {
        line(harness, "Ran 1 command").is_some()
    });

    pick_in_chip(&mut harness, "Claude · ", "Codex");
    pick_in_chip(&mut harness, "Codex · ", "Claude");
    wait_until(&mut harness, "the conversation again", |harness| {
        line(harness, "Ran 1 command").is_some()
    });
    let (at, _) = line(&harness, "Ran 1 command").expect("the line");
    harness.click_at(at);
    let row = format!("Ran {command}");
    wait_until(&mut harness, "the row", |harness| step(harness, &row).is_some());
    harness.click_at(row_rect(&harness, &row));
    wait_until(&mut harness, "the loaded row opened", |harness| {
        harness.query_by_label(LOADED_NOTE).is_some()
    });
    assert_eq!(expanded(&harness, &row), Some(true));
    assert!(harness.query_by_label(command).is_some(), "the stored command");
    assert!(harness.query_by_label("abc123 First").is_none(), "the output went with the detail");
    let copy = harness.get_by_role_and_label(Role::Button, "Copy command").rect();
    harness.click_at(copy);
    assert_eq!(copied(&mut harness).as_deref(), Some(command));
}

/// A turn of 70 calls draws the last 60 first; "Show 10 earlier steps" shows the rest. A refused
/// call among the earlier ones shows above the link all the same.
#[test]
fn a_long_turn_shows_its_earlier_steps_on_a_click() {
    let (mut harness, agent, _scratch) = running_turn("activity-long");
    let reason = "Read only does not allow this read.";
    for number in 0..70 {
        let id = format!("t{number}");
        agent.emit(AgentEvent::Tool(tool(
            &id,
            "Read",
            StepKind::Read,
            &format!("src/f{number}.rs"),
        )));
        if number == 2 {
            agent.emit(AgentEvent::Refused { id: id.clone(), reason: reason.into() });
        }
        agent.emit(done(&id, StepOutcome::Ok));
    }
    wait_until(&mut harness, "the window of rows", |harness| {
        step(harness, "Read src/f69.rs").is_some()
            && harness.query_by_label("Show 10 earlier steps").is_some()
    });
    assert!(step(&harness, "Read src/f9.rs").is_none(), "the earlier rows wait");
    assert!(step(&harness, "Read src/f10.rs").is_some());
    // Regression: a refused call above the window was hidden while the line was open.
    assert!(step(&harness, "Read src/f2.rs").is_some(), "the refused call stays");
    assert!(harness.query_by_label(reason).is_some(), "with its reason");
    let link = harness.get_by_label("Show 10 earlier steps").rect();
    assert!(row_rect(&harness, "Read src/f2.rs").bottom() <= link.top(), "above the link");
    press(&mut harness, "Show 10 earlier steps");
    wait_until(&mut harness, "every row", |harness| step(harness, "Read src/f0.rs").is_some());
    assert!(harness.query_by_label("Show 10 earlier steps").is_none());
    assert_eq!(harness.query_all_by_label(reason).count(), 1, "the refused call shows once");
}

/// Picks `item` in the menu of the agent and model chip whose label starts with `chip`, once the
/// item is enabled and stayed in place for a frame (the model list arrives in the background).
fn pick_in_chip(harness: &mut Harness<'_, ReviewApp>, chip: &str, item: &str) {
    let at = harness.get_by_label_contains(chip).rect().center();
    click_now(harness, at);
    let last = std::cell::Cell::new(None);
    wait_until(harness, "the chip's menu with the item", |harness| {
        let now = harness
            .query_by_role_and_label(Role::MenuItem, item)
            .filter(|node| !node.accesskit_node().is_disabled())
            .map(|node| node.rect());
        harness.query_by_label("Model, from the next question").is_some()
            && now.is_some()
            && last.replace(now) == now
    });
    let at = harness.get_by_role_and_label(Role::MenuItem, item).rect().center();
    click_now(harness, at);
    harness.run_steps(4);
}
