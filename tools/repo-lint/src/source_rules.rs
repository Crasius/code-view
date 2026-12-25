//! Line-anchored rules on one lexed file: role-suffix type names and vague module names
//! (RS-DONT-08), unsafe outside platform modules (RS-DONT-03), `deny(warnings)` in source
//! (RS-DONT-07), TODO comments (AGENTS.md, Done), `block_on` in shipped app code (RS-DONT-06),
//! `motion::install` anywhere but the app's start-up (tests pin motion), and clocks, sleeps and
//! timed waits in test code (RS-TEST-06). A finding of any of these except `motion::install`
//! (RL016) and the test clock (RL017) can be waived at its line with
//! `// repo-lint: expect(RL007) <reason>` on that line or the line above it with code; an
//! expectation that matches nothing is itself a finding, so waivers can only shrink.

use crate::finding::{Finding, Rule};
use crate::items::attribute;
use crate::tree::Source;

const ROLE_SUFFIXES: &[&str] = &["Manager", "Service", "Helper", "Handler"];
const VAGUE_MODULES: &[&str] = &["utils", "util", "helpers", "helper", "common", "misc"];
const EXPECT_MARKER: &str = "repo-lint: expect(";
/// The shortest reason an expectation may give, in characters.
const MIN_REASON_LEN: usize = 10;

/// The app's shipped code, where `block_on` would run on the UI thread or a thread it waits on:
/// the `review-app` bin and every `cv-*` UI crate except `cv-testkit`, which only tests link.
fn is_app_source(path: &str) -> bool {
    if path.starts_with("crates/review-app/src/") {
        return true;
    }
    let Some((name, inner)) = path.strip_prefix("crates/cv-").and_then(|rest| rest.split_once('/'))
    else {
        return false;
    };
    name != "testkit" && inner.starts_with("src/")
}

/// Checks one file; `file_is_test` says the whole file is test-only code (module tree).
pub(crate) fn check_source(path: &str, source: &Source, file_is_test: bool) -> Vec<Finding> {
    let mut findings = Vec::new();
    role_suffixes(path, source, &mut findings);
    vague_modules(path, source, &mut findings);
    unsafe_outside_platform(path, source, &mut findings);
    deny_warnings(path, source, &mut findings);
    todo_comments(path, source, &mut findings);
    if !file_is_test {
        block_on(path, source, &mut findings);
    }
    motion_install(path, source, file_is_test, &mut findings);
    test_clock(path, source, file_is_test, &mut findings);
    apply_expectations(path, source, findings)
}

/// The one file whose shipped code reads the machine's motion setting: the binary's `main`, where
/// it creates the app. `ReviewApp::new` does not, so the whole-app tests that build it never read it.
const MOTION_START_UP: &str = "crates/review-app/src/main.rs";

/// `motion::install` reads the OS's reduced-motion setting, so a test that calls it runs
/// differently on a machine with Reduce Motion on (GitHub's macOS runners). Only the app's
/// start-up calls it; tests pin motion with `motion::set_reduced`.
fn motion_install(path: &str, source: &Source, file_is_test: bool, findings: &mut Vec<Finding>) {
    for line in motion_install_lines(source) {
        let is_start_up = path == MOTION_START_UP && !file_is_test && !source.is_test_line(line);
        if !is_start_up {
            findings.push(Finding::at(
                Rule::MotionInstall,
                path,
                line,
                format!("motion::install reads the machine's reduced-motion setting; only the app's start-up ({MOTION_START_UP}) calls it, a test pins motion with motion::set_reduced(ctx, false)"),
            ));
        }
    }
}

/// Lines with the path `motion::install` in code (a call or a `use`).
fn motion_install_lines(source: &Source) -> Vec<usize> {
    source
        .tokens
        .windows(4)
        .filter_map(|window| {
            let [motion, first, second, install] = window else { return None };
            let is_path = motion.text == "motion"
                && first.text == ":"
                && second.text == ":"
                && install.text == "install";
            is_path.then_some(install.line)
        })
        .collect()
}

