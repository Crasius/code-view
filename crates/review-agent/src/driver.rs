//! One session's loop, shared by both CLIs: start the process, hand questions to the protocol one
//! turn at a time, turn its stdout lines into events and its replies into stdin lines, and close.
//! What differs per CLI (the launch, the messages, the stream format) sits behind [`Protocol`].
//!
//! A CLI that writes nothing while a turn or the handshake is open is not ended: the loop says so
//! with [`AgentEvent::Silent`] after [`SILENCE`]'s first notice time and again at its interval,
//! and with [`AgentEvent::Heard`] at the next line. Any stdout line counts as output.
//!
//! A request the CLI puts to the user waits for the user, not for the CLI: while one is open
//! ([`Protocol::open_asks`]) no silence is told, and the user's answer starts the quiet time over
//! as a sent prompt does, so a card answered after a long wait does not report a silence at once.
//! When the process ends, every request still open ends with it ([`AgentEvent::AskEnded`]), before
//! [`AgentEvent::Closed`].

use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::Duration;

use serde_json::Value;
use tokio::process::Command as ProcessCommand;
use tokio::sync::mpsc;
// Tokio's clock, the one the notice timer runs on: the seconds a notice tells are measured on it.
use tokio::time::Instant;

use crate::process::{AgentProcess, EXIT_GRACE};
use crate::session::Command;
use crate::{AgentError, AgentEvent, AgentKind, AskAnswer, SessionConfig, claude, codex};

/// What one stdout line of the CLI leads to.
#[derive(Debug, Default)]
pub(crate) struct Reaction {
    pub(crate) events: Vec<AgentEvent>,
    /// Lines for the CLI's stdin: answers to its requests, the next step of a handshake.
    pub(crate) send: Vec<Value>,
    /// The session cannot go on (for example the CLI is not signed in); end the process.
    pub(crate) close: bool,
}

/// One CLI's machine protocol over JSON lines.
pub(crate) trait Protocol: Send {
    /// What to send right after the process started.
    fn opening(&mut self) -> Vec<Value>;
    /// True when a question may go now: the session is set up and no turn runs.
    fn is_ready(&self) -> bool;
    /// The lines that ask `text` as the next turn.
    fn prompt(&mut self, text: &str) -> Vec<Value>;
    /// The lines that stop the running turn; none when no turn runs.
    fn interrupt(&mut self) -> Vec<Value>;
    fn read(&mut self, line: &str) -> Reaction;
    /// The lines that give the user's `answer` to the open request `id`; none for a request this
    /// protocol does not hold open. (Not `answer`: Codex's protocol has an inherent method of that
    /// name for the server's answers.)
    fn answer_ask(&mut self, _id: &str, _answer: &AskAnswer) -> Vec<Value> {
        Vec::new()
    }
    /// How many requests wait for the user's answer.
    fn open_asks(&self) -> usize {
        0
    }
    /// The ids of the requests still open, which the end of the process ends; none are open after.
    fn take_open_asks(&mut self) -> Vec<String> {
        Vec::new()
    }
}

/// Joins a turn's separate text blocks (Claude's text between tool calls, Codex's agent messages)
/// into one answer, with a blank line between two blocks.
#[derive(Debug, Default)]
pub(crate) struct AnswerText {
    flow: TextFlow,
}

#[derive(Debug, Default, PartialEq, Eq)]
enum TextFlow {
    #[default]
    Empty,
    /// Text was shown; more text of the same block continues it.
    InBlock,
    /// Text was shown and its block ended; the next text starts a paragraph.
    BlockEnded,
}

impl AnswerText {
    /// A new text block begins.
    pub(crate) fn new_block(&mut self) {
        if self.flow == TextFlow::InBlock {
            self.flow = TextFlow::BlockEnded;
        }
    }

    pub(crate) fn push(&mut self, text: &str, events: &mut Vec<AgentEvent>) {
        if text.is_empty() {
            return;
        }
        if self.flow == TextFlow::BlockEnded {
            events.push(AgentEvent::Text("\n\n".to_owned()));
        }
        self.flow = TextFlow::InBlock;
        events.push(AgentEvent::Text(text.to_owned()));
    }
}

