//! The pull request assistant: questions about the pull request, answered by the user's own,
//! signed-in Claude Code or Codex CLI (`review-agent`), reading a detached checkout of the head.
//!
//! A card at the end of the Overview's side column (below Reviewers, Labels and Linked), which
//! Alt+A or its expand button widens into a full-height panel; the conversation is the same in
//! both. One conversation per pull request and agent, kept across restarts
//! ([`review_store::AssistantChats`], written on the background by `transcript::saver`); the next
//! question continues the CLI's own session.
//!
//! A question walks through: checkout of the head (`checkout`, under the cache folder) → the
//! CLI found and its models listed ([`cv_services::agents`]) → a session started with the
//! pull request's `brief` → the answer streaming in (`transcript`). Each step runs on the
//! background (`runner`); [`Assistant::update`] advances them every frame on every tab, so an
//! answer keeps arriving while the Files tab shows. A step that cannot go on (no CLI, no sign-in,
//! a usage limit, a failed checkout, a stopped agent) shows its own fix (`Block`); `flow` holds
//! how a conversation gets past a failure, a Stop that hangs and a lost resume, and how questions
//! get out: the review presets, one follow-up queued while an answer runs, and the note about the
//! pull request's state before a resumed conversation's next prompt. The conversation's model and
//! reasoning effort start from Settings and change from the chip, from the next question on.
//!
//! Answers cite code as `path:line`; [`citations`] checks each against the checkout and links the
//! ones that exist into the Files tab, where the [`mini`] chat can keep the answer beside the code.
//! The assistant never posts to the host.
//!
//! Settings can turn the assistant off: then the page shows neither card nor panel, drops every
//! request to open it, ends a running CLI ([`Assistant::turn_off`]) and starts nothing. Views
//! outside the page ask [`cv_pr_session::assistant_link::is_enabled`] before they offer it. The
//! conversations stay on disk.

#![forbid(unsafe_code)]
// RS-LINT-02: egui lays out in f32 points; its margins are i8 and its clock is f64.
#![expect(
    clippy::cast_possible_truncation,
    reason = "egui pixel math converts between f64 time, f32 points and i8 margins"
)]
#![cfg_attr(
    test,
    expect(clippy::cast_precision_loss, reason = "tests measure text widths in characters")
)]

mod actions;
mod brief;
mod checkout;
mod chip;
pub mod citations;
mod flow;
pub mod mini;
mod runner;
mod title;
mod transcript;
mod turns;
mod view;
mod wheel;

use std::time::Duration;

use cv_pr_session::session::PullRequestSession;
use cv_runtime::background::Background;
use cv_runtime::route::PullRequestKey;
use cv_runtime::toasts::ToastAction;
use cv_services::Services;
use cv_services::agents::Detection;
use review_agent::{AgentKind, ModelChoice, ModelInfo, ModelPick, SessionConfig};
use review_store::{AssistantChats, Chat, ChatQuote, TurnEnd, chats_dir};

use self::checkout::Checkout;
use self::citations::{CitedLines, links};
use self::flow::failures;
use self::flow::grace::StopGrace;
use self::flow::queue::{self, Queued};
use self::flow::resume::ResumeState;
use self::flow::state_note;
use self::runner::{Runner, RunnerEvent};
use self::transcript::Applied;
use self::transcript::saver::Saver;

pub(crate) use self::flow::failures::Block;
pub(crate) use self::title::TitleLine;
pub use self::title::card_action;
pub use self::view::{TITLE, card, card_drawn, panel};
#[cfg(any(test, feature = "test-support"))]
pub const CARD_LABEL: &str = view::CARD_LABEL;