/// `module::function` pairs that read a clock or sleep.
const CLOCK_CALLS: &[(&str, &[&str])] = &[
    ("SystemTime", &["now"]),
    ("clock", &["now", "system_now"]),
    ("thread", &["sleep", "park_timeout"]),
    ("Instant", &["now"]),
    ("time", &["sleep", "sleep_until", "timeout", "timeout_at", "interval", "interval_at"]),
];
/// Those of tokio's clock too, which a paused runtime moves by itself: no time passes there.
const TOKIO_CLOCK: &[&str] = &["Instant", "time"];
/// Methods of the standard library that wait for at most a while.
const TIMED_WAITS: &[&str] =
    &["recv_timeout", "wait_timeout", "wait_timeout_while", "wait_timeout_ms"];

/// Token ranges keep adjacent tests distinct even when they share a line.
fn paused_tests(source: &Source) -> Vec<std::ops::RangeInclusive<usize>> {
    let tokens = &source.tokens;
    let lines: Vec<_> = source.text.lines().collect();
    let mut ranges = Vec::new();
    for (i, token) in tokens.iter().enumerate() {
        if token.text != "#" {
            continue;
        }
        let Some((attr, mut start)) = attribute(tokens, i, &lines) else { continue };
        let body: Vec<_> = tokens[attr.body].iter().map(|t| t.text.as_str()).collect();
        if attr.inner
            || !body.starts_with(&["tokio", ":", ":", "test", "("])
            || !body.windows(3).any(|w| w == ["start_paused", "=", "true"])
        {
            continue;
        }
        while let Some((_, next)) = attribute(tokens, start, &lines) {
            start = next;
        }
        if tokens.get(start).is_some_and(|t| t.text == "async") {
            start += 1;
        }
        if tokens.get(start).is_some_and(|t| t.text == "fn") {
            ranges.push(start..=crate::items::last_item_token(tokens, start));
        }
    }
    ranges
}

/// A test waits for the change itself or runs on tokio's paused clock.
fn test_clock(path: &str, source: &Source, file_is_test: bool, findings: &mut Vec<Finding>) {
    let tokens = &source.tokens;
    let paused = paused_tests(source);
    let mut calls = Vec::new();
    for (i, window) in tokens.windows(4).enumerate() {
        let [module, first, second, function] = window else { continue };
        if first.text != ":" || second.text != ":" {
            continue;
        }
        let Some((name, functions)) = CLOCK_CALLS.iter().find(|(name, _)| module.text == *name)
        else {
            continue;
        };
        let standard = (i >= 3 && tokens[i - 3].text == "std")
            || (i >= 6 && tokens[i - 3].text == "time" && tokens[i - 6].text == "std");
        if !standard && TOKIO_CLOCK.contains(name) && paused.iter().any(|range| range.contains(&i))
        {
            continue;
        }
        let members = if function.text == "{" {
            let end = crate::items::last_item_token(tokens, i + 3);
            &tokens[i + 4..end]
        } else {
            std::slice::from_ref(function)
        };
        for member in members {
            if functions.contains(&member.text.as_str()) {
                calls.push((member.line, format!("{name}::{}", member.text)));
            }
        }
    }
    let waits = source.tokens.iter().filter(|token| TIMED_WAITS.contains(&token.text.as_str()));
    let waits = waits.map(|token| (token.line, token.text.clone()));
    for (line, name) in calls.into_iter().chain(waits) {
        if file_is_test || source.is_test_line(line) {
            findings.push(Finding::at(
                Rule::TestClock,
                path,
                line,
                format!("{name} ties a test to real time; block on the change itself (cv_testkit::poll_until, a channel, a paused tokio clock), or measure by hand with cv_testkit::by_hand (RS-TEST-06)"),
            ));
        }
    }
}

fn role_suffixes(path: &str, source: &Source, findings: &mut Vec<Finding>) {
    for pair in source.tokens.windows(2) {
        let [keyword, name] = pair else { continue };
        let declares = matches!(keyword.text.as_str(), "struct" | "enum" | "trait" | "type");
        let Some(suffix) = ROLE_SUFFIXES.iter().find(|s| name.text.ends_with(*s)) else { continue };
        if declares {
            findings.push(Finding::at(
                Rule::RoleSuffix,
                path,
                name.line,
                format!(
                    "type {} ends in {suffix}, a role that names no responsibility; name the work it does (RS-DONT-08)",
                    name.text
                ),
            ));
        }
    }
}