/// A CLI process to start and the protocol to speak with it.
pub(crate) struct Launch {
    pub(crate) command: ProcessCommand,
    pub(crate) protocol: Box<dyn Protocol>,
    /// A file that only lives as long as the session (Claude's brief).
    pub(crate) temporary_file: Option<PathBuf>,
}

/// When the loop tells that the CLI is silent: `first` after its last line, then every `every`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Notice {
    pub(crate) first: Duration,
    pub(crate) every: Duration,
}

/// 45 s without a line before the first notice, then one every 15 s: both our own budgets, not a
/// limit of either CLI.
pub(crate) const SILENCE: Notice =
    Notice { first: Duration::from_secs(45), every: Duration::from_secs(15) };

/// When the CLI last wrote (or the last prompt went out), and how many notices went out since.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Quiet {
    since: Instant,
    told: u32,
}

impl Quiet {
    fn new(now: Instant) -> Self {
        Self { since: now, told: 0 }
    }

    /// The time of the next notice: `first` after `since` for the first, then every `every`.
    fn due(&self, notice: Notice) -> Instant {
        self.since + notice.first + notice.every * self.told
    }

    /// Counts a notice; returns the whole seconds since `since`.
    fn tell(&mut self, now: Instant) -> u64 {
        self.told = self.told.saturating_add(1);
        now.saturating_duration_since(self.since).as_secs()
    }

    /// The CLI wrote at `now`: starts over. True when a notice was out.
    fn heard(&mut self, now: Instant) -> bool {
        let was_told = self.told > 0;
        *self = Self::new(now);
        was_told
    }
}

/// Why the conversation loop ended.
#[derive(PartialEq, Eq)]
enum End {
    /// The [`crate::Session`] was dropped.
    Owner,
    /// The protocol gave up; it reported why.
    Protocol,
    /// The process closed its output or its input on its own.
    Process,
}

pub(crate) async fn run(
    config: SessionConfig,
    commands: mpsc::UnboundedReceiver<Command>,
    events: mpsc::UnboundedSender<AgentEvent>,
) {
    let launch = match config.cli.kind {
        AgentKind::Claude => claude::launch(&config).await,
        AgentKind::Codex => Ok(codex::launch(&config)),
    };
    let emit = |event: AgentEvent| {
        // The owner may have dropped the receiver; the session then just runs down.
        let _receiver_may_be_gone = events.send(event);
    };
    match launch {
        Ok(Launch { command, mut protocol, temporary_file }) => {
            match AgentProcess::spawn(command) {
                Ok(process) => {
                    converse(process, protocol.as_mut(), commands, SILENCE, &emit).await;
                }
                Err(error) => emit(AgentEvent::Failed(error)),
            }
            if let Some(file) = temporary_file {
                // A leftover brief in the temp folder harms nothing; the next start writes anew.
                let _removal_is_best_effort = tokio::fs::remove_file(file).await;
            }
        }
        Err(error) => emit(AgentEvent::Failed(error)),
    }
    emit(AgentEvent::Closed);
}

async fn converse(
    mut process: AgentProcess,
    protocol: &mut dyn Protocol,
    mut commands: mpsc::UnboundedReceiver<Command>,
    notice: Notice,
    emit: &impl Fn(AgentEvent),
) {
    let mut queued: VecDeque<String> = VecDeque::new();
    let mut quiet = Quiet::new(Instant::now());
    let mut end = send_all(&mut process, protocol.opening()).await;
    while end.is_none() {
        let ready = protocol.is_ready();
        if ready && let Some(prompt) = queued.pop_front() {
            quiet = Quiet::new(Instant::now());
            end = send_all(&mut process, protocol.prompt(&prompt)).await;
            continue;
        }
        // A request open for the user is no silence of the CLI.
        let may_be_silent = !ready && protocol.open_asks() == 0;
        tokio::select! {
            () = tokio::time::sleep_until(quiet.due(notice)), if may_be_silent => {
                emit(AgentEvent::Silent { seconds: quiet.tell(Instant::now()) });
            },
            command = commands.recv() => match command {
                None => end = Some(End::Owner),
                Some(Command::Prompt(prompt)) => queued.push_back(prompt),
                Some(Command::Interrupt) => end = send_all(&mut process, protocol.interrupt()).await,
                Some(Command::Answer { id, answer }) => {
                    quiet = Quiet::new(Instant::now());
                    end = send_all(&mut process, protocol.answer_ask(&id, &answer)).await;
                }
            },
            line = process.next_line() => {
                let Some(line) = line else {
                    end = Some(End::Process);
                    continue;
                };
                if quiet.heard(Instant::now()) {
                    emit(AgentEvent::Heard);
                }
                let reaction = protocol.read(&line);
                reaction.events.into_iter().for_each(emit);
                end = send_all(&mut process, reaction.send).await;
                if reaction.close && end.is_none() {
                    end = Some(End::Protocol);
                }
            }
        }
    }
    let (code, stderr_tail) = process.finish(EXIT_GRACE).await;
    for id in protocol.take_open_asks() {
        emit(AgentEvent::AskEnded { id });
    }
    if end == Some(End::Process) {
        emit(AgentEvent::Failed(AgentError::Exited { code, stderr_tail }));
    }
}