/// What the user did in the card or panel this frame.
#[derive(Debug, Clone, PartialEq)]
enum Action {
    Ask(String),
    /// Asks the preset of [`flow::presets::PRESETS`] at this index, or queues it while an answer
    /// runs.
    AskPreset(usize),
    /// Queues the composer's text as the follow-up of the running answer.
    Queue(String),
    /// Puts the queued follow-up back into the composer.
    EditQueued,
    RemoveQueued,
    /// Asks the follow-up kept after an answer that did not finish.
    SendQueued,
    Stop,
    /// Ask the last, failed question again.
    Retry,
    SwitchAgent(AgentKind),
    SwitchModel(ModelChoice),
    /// The conversation's effort from the next start on; `None` is the model's own.
    SwitchEffort(Option<String>),
    NewConversation,
    /// Brings back the conversation "New conversation" put away.
    UndoNewConversation,
    ContinueInTerminal,
    SignIn,
    CheckAgain,
    /// Clears the block and goes on where it stopped.
    Resume,
    UpdateAgent,
    /// Moves the waiting question to the other agent's conversation and asks it there.
    AskOtherAgent(AgentKind),
    /// The conversation's model becomes the CLI's default; the waiting question goes on.
    UseCliDefaultModel,
    /// Starts a new conversation and asks the waiting question there.
    AskInNewConversation,
    /// Updates the agent's CLI in a terminal.
    UpdateCli,
    /// The conversation the CLI could not continue, in a terminal.
    OpenEarlierConversation,
    /// Hides the line about the conversation that started anew.
    DismissRestarted,
    Expand,
    Collapse,
    DropQuote,
}

pub struct Assistant {
    key: PullRequestKey,
    chats: AssistantChats,
    /// Writes [`Self::chats`] on the background.
    saver: Saver,
    chat: Chat,
    runner: Runner,
    /// The question being written, one draft for the card, the panel and the [`mini`] chat. It
    /// lives here, not on the per-agent [`Chat`]: switching agent or model or starting a new
    /// conversation keeps it; only a question that went out empties it.
    composer: String,
    /// Diff lines the next question is about.
    quote: Option<ChatQuote>,
    /// The follow-up written while an answer runs ([`flow::queue`]); like the draft, the page's.
    queued: Option<Queued>,
    /// The prompt waiting for the checkout and the session.
    pending: Option<String>,
    checkout: Option<Checkout>,
    /// "Update the agent": the head the checkout moves to before the agent is told.
    move_to: Option<String>,
    /// What the session answers with, as the CLI reported it.
    model_in_use: Option<String>,
    block: Option<Block>,
    /// What the conversation waits for, while a question waits.
    waiting: Option<&'static str>,
    is_stopping: bool,
    /// How long a Stop may wait for its turn's end.
    grace: StopGrace,
    /// What the running start resumed, and the conversation the CLI could not continue.
    resume: ResumeState,
    is_expanded: bool,
    focus_composer: bool,
    /// The conversation "New conversation" put away, until the next question goes out.
    previous: Option<Chat>,
    /// Whether the card's conversation takes the mouse wheel.
    wheel: wheel::CardWheel,
    links: links::LinkedAnswers,
    /// Resolves the answers' citation links.
    resolver: links::Links,
    /// The answer kept beside the code over the Files tab.
    mini: mini::MiniChat,
}

impl Assistant {
    /// The conversation kept for `key`, or a new one with the default agent and model.
    pub fn new(key: &PullRequestKey, services: &mut Services) -> Self {
        let chats = AssistantChats::load(&chats_dir(&services.paths), &key.storage_key())
            .unwrap_or_else(|error| {
                let folder = ToastAction::open_folder(chats_dir(&services.paths));
                let text = format!("Could not read the assistant's conversation: {error}");
                services.toasts.error(text, folder);
                AssistantChats::in_memory()
            });
        let agent = chats.current().unwrap_or(services.settings.assistant.agent);
        let mut assistant = Self {
            key: key.clone(),
            chat: Chat::default(),
            chats,
            saver: Saver::new(&services.background),
            runner: Runner::default(),
            composer: String::new(),
            quote: None,
            queued: None,
            pending: None,
            checkout: None,
            move_to: None,
            model_in_use: None,
            block: None,
            waiting: None,
            is_stopping: false,
            grace: StopGrace::default(),
            resume: ResumeState::default(),
            is_expanded: false,
            focus_composer: false,
            previous: None,
            wheel: wheel::CardWheel::default(),
            links: links::LinkedAnswers::default(),
            resolver: links::Links::default(),
            mini: mini::MiniChat::default(),
        };
        assistant.show_conversation(agent, services);
        assistant
    }

