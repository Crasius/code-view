use std::path::PathBuf;

use tokio::sync::mpsc;

use crate::{
    AccessMode, AgentCli, AgentError, Ask, AskAnswer, StepKind, StepOutcome, StepOutput, ToolInput,
};

/// Longest tool detail the chat shows.
const DETAIL_CHARS: usize = 160;

/// What a session starts with.
#[derive(Debug, Clone)]
pub struct SessionConfig {
    pub cli: AgentCli,
    /// Model and effort; [`crate::resolve_model`] picks them.
    pub pick: crate::ModelPick,
    /// The checkout the agent reads: the pull request's head commit, detached.
    pub workdir: PathBuf,
    /// The pull request brief (title, description, changed files, threads, checks), appended to
    /// the CLI's own system prompt.
    pub brief: String,
    /// A session id from an earlier run of the same conversation, to continue it.
    pub resume: Option<String>,
    /// How much the CLI may do in the checkout.
    pub access: AccessMode,
}

/// One tool call the agent started, as a step of the chat's activity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolStep {
    /// The CLI's id of the call, which its [`AgentEvent::ToolDone`] names.
    pub id: String,
    /// The tool's name as the CLI reports it ("Read", "Grep", "commandExecution", ...).
    pub tool: String,
    pub kind: StepKind,
    /// What it worked on: a path, a pattern or a command line.
    pub detail: String,
    /// The whole of what the call was given, as far as the CLI's reader knows it.
    pub input: ToolInput,
    /// The id of the sub-agent's call ([`StepKind::Agent`]) this call was made under; `None` for
    /// the main agent's own calls.
    pub parent: Option<String>,
}

impl ToolStep {
    /// The step with the first line of `detail`, at most 160 characters of it; no
    /// input known, and the main agent's own.
    pub fn new(id: String, tool: String, kind: StepKind, detail: &str) -> Self {
        let first = detail.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("");
        let mut short: String = first.chars().take(DETAIL_CHARS).collect();
        if first.chars().count() > DETAIL_CHARS {
            short.push('…');
        }
        Self { id, tool, kind, detail: short, input: ToolInput::None, parent: None }
    }

    /// The step with the whole of its `input`.
    #[must_use]
    pub fn with_input(self, input: ToolInput) -> Self {
        Self { input, ..self }
    }

    /// The step as a call of the sub-agent whose own call is `parent`.
    #[must_use]
    pub fn under(self, parent: &str) -> Self {
        Self { parent: Some(parent.to_owned()), ..self }
    }
}

/// Token counts of one turn, as the CLI reports them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

/// What the agent did, in order.
///
/// A turn ends with [`AgentEvent::TurnDone`], also after it failed ([`AgentEvent::Failed`] comes
/// first) or was interrupted. A failure of the whole session (the CLI is not signed in at the
/// start, the process could not start or died) ends with [`AgentEvent::Closed`] instead.
/// [`AgentEvent::Retrying`], [`AgentEvent::Silent`] and [`AgentEvent::Heard`] only say why a
/// turn shows no progress; none of them ends a turn. A request of the CLI ([`AgentEvent::Asks`])
/// stays open until the user answers it ([`Session::answer`]) or [`AgentEvent::AskEnded`] ends it;
/// the end of the process ends every open request before [`AgentEvent::Closed`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentEvent {
    /// The CLI is ready: its session id (to continue it later) and the model that answers. Once
    /// per session; Claude reports it with its answer to the first question.
    Started { session_id: String, model: String },
    /// More answer text, to append to the current answer.
    Text(String),
    /// The model thinks: a thinking block began (empty text) or more of its text came. A CLI or
    /// model that keeps its thinking to itself sends the block without text, or nothing.
    Thinking(String),
    /// The thinking block ended.
    ThinkingDone,
    /// A tool call started.
    Tool(ToolStep),
    /// The tool call `id` ([`ToolStep::id`]) finished.
    ToolDone { id: String, outcome: StepOutcome },
    /// The CLI retries its request (attempt `attempt` of `of`, the next in `delay_ms`, as far as
    /// the CLI says), for `reason` in its own words; the turn goes on.
    Retrying { attempt: Option<u32>, of: Option<u32>, delay_ms: Option<u64>, reason: String },
    /// The CLI wrote nothing for `seconds` while an answer or the handshake is open.
    Silent { seconds: u64 },
    /// The CLI wrote again after a [`AgentEvent::Silent`].
    Heard,
    /// The turn is complete; the next prompt may go.
    TurnDone(Usage),
    /// The turn or the session failed.
    Failed(AgentError),
    /// The process is gone; the session takes no more prompts.
    Closed,
    /// What the tool call `id` gave back; comes before its [`AgentEvent::ToolDone`].
    Output { id: String, output: StepOutput },
    /// The CLI refused the tool call `id`, for `reason` in its own words; the call's
    /// [`AgentEvent::ToolDone`] (failed) still follows.
    Refused { id: String, reason: String },
    /// Something the user must see that is no tool call: a request Code View cannot answer, a CLI
    /// that runs in another mode than asked. `text` says it; `detail` is the CLI's own data.
    Notice { id: String, text: String, detail: String },
    /// The CLI asks the user something and waits for the answer.
    Asks(Ask),
    /// The request `id` is no longer open: withdrawn, resolved elsewhere, or the process ended.
    AskEnded { id: String },
}