/// Sends `messages` in order; a write that fails means the process is gone.
async fn send_all(process: &mut AgentProcess, messages: Vec<Value>) -> Option<End> {
    for message in messages {
        if process.send(&message).await.is_err() {
            return Some(End::Process);
        }
    }
    None
}

/// The timing tests run on tokio's paused clock (`start_paused`) and move it with `advance` only.
/// They never wait for the paused clock to move by itself, because it does not do so alike
/// everywhere: on Windows tokio reads the CLI's pipes on blocking threads, which keeps the clock
/// still while the CLI lives, and on Unix the clock jumps to the next timer whenever the runtime
/// idles, also while the real CLI works. So a test advances only once the loop waits again
/// (`Script::settled`), and the part of a test that needs the CLI's answer runs on real time
/// (`time::resume`), as do the tests that need the CLI to answer or to exit.
/// `join!(biased; session, check)` polls the session first: it takes a question sent before the
/// join before the check moves the clock. A paused test ends its session by dropping the
/// commands; on Unix the clock then skips the exit grace and kills the CLI, which ends nothing the
/// test checks, because the owner ended the session. Since a timer on the paused clock may never
/// fire on Windows, each paused session runs `within_wait`, a limit on real time.
#[cfg(test)]
mod tests {
    use std::sync::mpsc::RecvTimeoutError;
    use std::time::Duration;

    use serde_json::{Value, json};
    use tokio::sync::{mpsc, oneshot};
    use tokio::time::{Instant, advance};

    use super::{Notice, Protocol, Quiet, Reaction, converse};
    use crate::process::{AgentProcess, Env, command};
    use crate::session::Command;
    use crate::{AgentEvent, AskAnswer};

    /// Far above what a session needs on real time; a hang fails instead of blocking the run. On
    /// the paused clock `next` ends a wait only where the clock moves by itself (Unix), so
    /// `within_wait` holds a paused session to it on real time.
    const WAIT: Duration = Duration::from_secs(30);

    /// No events.
    const NONE: [AgentEvent; 0] = [];

    /// Far past every notice time of the tests: the paused clock skips it at no cost.
    const HOUR: Duration = Duration::from_secs(3600);

    fn secs(seconds: u64) -> Duration {
        Duration::from_secs(seconds)
    }

    /// A notice of the tests' own: 40 s, then every 10 s.
    const NOTICE: Notice =
        Notice { first: Duration::from_secs(40), every: Duration::from_secs(10) };

    #[test]
    fn the_first_notice_comes_after_its_own_time_and_the_next_ones_at_the_interval() {
        let start = Instant::now();
        let mut quiet = Quiet::new(start);
        assert_eq!(quiet.due(NOTICE), start + secs(40));
        assert_eq!(quiet.tell(start + secs(40)), 40);
        assert_eq!(quiet.due(NOTICE), start + secs(50));
        assert_eq!(quiet.tell(start + Duration::from_millis(50_700)), 50, "whole seconds");
        assert_eq!(quiet.due(NOTICE), start + secs(60));
    }