    /// Shows the kept conversation with `agent`, or a new one.
    fn show_conversation(&mut self, agent: AgentKind, services: &Services) {
        let defaults = &services.settings.assistant;
        self.chat = self.chats.chat(agent).cloned().unwrap_or_else(|| Chat {
            agent,
            model: defaults.model(agent).clone(),
            effort: defaults.effort(agent).map(str::to_owned),
            ..Chat::default()
        });
        transcript::settle_loaded(&mut self.chat);
        self.previous = None;
        self.runner.end();
        self.pending = None;
        self.move_to = None;
        self.block = None;
        self.model_in_use = None;
        self.stop_settled();
        self.resume.forget();
        self.links = links::LinkedAnswers::default();
        self.links.to_check = (0..self.chat.turns.len()).collect();
        self.mini.close();
    }

    pub fn is_expanded(&self) -> bool {
        self.is_expanded
    }

    /// Opens the assistant (expanded, the composer focused), with `quote` attached when given.
    pub fn open(&mut self, quote: Option<ChatQuote>) {
        self.is_expanded = true;
        self.focus_composer = true;
        if quote.is_some() {
            self.quote = quote;
        }
    }

    /// A question waits or is being answered.
    fn is_busy(&self) -> bool {
        self.chat.turns.last().is_some_and(|turn| turn.end == TurnEnd::Running)
    }

    /// Advances the conversation; runs every frame on every tab.
    pub fn update(&mut self, session: &PullRequestSession, services: &mut Services) {
        self.take_in_saves(services);
        let finished = self.runner.poll(&services.background);
        self.take_in_all(finished, services);
        let now = services.now();
        self.settle_stop(now, services);
        self.drive(session, services);
        links::check_links(self, services);
    }

    /// The assistant was turned off in Settings: the panel collapses, the CLI process ends and a
    /// waiting or running question ends stopped. Runs every frame while it is off; does nothing
    /// once nothing runs. The conversation stays on disk for when it is turned on again.
    pub fn turn_off(&mut self, services: &mut Services) {
        self.is_expanded = false;
        self.focus_composer = false;
        self.take_in_saves(services);
        let is_running = !self.runner.is_idle() || self.pending.is_some() || self.is_busy();
        if !is_running {
            return;
        }
        self.runner.abandon();
        self.pending = None;
        self.move_to = None;
        self.waiting = None;
        self.stop_settled();
        self.resume.end_start();
        transcript::stop(&mut self.chat);
        self.save(services);
    }

    /// The Stop is over: its turn ended, or the process did.
    fn stop_settled(&mut self) {
        self.is_stopping = false;
        self.grace.clear();
    }

    /// A Stop whose turn's end did not come within the grace ends the process: the turn ends as
    /// stopped, and the session id stays, so the next question resumes it. While the grace runs,
    /// a frame is asked for when it ends.
    fn settle_stop(&mut self, now: f64, services: &mut Services) {
        if self.grace.is_over(now) {
            self.runner.end();
            transcript::stop(&mut self.chat);
            self.stop_settled();
            self.save(services);
        } else if let Some(left) = self.grace.remaining(now) {
            services.background.ctx().request_repaint_after(Duration::from_secs_f64(left));
        }
    }

    /// Takes in what finished since the last frame, in order. Once an event ended the session (a
    /// missing sign-in, the process gone), the agent events after it belong to the ended session:
    /// the end of its failed turn would otherwise finish the question kept for after the fix.
    fn take_in_all(&mut self, finished: Vec<RunnerEvent>, services: &mut Services) {
        let generation = self.runner.generation();
        for event in finished {
            let is_ended = self.runner.generation() != generation;
            if !(is_ended && matches!(event, RunnerEvent::Agent(_))) {
                self.take_in(event, services);
            }
        }
    }