fn vague_modules(path: &str, source: &Source, findings: &mut Vec<Finding>) {
    let declared = source.items.decls.iter().map(|d| (d.name.as_str(), d.line));
    let inline = source.items.inline_mods.iter().map(|(name, line)| (name.as_str(), *line));
    for (name, line) in declared.chain(inline) {
        if VAGUE_MODULES.contains(&name) {
            findings.push(Finding::at(
                Rule::VagueModule,
                path,
                line,
                format!("module `{name}` names no topic; move each item to the module of its topic (RS-DONT-08)"),
            ));
        }
    }
}

pub(crate) fn is_platform_path(path: &str) -> bool {
    path.split('/').any(|part| part == "platform" || part == "platform.rs")
}

fn unsafe_outside_platform(path: &str, source: &Source, findings: &mut Vec<Finding>) {
    if is_platform_path(path) {
        return;
    }
    for token in source.tokens.iter().filter(|t| t.text == "unsafe") {
        findings.push(Finding::at(
            Rule::UnsafeOutsidePlatform,
            path,
            token.line,
            "unsafe outside a platform/ module: wrap the FFI call in a safe function there (RS-DONT-03)".to_owned(),
        ));
    }
}

fn deny_warnings(path: &str, source: &Source, findings: &mut Vec<Finding>) {
    let tokens = &source.tokens;
    let lines: Vec<&str> = source.text.lines().collect();
    for (index, token) in tokens.iter().enumerate() {
        let Some((attr, _)) = attribute(tokens, index, &lines) else { continue };
        let body = tokens.get(attr.body).unwrap_or_default();
        let denies = body.iter().any(|t| matches!(t.text.as_str(), "deny" | "forbid"));
        if denies && body.iter().any(|t| t.text == "warnings") {
            findings.push(Finding::at(
                Rule::DenyWarnings,
                path,
                token.line,
                "deny(warnings) in source breaks the build on every new compiler; -D warnings comes from the command line (RS-DONT-07)".to_owned(),
            ));
        }
    }
}

fn todo_comments(path: &str, source: &Source, findings: &mut Vec<Finding>) {
    for (line, text) in &source.scanned.comments {
        if let Some(marker) = todo_marker(text) {
            findings.push(Finding::at(
                Rule::TodoComment,
                path,
                *line,
                format!("{marker} comment: finish the work in this change or drop the note (AGENTS.md, Done)"),
            ));
        }
    }
}

/// `TODO` or `FIXME` that opens the comment or is followed by `:` or `(`. A prose mention
/// ("no TODO is left") is not a marker.
pub(crate) fn todo_marker(comment: &str) -> Option<&'static str> {
    let text =
        comment.trim_start_matches(|c: char| c == '/' || c == '!' || c == '*' || c.is_whitespace());
    ["TODO", "FIXME"].into_iter().find(|marker| {
        let opens = text
            .strip_prefix(marker)
            .is_some_and(|rest| !rest.starts_with(|c: char| c.is_ascii_alphanumeric()));
        opens || text.contains(&format!("{marker}:")) || text.contains(&format!("{marker}("))
    })
}

fn block_on(path: &str, source: &Source, findings: &mut Vec<Finding>) {
    if !is_app_source(path) {
        return;
    }
    for token in
        source.tokens.iter().filter(|t| t.text == "block_on" && !source.is_test_line(t.line))
    {
        findings.push(Finding::at(
            Rule::BlockOn,
            path,
            token.line,
            "block_on in shipped app code blocks its thread; spawn on cv_runtime::background and wake the UI once (RS-DONT-06)".to_owned(),
        ));
    }
}

/// An expectation comment: the rules it waives, its reason, and the line it covers.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Expectation {
    pub line: usize,
    pub rules: Vec<String>,
    pub reason: String,
}

/// Parses `repo-lint: expect(RL001, RL007) reason` from a comment's text.
/// The comment must start with the marker; doc comments and prose that mention it do not count.
pub(crate) fn parse_expectation(line: usize, comment: &str) -> Option<Expectation> {
    let rest = comment.trim_start().strip_prefix(EXPECT_MARKER)?;
    let (ids, reason) = rest.split_once(')')?;
    let rules = ids.split(',').map(|id| id.trim().to_owned()).filter(|id| !id.is_empty()).collect();
    Some(Expectation { line, rules, reason: reason.trim().to_owned() })
}