    #[test]
    fn a_line_starts_the_quiet_over_and_says_whether_a_notice_was_out() {
        let start = Instant::now();
        let mut quiet = Quiet::new(start);
        assert!(!quiet.heard(start + secs(10)), "no notice was out");
        assert_eq!(quiet.due(NOTICE), start + secs(50));
        quiet.tell(start + secs(50));
        assert!(quiet.heard(start + secs(70)));
        assert_eq!(quiet, Quiet::new(start + secs(70)));
        assert!(!quiet.heard(start + secs(71)), "Heard once per silence");
    }

    /// A protocol that takes one question and is never ready again; its interrupt is one line. It
    /// holds the requests in `open` open for the user, answers each with one line unless
    /// `answers_unsent`, and tells every line it reads back as text.
    #[derive(Default)]
    struct Script {
        asked: bool,
        open: Vec<String>,
        answers_unsent: bool,
        /// Told each time the loop looks for its next step after the question went out: the lines
        /// of its last step are written, and it waits next.
        settled: Option<mpsc::UnboundedSender<()>>,
    }

    impl Script {
        fn asking(id: &str) -> Self {
            Self { open: vec![id.to_owned()], ..Self::default() }
        }

        /// `self` with its `settled` channel.
        fn settling(self) -> (Self, mpsc::UnboundedReceiver<()>) {
            let (settled, settled_rx) = mpsc::unbounded_channel();
            (Self { settled: Some(settled), ..self }, settled_rx)
        }
    }

    impl Protocol for Script {
        fn opening(&mut self) -> Vec<Value> {
            Vec::new()
        }

        fn is_ready(&self) -> bool {
            if self.asked
                && let Some(settled) = &self.settled
            {
                // The test may be done listening.
                let _check_may_be_over = settled.send(());
            }
            !self.asked
        }

        fn prompt(&mut self, text: &str) -> Vec<Value> {
            self.asked = true;
            vec![json!({"ask": text})]
        }

        fn interrupt(&mut self) -> Vec<Value> {
            vec![json!({"stop": true})]
        }

        fn read(&mut self, line: &str) -> Reaction {
            Reaction { events: vec![AgentEvent::Text(line.to_owned())], ..Reaction::default() }
        }

        fn answer_ask(&mut self, id: &str, answer: &AskAnswer) -> Vec<Value> {
            self.open.retain(|open| open != id);
            if self.answers_unsent {
                return Vec::new();
            }
            vec![json!({"answer": id, "allow": *answer == AskAnswer::Allow})]
        }

        fn open_asks(&self) -> usize {
            self.open.len()
        }

        fn take_open_asks(&mut self) -> Vec<String> {
            std::mem::take(&mut self.open)
        }
    }

    /// A CLI that reads its input and writes nothing until its second line, which it writes back.
    fn echo_of_the_second_line() -> AgentProcess {
        let (program, args) = if cfg!(windows) {
            let script = "$null = [Console]::In.ReadLine(); $line = [Console]::In.ReadLine(); \
                          [Console]::Out.WriteLine($line); [Console]::Out.Flush(); \
                          $null = [Console]::In.ReadToEnd()";
            ("powershell", ["-NoProfile", "-NonInteractive", "-Command", script].to_vec())
        } else {
            ("sh", ["-c", "read first; read second; echo \"$second\"; cat > /dev/null"].to_vec())
        };
        let command =
            command(program.as_ref(), args, &std::env::temp_dir(), Env::WithoutHostTokens);
        AgentProcess::spawn(command).expect("the shell starts")
    }

    async fn next(events: &mut mpsc::UnboundedReceiver<AgentEvent>) -> AgentEvent {
        let event = tokio::time::timeout(WAIT, events.recv()).await.expect("an event in time");
        event.expect("the loop runs while the test holds the session")
    }

    /// The events the loop sent so far, without waiting for more.
    fn sent(events: &mut mpsc::UnboundedReceiver<AgentEvent>) -> Vec<AgentEvent> {
        std::iter::from_fn(|| events.try_recv().ok()).collect()
    }

    /// Waits until the loop took its last step and waits again (`Script::settled`).
    async fn settled(settled: &mut mpsc::UnboundedReceiver<()>) {
        settled.recv().await.expect("the loop runs while the test holds the session");
    }

