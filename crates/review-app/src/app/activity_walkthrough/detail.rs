//! The activity's rows that open in place, end to end against the fake agent: a failed command
//! shows its exit code and opens (Enter) to its output and copies its command; a sub-agent's
//! calls sit under its row and count with it; a refusal and a notice stay when the steps fold;
//! an edit opens to its lines; a long turn shows its last 60 rows and, on a click, the rest.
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
use super::super::assistant_script::running_turn;
use super::super::walkthrough::{copied, press, wait_until};
use super::{label_of, line, step};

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

/// A turn of 70 calls draws the last 60 first; "Show 10 earlier steps" shows the rest.
#[test]
fn a_long_turn_shows_its_earlier_steps_on_a_click() {
    let (mut harness, agent, _scratch) = running_turn("activity-long");
    for number in 0..70 {
        let id = format!("t{number}");
        agent.emit(AgentEvent::Tool(tool(
            &id,
            "Read",
            StepKind::Read,
            &format!("src/f{number}.rs"),
        )));
        agent.emit(done(&id, StepOutcome::Ok));
    }
    wait_until(&mut harness, "the window of rows", |harness| {
        step(harness, "Read src/f69.rs").is_some()
            && harness.query_by_label("Show 10 earlier steps").is_some()
    });
    assert!(step(&harness, "Read src/f9.rs").is_none(), "the earlier rows wait");
    assert!(step(&harness, "Read src/f10.rs").is_some());
    press(&mut harness, "Show 10 earlier steps");
    wait_until(&mut harness, "every row", |harness| step(harness, "Read src/f0.rs").is_some());
    assert!(harness.query_by_label("Show 10 earlier steps").is_none());
}