fn apply_expectations(path: &str, source: &Source, mut findings: Vec<Finding>) -> Vec<Finding> {
    let mut extra = Vec::new();
    for (line, text) in &source.scanned.comments {
        let Some(expectation) = parse_expectation(*line, text) else { continue };
        let target = target_line(source, expectation.line);
        if expectation.reason.chars().count() < MIN_REASON_LEN {
            extra.push(Finding::at(
                Rule::Expectation,
                path,
                *line,
                format!(
                    "an expectation needs a reason of at least {MIN_REASON_LEN} characters that names the cause"
                ),
            ));
        }
        for id in &expectation.rules {
            let Some(rule) = Rule::from_id(id).filter(|rule| rule.is_waivable()) else {
                extra.push(Finding::at(
                    Rule::Expectation,
                    path,
                    *line,
                    format!("{id} is not a rule that a comment can waive"),
                ));
                continue;
            };
            let before = findings.len();
            findings
                .retain(|f| !(f.rule == rule && f.line.is_some_and(|l| l == *line || l == target)));
            if findings.len() == before {
                extra.push(Finding::at(
                    Rule::Expectation,
                    path,
                    *line,
                    format!("expectation for {id} matches no finding: remove the comment"),
                ));
            }
        }
    }
    findings.extend(extra);
    findings
}