    /// Runs `work`, a paused session with its check, and fails it once it runs past [`WAIT`] of
    /// real time. A timer on the paused clock cannot do that: on Windows tokio reads the CLI's
    /// pipes on blocking threads, and the clock stands still while one of them reads.
    async fn within_wait<T>(work: impl Future<Output = T>) -> T {
        let (alarm, alarm_rx) = oneshot::channel();
        let (done, waiting) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            if waiting.recv_timeout(WAIT) == Err(RecvTimeoutError::Timeout) {
                let _test_may_be_over = alarm.send(());
            }
        });
        let output = tokio::select! {
            biased;
            output = work => output,
            Ok(()) = alarm_rx => panic!("the session took no step for {WAIT:?} of real time"),
        };
        // Calls the alarm off.
        drop(done);
        output
    }

    /// Exact notice times on the paused clock; the CLI's line that ends the silence comes on real
    /// time, because the real CLI has to write it.
    #[tokio::test(start_paused = true)]
    async fn a_silent_cli_is_told_about_and_heard_again_without_ending_the_session() {
        let (commands, command_rx) = mpsc::unbounded_channel();
        let (events, mut event_rx) = mpsc::unbounded_channel();
        let emit = |event: AgentEvent| {
            let _receiver_outlives_the_loop = events.send(event);
        };
        let (mut protocol, mut settled_rx) = Script::default().settling();
        commands.send(Command::Prompt("Why?".to_owned())).expect("the loop runs");
        let session = converse(echo_of_the_second_line(), &mut protocol, command_rx, NOTICE, &emit);
        let check = async move {
            settled(&mut settled_rx).await;
            advance(secs(39)).await;
            assert_eq!(sent(&mut event_rx), NONE, "quiet for less than the first notice time");
            advance(secs(1)).await;
            assert_eq!(next(&mut event_rx).await, AgentEvent::Silent { seconds: 40 });
            advance(secs(9)).await;
            assert_eq!(sent(&mut event_rx), NONE, "one notice per interval");
            advance(secs(1)).await;
            assert_eq!(next(&mut event_rx).await, AgentEvent::Silent { seconds: 50 }, "repeats");
            tokio::time::resume();
            commands.send(Command::Interrupt).expect("the session is still open");
            let mut event = next(&mut event_rx).await;
            // Real time from here: a machine slower than the interval may tell once more.
            while matches!(event, AgentEvent::Silent { .. }) {
                event = next(&mut event_rx).await;
            }
            assert_eq!(event, AgentEvent::Heard, "the CLI's line");
            drop(commands);
        };
        within_wait(async { tokio::join!(biased; session, check) }).await;
    }

    #[tokio::test(start_paused = true)]
    async fn an_idle_session_is_never_told_about() {
        let (commands, command_rx) = mpsc::unbounded_channel::<Command>();
        let (events, mut event_rx) = mpsc::unbounded_channel();
        let emit = |event: AgentEvent| {
            let _receiver_outlives_the_loop = events.send(event);
        };
        let mut protocol = Script::default();
        let session = converse(echo_of_the_second_line(), &mut protocol, command_rx, NOTICE, &emit);
        let check = async move {
            advance(HOUR).await;
            drop(commands);
        };
        within_wait(async { tokio::join!(biased; session, check) }).await;
        assert_eq!(sent(&mut event_rx), NONE, "no turn is open, so no notice");
    }

    fn allow(id: &str) -> Command {
        Command::Answer { id: id.to_owned(), answer: AskAnswer::Allow }
    }

    /// A turn that waits for the user's answer is not silent, however long the user takes.
    #[tokio::test(start_paused = true)]
    async fn an_open_request_is_never_told_about_as_silence() {
        let (commands, command_rx) = mpsc::unbounded_channel();
        let (events, mut event_rx) = mpsc::unbounded_channel();
        let emit = |event: AgentEvent| {
            let _receiver_outlives_the_loop = events.send(event);
        };
        let (mut protocol, mut settled_rx) = Script::asking("r1").settling();
        commands.send(Command::Prompt("Why?".to_owned())).expect("the loop runs");
        let session = converse(echo_of_the_second_line(), &mut protocol, command_rx, NOTICE, &emit);
        let check = async move {
            settled(&mut settled_rx).await;
            advance(HOUR).await;
            drop(commands);
        };
        within_wait(async { tokio::join!(biased; session, check) }).await;
        let ended = AgentEvent::AskEnded { id: "r1".to_owned() };
        assert_eq!(sent(&mut event_rx), [ended], "the request waits for the user, then ends");
    }

    /// The answer starts the quiet time over: a request answered after longer than the silence
    /// time tells no silence at once, only once the CLI is quiet for that time after the answer.
    /// The CLI hears nothing of the answer, so only the answer itself can start the time over.
    #[tokio::test(start_paused = true)]
    async fn a_late_answer_starts_the_quiet_time_over() {
        let (commands, command_rx) = mpsc::unbounded_channel();
        let (events, mut event_rx) = mpsc::unbounded_channel();
        let emit = |event: AgentEvent| {
            let _receiver_outlives_the_loop = events.send(event);
        };
        let script = Script { answers_unsent: true, ..Script::asking("r1") };
        let (mut protocol, mut settled_rx) = script.settling();
        commands.send(Command::Prompt("Why?".to_owned())).expect("the loop runs");
        let session = converse(echo_of_the_second_line(), &mut protocol, command_rx, NOTICE, &emit);
        let check = async move {
            settled(&mut settled_rx).await;
            advance(HOUR).await;
            assert_eq!(sent(&mut event_rx), NONE, "nothing while the request is open");
            let answered = Instant::now();
            commands.send(allow("r1")).expect("the session is still open");
            settled(&mut settled_rx).await;
            advance(secs(39)).await;
            assert_eq!(sent(&mut event_rx), NONE, "no silence right after the answer");
            advance(secs(1)).await;
            assert_eq!(next(&mut event_rx).await, AgentEvent::Silent { seconds: 40 });
            assert_eq!(answered.elapsed(), secs(40), "the quiet time counts from the answer");
            drop(commands);
        };
        within_wait(async { tokio::join!(biased; session, check) }).await;
    }

    /// The user's answer goes to the CLI as the protocol's lines. Real time: the real CLI writes
    /// the line back, and no notice time is reached meanwhile.
    #[tokio::test]
    async fn an_answer_writes_the_protocols_lines() {
        let (commands, command_rx) = mpsc::unbounded_channel();
        let (events, mut event_rx) = mpsc::unbounded_channel();
        let emit = |event: AgentEvent| {
            let _receiver_outlives_the_loop = events.send(event);
        };
        let mut protocol = Script::asking("r1");
        let session = converse(echo_of_the_second_line(), &mut protocol, command_rx, NOTICE, &emit);
        let check = async move {
            commands.send(Command::Prompt("Why?".to_owned())).expect("the loop runs");
            commands.send(allow("r1")).expect("the loop runs");
            let echoed = AgentEvent::Text(json!({"answer": "r1", "allow": true}).to_string());
            assert_eq!(next(&mut event_rx).await, echoed, "the answer's line reached the CLI");
            drop(commands);
        };
        tokio::join!(session, check);
        assert_eq!(protocol.open_asks(), 0, "answered");
    }

    /// The end of the session ends the requests still open, so no card waits for a gone process.
    /// Real time: the test waits for no notice and no grace, only for the CLI to exit once its
    /// input closes, so the paused clock would gain it nothing.
    #[tokio::test]
    async fn the_end_of_the_session_ends_its_open_requests() {
        let (commands, command_rx) = mpsc::unbounded_channel::<Command>();
        let (events, mut event_rx) = mpsc::unbounded_channel();
        let emit = |event: AgentEvent| {
            let _receiver_outlives_the_loop = events.send(event);
        };
        let mut protocol = Script::asking("r1");
        let session = converse(echo_of_the_second_line(), &mut protocol, command_rx, NOTICE, &emit);
        drop(commands);
        session.await;
        assert_eq!(next(&mut event_rx).await, AgentEvent::AskEnded { id: "r1".to_owned() });
        assert_eq!(protocol.open_asks(), 0);
    }
}