pub(crate) enum Command {
    Prompt(String),
    Interrupt,
    /// The user's answer to the open request `id`.
    Answer {
        id: String,
        answer: AskAnswer,
    },
}

/// A running conversation with one CLI process. Dropping it ends the process.
pub struct Session {
    commands: mpsc::UnboundedSender<Command>,
}

impl Session {
    /// Starts the CLI for `config` on the current tokio runtime. Events arrive on the receiver
    /// until [`AgentEvent::Closed`]; a process that cannot start reports
    /// [`AgentError::Spawn`] there. Errors here only without a tokio runtime.
    ///
    /// Questions asked while a turn runs wait for it; [`Session::interrupt`] stops the running
    /// turn and leaves the waiting questions queued.
    pub fn start(
        config: SessionConfig,
    ) -> Result<(Self, mpsc::UnboundedReceiver<AgentEvent>), AgentError> {
        let runtime = tokio::runtime::Handle::try_current()
            .map_err(|error| AgentError::Spawn(format!("no async runtime: {error}")))?;
        let (commands, command_rx) = mpsc::unbounded_channel();
        let (events, event_rx) = mpsc::unbounded_channel();
        runtime.spawn(crate::driver::run(config, command_rx, events));
        Ok((Self { commands }, event_rx))
    }

    /// Sends the user's next question. Ignored once the session is closed.
    pub fn ask(&self, prompt: impl Into<String>) {
        // A closed session reports Closed on its event stream; nothing more to do here.
        let _sent = self.commands.send(Command::Prompt(prompt.into()));
    }

    /// Stops the current turn; the session stays open for the next question.
    pub fn interrupt(&self) {
        let _sent = self.commands.send(Command::Interrupt);
    }

    /// Answers the CLI's open request `id`; only sends, never waits. Ignored once the session is
    /// closed or the request ended.
    pub fn answer(&self, id: &str, answer: AskAnswer) {
        let _sent = self.commands.send(Command::Answer { id: id.to_owned(), answer });
    }

    /// A session without a process for the app's walkthroughs: the returned [`FakeAgent`] sees
    /// every prompt and plays events back.
    #[cfg(feature = "test-support")]
    pub fn fake() -> (Self, mpsc::UnboundedReceiver<AgentEvent>, FakeAgent) {
        let (commands, command_rx) = mpsc::unbounded_channel();
        let (events, event_rx) = mpsc::unbounded_channel();
        let agent =
            FakeAgent { commands: command_rx, events, prompts: Vec::new(), answers: Vec::new() };
        (Self { commands }, event_rx, agent)
    }
}

/// The other end of [`Session::fake`]. The session's commands arrive on one channel; each kind has
/// its own buffer here, so taking the prompts never loses an answer, and the other way round.
#[cfg(feature = "test-support")]
pub struct FakeAgent {
    commands: mpsc::UnboundedReceiver<Command>,
    events: mpsc::UnboundedSender<AgentEvent>,
    /// Prompts and interrupts received and not yet taken.
    prompts: Vec<Option<String>>,
    /// Answers received and not yet taken.
    answers: Vec<(String, AskAnswer)>,
}

#[cfg(feature = "test-support")]
impl FakeAgent {
    /// The prompts asked so far and not yet taken; interrupts show as `None`.
    pub fn take_prompts(&mut self) -> Vec<Option<String>> {
        self.receive();
        std::mem::take(&mut self.prompts)
    }

    /// The answers to requests given so far and not yet taken, each with its request's id.
    pub fn take_answers(&mut self) -> Vec<(String, AskAnswer)> {
        self.receive();
        std::mem::take(&mut self.answers)
    }

    /// Moves the commands that arrived into their buffers.
    fn receive(&mut self) {
        while let Ok(command) = self.commands.try_recv() {
            match command {
                Command::Prompt(prompt) => self.prompts.push(Some(prompt)),
                Command::Interrupt => self.prompts.push(None),
                Command::Answer { id, answer } => self.answers.push((id, answer)),
            }
        }
    }

    pub fn emit(&self, event: AgentEvent) {
        let _sent = self.events.send(event);
    }
}