/// The line an expectation on `line` covers: the next line with code, or `line` itself when it
/// carries code (a trailing comment).
fn target_line(source: &Source, line: usize) -> usize {
    let has_code =
        |l: usize| source.scanned.code.get(l - 1).is_some_and(|code| !code.trim().is_empty());
    if has_code(line) {
        return line;
    }
    (line + 1..=source.scanned.code.len()).find(|&l| has_code(l)).unwrap_or(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_expectations_with_several_ids() {
        let parsed =
            parse_expectation(4, " repo-lint: expect(RL007, RL013) GL query of the driver name");
        assert_eq!(
            parsed,
            Some(Expectation {
                line: 4,
                rules: vec!["RL007".to_owned(), "RL013".to_owned()],
                reason: "GL query of the driver name".to_owned()
            })
        );
        assert_eq!(parse_expectation(1, " plain comment"), None);
        assert_eq!(parse_expectation(1, "/ Waive with `repo-lint: expect(RL007) reason`."), None);
    }

    #[test]
    fn check_source_waives_and_reports() {
        /// A case name, the file text, and the findings it leaves as (rule, line).
        type Case = (&'static str, &'static str, &'static [(Rule, usize)]);
        let cases: &[Case] = &[
            (
                "a waiver on the line above",
                "// repo-lint: expect(RL007) FFI probe of the driver\nunsafe {}\n",
                &[],
            ),
            (
                "a trailing waiver",
                "unsafe {} // repo-lint: expect(RL007) FFI probe of the driver\n",
                &[],
            ),
            (
                "a waiver above a blank line",
                "// repo-lint: expect(RL007) FFI probe of the driver\n\nunsafe {}\n",
                &[],
            ),
            (
                "a waiver with nothing to waive",
                "// repo-lint: expect(RL007) FFI probe of the driver\nfn a() {}\n",
                &[(Rule::Expectation, 1)],
            ),
            (
                "a rule no comment can waive",
                "// repo-lint: expect(RL001) the file is generated\nfn a() {}\n",
                &[(Rule::Expectation, 1)],
            ),
            (
                "a reason that is too short still waives",
                "// repo-lint: expect(RL007) short\nunsafe {}\n",
                &[(Rule::Expectation, 1)],
            ),
            ("a declared role suffix", "struct DiffManager;\n", &[(Rule::RoleSuffix, 1)]),
            ("a used role suffix", "let x: DiffManager = make();\n", &[]),
            ("a vague module", "mod utils;\n", &[(Rule::VagueModule, 1)]),
            ("forbid(warnings)", "#![forbid(warnings)]\n", &[(Rule::DenyWarnings, 1)]),
        ];
        for (name, text, expected) in cases {
            let source = Source::parse((*text).to_owned());
            let mut found: Vec<(Rule, usize)> = check_source("crates/x/src/a.rs", &source, false)
                .into_iter()
                .filter_map(|finding| Some((finding.rule, finding.line?)))
                .collect();
            found.sort();
            assert_eq!(found, *expected, "{name}");
        }
    }

    #[test]
    fn todo_markers_open_the_comment_or_carry_a_colon() {
        assert_eq!(todo_marker(" TODO handle the error"), Some("TODO"));
        assert_eq!(todo_marker("/ FIXME(owner): wrong offset"), Some("FIXME"));
        assert_eq!(todo_marker(" see the note. TODO: later"), Some("TODO"));
        assert_eq!(todo_marker(" Leave no TODO in a commit."), None);
        assert_eq!(todo_marker(" TODOS are tracked elsewhere"), None);
    }

    #[test]
    fn platform_paths_are_platform_directories_or_files() {
        assert!(is_platform_path("crates/cv-base/src/platform/windows/caption.rs"));
        assert!(is_platform_path("crates/cv-shell/src/browser/platform/windows.rs"));
        assert!(is_platform_path("crates/review-store/src/platform.rs"));
        assert!(!is_platform_path("crates/cv-shell/src/platform_bar.rs"));
    }

    #[test]
    fn only_the_apps_shipped_start_up_reads_the_motion_setting() {
        let text = "fn start(ctx: &Context) {\n    motion::install(ctx);\n}\n\n#[cfg(test)]\n\
            mod tests {\n    fn harness() { theme::motion::install(ctx); }\n}\n";
        let source = Source::parse(text.to_owned());
        assert_eq!(motion_install_lines(&source), [2, 7]);
        let lines = |path: &str, file_is_test: bool| {
            let mut findings = Vec::new();
            motion_install(path, &source, file_is_test, &mut findings);
            findings.iter().filter_map(|finding| finding.line).collect::<Vec<_>>()
        };
        assert_eq!(lines(MOTION_START_UP, false), [7], "a test in the start-up file is flagged");
        assert_eq!(lines(MOTION_START_UP, true), [2, 7], "a test-only file is all test");
        assert_eq!(lines("crates/cv-pr-diff/src/testing.rs", false), [2, 7]);

        let pinned =
            Source::parse("fn setup() { theme::motion::set_reduced(ctx, false); }\n".into());
        assert_eq!(motion_install_lines(&pinned), [0_usize; 0]);
        let defined =
            Source::parse("/// See motion::install.\npub fn install(ctx: &Context) {}\n".into());
        assert_eq!(
            motion_install_lines(&defined),
            [0_usize; 0],
            "the definition and docs are no call"
        );
    }

    #[test]
    fn test_code_reads_no_clock_and_waits_for_no_while() {
        let text = "fn shipped() { thread::sleep(x); rx.recv_timeout(x); }\n#[cfg(test)]\n\
            mod tests {\n    fn a() { std::thread::sleep(x); }\n    fn b() { rx.recv_timeout(x); }\n\
            fn c() { tokio::time::timeout(x, y); Instant::now(); }\n\
            fn d() { clock::origin(); time.now(); }\n}\n";
        let lines = |text: &str, file_is_test: bool| {
            let mut findings = Vec::new();
            let source = Source::parse(text.to_owned());
            test_clock("crates/x/src/a.rs", &source, file_is_test, &mut findings);
            let mut lines: Vec<_> = findings.iter().filter_map(|finding| finding.line).collect();
            lines.sort_unstable();
            lines
        };
        assert_eq!(lines(text, false), [4, 5, 6, 6]);
        assert_eq!(lines(text, true), [1, 1, 4, 5, 6, 6], "a test-only file is all test");
        let mixed = "#[tokio::test(start_paused = true)] async fn a() { if x { time::sleep(x); } Instant::now(); std::time::Instant::now(); thread::park_timeout(x); }
\
            #[tokio::test] async fn b() { time::interval_at(x, y); }
\
            #[tokio::test(start_paused = false)] async fn c() { tokio::time::timeout(x,y); }
\
            fn d() { clock::system_now(); }
\
            use tokio::time::{sleep, timeout};
\
            use review_core::clock::{now, system_now};";
        assert_eq!(lines(mixed, true), [1, 1, 2, 3, 4, 5, 5, 6, 6]);
    }

    #[test]
    fn app_source_is_the_bin_and_the_ui_crates_without_the_test_kit() {
        assert!(is_app_source("crates/review-app/src/app.rs"));
        assert!(is_app_source("crates/cv-pr-diff/src/diff_view.rs"));
        assert!(is_app_source("crates/cv-base/src/platform/heap.rs"));
        assert!(!is_app_source("crates/cv-testkit/src/lib.rs"));
        assert!(!is_app_source("crates/cv-base/examples/frame_pacing.rs"));
        assert!(!is_app_source("crates/review-core/src/lib.rs"));
        assert!(!is_app_source("crates/cv-runtime"));
    }
}