    fn take_in(&mut self, event: RunnerEvent, services: &mut Services) {
        let was_busy = self.is_busy();
        match event {
            RunnerEvent::CheckoutReady(checkout) => {
                if self.chat.head.is_none() || self.move_to.take().is_some() {
                    self.chat.head = Some(checkout.head.clone());
                }
                self.checkout = Some(checkout);
                self.links.to_check = (0..self.chat.turns.len()).collect();
            }
            RunnerEvent::CheckoutFailed(message) => {
                self.block = Some(Block::Checkout(message));
            }
            RunnerEvent::SessionFailed(error) => failures::fail(self, &error),
            RunnerEvent::Agent(event) => match transcript::apply(&mut self.chat, event) {
                Applied::Progress => {}
                Applied::Started { model } => {
                    self.model_in_use = Some(model);
                    self.resume.started();
                }
                Applied::TurnDone => {
                    self.turn_done();
                    // Only the end of the answer it waited for sends the follow-up.
                    if was_busy {
                        queue::after_turn(self);
                    }
                }
                Applied::Failed(error) => failures::fail(self, &error),
                Applied::Closed => {
                    // A fresh retry that closes before its `Started` failed: the stored id stays
                    // for the next try, which resumes it again.
                    self.resume.end_start();
                    self.runner.end();
                    self.stop_settled();
                    if self.pending.is_none() && !self.is_busy() {
                        self.block = Some(Block::Stopped("The agent's process ended.".to_owned()));
                    }
                }
            },
        }
        self.save(services);
    }

    fn turn_done(&mut self) {
        let index = self.chat.turns.len().saturating_sub(1);
        if self.is_stopping
            && let Some(turn) = self.chat.turns.last_mut()
        {
            turn.end = TurnEnd::Stopped;
        }
        self.stop_settled();
        self.links.to_check.push(index);
    }

    /// Moves a waiting question on: checkout, then session, then the prompt.
    fn drive(&mut self, session: &PullRequestSession, services: &mut Services) {
        self.waiting = None;
        if self.block.is_some() || self.pending.is_none() {
            return;
        }
        if self.runner.is_preparing() {
            self.waiting = Some("Preparing the checkout…");
            return;
        }
        let Some(detail) = session.detail.ready() else {
            self.waiting = Some("Loading the pull request…");
            return;
        };
        let wanted = self
            .move_to
            .clone()
            .or_else(|| self.checkout.is_none().then(|| detail.head_sha.clone()));
        if let Some(head) = wanted {
            self.start_checkout(session, &services.background, &services.paths, head);
            return;
        }
        if self.runner.has_session() {
            if let Some(prompt) = self.pending.take() {
                self.send(&services.background, &prompt, facts(session).as_ref());
            }
            return;
        }
        if !self.runner.is_starting() {
            self.start_session(session, services);
        }
    }

    fn start_checkout(
        &mut self,
        session: &PullRequestSession,
        background: &Background,
        paths: &review_store::AppPaths,
        head: String,
    ) {
        if let Some(message) = session.mirror.error() {
            self.block = Some(Block::Checkout(message.to_owned()));
            return;
        }
        let Some(mirror) = session.mirror.ready() else {
            self.waiting = Some("Fetching the pull request…");
            return;
        };
        self.waiting = Some("Preparing the checkout…");
        let dir = checkout::dir(paths, &self.key.repository_key, self.key.number);
        self.runner.prepare_checkout(background, mirror.git.clone(), head, dir);
    }

    fn start_session(&mut self, session: &PullRequestSession, services: &mut Services) {
        let kind = self.chat.agent;
        self.waiting = Some("Starting the agent…");
        let cli = match services.agents.detection(kind, &services.background) {
            Detection::Checking => return,
            Detection::Missing(error) => {
                let error = error.clone();
                failures::fail(self, &error);
                return;
            }
            Detection::Installed(cli) => cli.clone(),
        };
        let models = match services.agents.models(kind, &services.background) {
            None => return,
            Some(Ok(models)) => models,
            // Without the list, Fastest cannot be picked: the CLI's own default answers.
            Some(Err(_)) => &[],
        };
        let pick = self.pick(models);
        let (Some(facts), Some(checkout)) = (facts(session), &self.checkout) else {
            return;
        };
        if session.files().is_none() && session.files_fast.error().is_none() {
            self.waiting = Some("Listing the changed files…");
            return;
        }
        let resume = self.resume.resume_for(self.chat.session_id.as_deref());
        if resume.is_none() {
            state_note::seen_in_brief(&mut self.chat, &facts);
        }
        let config = SessionConfig {
            cli,
            pick,
            workdir: checkout.dir.clone(),
            brief: brief::brief(&facts),
            resume,
        };
        self.runner.start(&services.agents, &services.background, config);
    }

