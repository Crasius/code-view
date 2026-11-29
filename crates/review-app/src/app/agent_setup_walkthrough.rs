//! Drives Settings → Assistant with the fake CLIs: what the app found for each agent and how it
//! says to fix an agent that cannot be used yet.

use egui::{Key, Modifiers, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::{AccessKitNode, NodeT, Queryable};
use review_agent::AgentKind;

use super::ReviewApp;
use super::assistant_script::{install_claude, models};
use super::github_mock::GitHubHost;
use super::walkthrough::{app, press, press_role, shows, wait_until};
use cv_services::agents::{FakeCli, FakeTerminal, account_dir};
use cv_testkit::ScratchDir;

/// The fake CLIs' version line after "Installed, ".
const INSTALLED: &str = "Installed, 9.9.9 (fake)";
const SIGNED_IN: &str = "Signed in";
const SIGNED_OUT: &str = "Not signed in";

/// The app with Codex installed (so Claude Code's row is the only one with a fix), on Settings →
/// Assistant; the host answers the list behind it.
fn assistant_settings(
    scratch: &ScratchDir,
    claude: FakeCli,
) -> (Harness<'static, ReviewApp>, GitHubHost) {
    let host = GitHubHost::with_pull_request(scratch.path());
    let mut harness = app(scratch, &[host.connection("gh", "Acme")]);
    let fake = &harness.state().services.agents.fake;
    fake.set(AgentKind::Codex, FakeCli::Installed { models: Vec::new(), is_signed_in: true });
    fake.set(AgentKind::Claude, claude);
    harness.key_press_modifiers(Modifiers::COMMAND, Key::Comma);
    press(&mut harness, "Assistant");
    (harness, host)
}

/// The terminals the app opened since the last call.
fn terminals(harness: &Harness<'_, ReviewApp>) -> Vec<FakeTerminal> {
    harness.state().services.agents.fake.take_terminals()
}

/// The terminal an account command of Claude Code opens: in the app's own folder.
fn account_terminal(harness: &Harness<'_, ReviewApp>, args: &[&str]) -> FakeTerminal {
    FakeTerminal {
        dir: account_dir(&harness.state().services.paths),
        program: "claude".to_owned(),
        args: args.iter().map(|arg| (*arg).to_owned()).collect(),
    }
}

/// Installed and signed in: the version, the program's path under it and "Signed in".
#[test]
fn a_signed_in_cli_shows_its_version_path_and_sign_in() {
    let scratch = ScratchDir::new("agent-setup-signed-in");
    let claude = FakeCli::Installed { models: models(), is_signed_in: true };
    let (mut harness, _host) = assistant_settings(&scratch, claude);
    wait_until(&mut harness, "Claude Code signed in", |harness| shows(harness, SIGNED_IN));
    assert!(shows(&harness, INSTALLED));
    assert!(shows(&harness, "claude"), "the path of the fake Claude Code");
    assert!(!shows(&harness, SIGNED_OUT));
}

/// Signed out: "Sign in" opens `claude auth login` in the app's folder, never in a checkout;
/// after the sign-in "Check again" shows it signed in.
#[test]
fn sign_in_opens_the_login_in_the_app_folder() {
    let scratch = ScratchDir::new("agent-setup-signed-out");
    let claude = FakeCli::Installed { models: models(), is_signed_in: false };
    let (mut harness, _host) = assistant_settings(&scratch, claude);
    wait_until(&mut harness, "Claude Code signed out", |harness| shows(harness, SIGNED_OUT));
    press_role(&mut harness, Role::Link, "Sign in");
    let opened = terminals(&harness);
    assert_eq!(opened, [account_terminal(&harness, &["auth", "login"])]);
    let checkouts = review_store::agent_checkouts_dir(&harness.state().services.paths);
    assert!(!opened[0].dir.starts_with(&checkouts), "never in a pull request's checkout");

    install_claude(&harness, true);
    press_role(&mut harness, Role::Link, "Check again");
    wait_until(&mut harness, "Claude Code signed in", |harness| shows(harness, SIGNED_IN));
    assert!(!shows(&harness, SIGNED_OUT));
}

/// Too old: the versions found and needed, "Update" opens `claude update` in the app's folder,
/// and after the update "Check again" finds it installed.
#[test]
fn an_outdated_cli_offers_its_update() {
    let scratch = ScratchDir::new("agent-setup-outdated");
    let claude = FakeCli::Outdated { found: "2.1.100".to_owned(), needed: "2.1.248".to_owned() };
    let (mut harness, _host) = assistant_settings(&scratch, claude);
    let outdated = "Found 2.1.100, but the assistant needs 2.1.248 or newer";
    wait_until(&mut harness, "the outdated Claude Code", |harness| shows(harness, outdated));
    press_role(&mut harness, Role::Link, "Update");
    assert_eq!(terminals(&harness), [account_terminal(&harness, &["update"])]);

    install_claude(&harness, true);
    press_role(&mut harness, Role::Link, "Check again");
    // Only an installed CLI shows its path.
    wait_until(&mut harness, "Claude Code installed", |harness| {
        shows(harness, "claude") && !shows(harness, outdated)
    });
    assert!(shows(&harness, INSTALLED));
}

/// A program path longer than a narrow window: under the status line, indented to its text, cut at
/// the start so the program's name stays, and short of the window's edge by the same inset.
#[test]
fn a_long_program_path_is_cut_under_the_status_line() {
    let scratch = ScratchDir::new("agent-setup-long-path");
    let claude = FakeCli::Installed { models: models(), is_signed_in: true };
    let (mut harness, _host) = assistant_settings(&scratch, claude);
    let program = format!("/opt/{}claude", "a-long-folder-name/".repeat(40));
    let agents = &mut harness.state_mut().services.agents;
    agents.fake.set_program(AgentKind::Claude, program.clone().into());
    agents.check_again(AgentKind::Claude);
    let width = 820.0;
    harness.set_size(egui::vec2(width, 900.0));
    // A label's text is the node's value.
    let text = |node: &AccessKitNode<'_>| node.label().or_else(|| node.value());
    let is_path = |node: &AccessKitNode<'_>| {
        text(node).is_some_and(|text| text.starts_with('…') && text.ends_with("/claude"))
    };
    wait_until(&mut harness, "the cut path of Claude Code", |harness| {
        harness.query_all_by(is_path).next().is_some()
    });
    let path = harness.query_all_by(is_path).next().expect("just found");
    let shown = text(&path.accesskit_node()).expect("the path's text");
    assert!(shown.chars().count() < program.chars().count(), "cut: {shown}");
    let path = path.rect();
    let nearest_above = |label: &str, below: f32| {
        harness
            .query_all_by_label(label)
            .map(|node| node.rect())
            .filter(|rect| rect.bottom() <= below)
            .max_by(|one, other| one.top().total_cmp(&other.top()))
    };
    let name = nearest_above("Claude Code", path.top()).expect("the status line above the path");
    let header = nearest_above("Default agent", name.top()).expect("the row's name");
    let indent = name.left() - header.left();
    assert!(indent > 0.0, "the status line's text is indented past its icon");
    assert!((path.left() - name.left()).abs() < 0.5, "indented to the text: {path:?} {name:?}");
    assert!(path.right() + indent <= width, "the same inset on the right: {path:?}");
}

/// Codex cannot be asked for its sign-in: its row says nothing about it.
#[test]
fn codex_shows_no_sign_in() {
    let scratch = ScratchDir::new("agent-setup-codex");
    let (mut harness, _host) = assistant_settings(&scratch, FakeCli::Missing);
    wait_until(&mut harness, "Codex installed and its path", |harness| {
        shows(harness, INSTALLED) && shows(harness, "codex")
    });
    assert!(!shows(&harness, SIGNED_IN) && !shows(&harness, SIGNED_OUT));
}