    /// The model and effort the conversation starts its CLI with, from the CLI's `models`.
    fn pick(&self, models: &[ModelInfo]) -> ModelPick {
        let effort = self.chat.effort.as_deref();
        review_agent::resolve_model(self.chat.agent, &self.chat.model, models)
            .with_effort(effort, models)
    }

    /// Sends `prompt` to the running session, after the note about the pull request's state when
    /// that changed since the conversation saw it ([`state_note`]).
    fn send(&mut self, background: &Background, prompt: &str, facts: Option<&brief::Facts<'_>>) {
        let prompt = state_note::outgoing(&mut self.chat, facts, prompt);
        self.runner.ask(background, &prompt);
    }

    /// New commits arrived since the conversation started: how many is not known, only that.
    fn has_new_commits(&self, session: &PullRequestSession) -> bool {
        let head = session.detail.ready().map(|detail| detail.head_sha.as_str());
        !self.chat.turns.is_empty()
            && self.move_to.is_none()
            && self.chat.head.as_deref().is_some_and(|seen| Some(seen) != head)
            && head.is_some()
    }

    /// Why "Continue in terminal" cannot open the agent's CLI yet, or `None` when it can: it
    /// resumes this conversation's session, or before the first answer starts a fresh one in the
    /// checkout, which the first question prepares.
    pub(crate) fn terminal_block(&self) -> Option<&'static str> {
        let can_open = self.chat.session_id.is_some() || self.checkout.is_some();
        (!can_open).then_some("Ask a first question to prepare the checkout")
    }

    /// What the title line of the card or panel shows besides its buttons.
    pub fn title_line(&self, services: &mut Services) -> TitleLine {
        TitleLine::new(self, services)
    }

    /// A citation was followed into the Files tab: the [`mini`] chat shows its answer there.
    pub fn follow_citation(&mut self, lines: &CitedLines) {
        mini::follow(self, lines);
    }

    /// The [`mini`] chat over the Files tab, drawn after the tab; the lines it asks the diff for.
    pub fn mini_chat(
        &mut self,
        ui: &egui::Ui,
        session: &PullRequestSession,
        services: &mut Services,
    ) -> Option<CitedLines> {
        mini::show(self, ui.ctx(), session, services)
    }

    /// Keeps the conversation shown and writes it on the background ([`transcript::saver`]).
    fn save(&mut self, services: &mut Services) {
        self.chats.put(self.chat.clone());
        self.saver.changed();
        self.take_in_saves(services);
    }

    /// Starts the waiting write and shows the failure of a finished one.
    fn take_in_saves(&mut self, services: &mut Services) {
        if let Err(error) = self.saver.poll(&self.chats, &services.background) {
            let folder = ToastAction::open_folder(chats_dir(&services.paths));
            let text = format!("Could not save the assistant's conversation: {error}");
            services.toasts.error(text, folder);
        }
    }
}

/// What the page knows about the pull request, for the brief and the state note alike; `None`
/// until its details loaded.
fn facts(session: &PullRequestSession) -> Option<brief::Facts<'_>> {
    Some(brief::Facts {
        detail: session.detail.ready()?,
        merge_base: session.mirror.ready().map(|mirror| mirror.merge_base.as_str()),
        files: session.files().map_or(&[], |files| files.as_slice()),
        threads: session.threads.ready().map_or(&[], Vec::as_slice),
        runs: session.runs.ready().map_or(&[], AsRef::as_ref),
    })
}

impl Drop for Assistant {
    /// The page closes: what no write took yet still goes to disk, on the background.
    fn drop(&mut self) {
        self.saver.finish(&self.chats);
    }
}

#[cfg(test)]
mod state_tests;
