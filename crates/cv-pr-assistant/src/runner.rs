//! The background side of one conversation: preparing the checkout, starting the CLI session and
//! receiving its events, each on the [`Background`] so the UI thread never waits.
//!
//! Events are received by a task that waits for the next batch and wakes the UI when it arrives
//! (every finished background task requests a repaint). It is armed only while an answer is
//! expected: from a question until the turn ends, which is its `TurnDone` (a failed turn's comes
//! after its `Failed`) or the session's `Closed`. Between turns the receiver rests here, so an
//! idle conversation runs no task at all; whatever the CLI reports meanwhile (it closed) arrives
//! with the next question.
//!
//! A session in Auto may write to the checkout: before the drive starts one, it has the checkout
//! marked here ([`Runner::mark_before_start`], [`review_store::mark_agent_work`]) and starts the
//! CLI only once the marker write finished. A write that failed lets the session start all the
//! same ([`mark`]): while the repository copy is there, git still sees every change.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use cv_runtime::background::{Background, Task, TaskPoll};
use cv_services::agents::{AgentDirectory, Started};
use review_agent::{AgentError, AgentEvent, AskAnswer, Session, SessionConfig};
use review_git::GitMirror;
use review_git::agent_tree::{self, TreeChanges};
use review_store::mark_agent_work;
use tokio::sync::mpsc::UnboundedReceiver;

use super::checkout::{self, Checkout, OnChanges, Prepared};

/// Events that arrived together, and the receiver for the next ones.
type Batch = (Vec<AgentEvent>, UnboundedReceiver<AgentEvent>);

/// What finished in the background since the last frame.
pub(crate) enum RunnerEvent {
    CheckoutReady(Checkout),
    /// The checkout holds changes and would have to move: it was left as it is.
    CheckoutChanged(TreeChanges),
    /// The checkout lost its repository copy and is marked: it was left as it is.
    CheckoutOrphaned,
    CheckoutFailed(String),
    /// The checkout's changes as one patch, or why there is none.
    PatchReady(Result<String, String>),
    SessionFailed(AgentError),
    Agent(AgentEvent),
}

#[derive(Default)]
pub(crate) struct Runner {
    checkout: Option<Task<Result<Prepared, String>>>,
    /// The marker an Auto start writes before the CLI starts, and its checkout.
    marking: Option<(Task<()>, PathBuf)>,
    /// The checkout whose marker is written, until the next session starts.
    marked: Option<PathBuf>,
    starting: Option<Task<Started>>,
    patch: Option<Task<Result<String, String>>>,
    session: Option<Session>,
    events: Option<Task<Batch>>,
    /// The receiver while no answer is expected.
    resting: Option<UnboundedReceiver<AgentEvent>>,
    /// Counts the sessions ended, so events of an ended session can be told apart.
    generation: u64,
}

impl Runner {
    /// Puts the checkout at `dest` on `head`, as `on_changes` says for a changed one.
    pub(crate) fn prepare_checkout(
        &mut self,
        background: &Background,
        git: Arc<GitMirror>,
        head: String,
        dest: PathBuf,
        on_changes: OnChanges,
    ) {
        let prepare = checkout::prepare(git, head, dest, on_changes);
        self.checkout = Some(background.spawn(prepare));
    }

    /// Builds the patch of the changes in the checkout at `dir`; it arrives as
    /// [`RunnerEvent::PatchReady`]. A copy already on its way is left to finish.
    pub(crate) fn copy_changes(&mut self, background: &Background, dir: PathBuf) {
        if self.patch.is_some() {
            return;
        }
        self.patch = Some(background.spawn(async move {
            let base = checkout::moved_to(&dir).unwrap_or_else(|| "HEAD".to_owned());
            agent_tree::patch(&dir, &base).await.map_err(|error| error.to_string())
        }));
    }

    pub(crate) fn is_preparing(&self) -> bool {
        self.checkout.is_some()
    }

    /// True once `checkout` is marked as holding an agent's work for the session about to start;
    /// until then the marker is written on the background, and the call returns false. A session
    /// in Auto starts only after this returned true.
    pub(crate) fn mark_before_start(&mut self, background: &Background, checkout: &Path) -> bool {
        if self.marked.as_deref() == Some(checkout) {
            return true;
        }
        if self.marking.as_ref().is_none_or(|(_, marking)| marking != checkout) {
            let dir = checkout.to_path_buf();
            let task = background.spawn(async move { mark(&dir) });
            self.marking = Some((task, checkout.to_path_buf()));
        }
        false
    }

    pub(crate) fn start(
        &mut self,
        agents: &AgentDirectory,
        background: &Background,
        config: SessionConfig,
    ) {
        self.end();
        self.starting = Some(agents.start(background, config));
    }

    pub(crate) fn is_starting(&self) -> bool {
        self.starting.is_some()
    }

    pub(crate) fn has_session(&self) -> bool {
        self.session.is_some()
    }

    /// Sends `prompt` and waits for the answer.
    pub(crate) fn ask(&mut self, background: &Background, prompt: &str) {
        let Some(session) = &self.session else {
            return;
        };
        session.ask(prompt);
        self.arm(background);
    }

    /// Stops the running turn; its end still arrives as an event.
    pub(crate) fn interrupt(&self) {
        if let Some(session) = &self.session {
            session.interrupt();
        }
    }

    /// Sends the reviewer's `answer` to the agent's request `id`; only sends, never waits.
    pub(crate) fn answer(&self, id: &str, answer: AskAnswer) {
        if let Some(session) = &self.session {
            session.answer(id, answer);
        }
    }

    /// Ends the session: dropping it ends the CLI process.
    pub(crate) fn end(&mut self) {
        self.generation += 1;
        self.marking = None;
        self.marked = None;
        self.starting = None;
        self.session = None;
        self.events = None;
        self.resting = None;
    }

    /// Changes whenever [`Self::end`] ends a session: events taken from the runner before belong to
    /// the ended one.
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    /// Nothing runs: no checkout, no session starting or running.
    pub(crate) fn is_idle(&self) -> bool {
        self.checkout.is_none()
            && self.marking.is_none()
            && self.starting.is_none()
            && self.session.is_none()
    }

    /// Ends the session and drops a checkout on its way; the assistant was turned off.
    pub(crate) fn abandon(&mut self) {
        self.end();
        self.checkout = None;
    }

    fn arm(&mut self, background: &Background) {
        if self.events.is_some() {
            return;
        }
        let Some(mut receiver) = self.resting.take() else {
            return;
        };
        self.events = Some(background.spawn(async move {
            let mut batch = Vec::new();
            match receiver.recv().await {
                Some(event) => batch.push(event),
                // Every sender is gone: so is the process.
                None => batch.push(AgentEvent::Closed),
            }
            while let Ok(event) = receiver.try_recv() {
                batch.push(event);
            }
            (batch, receiver)
        }));
    }

    /// An Auto start's marker is written. A lost marker write lets the session start all the
    /// same, as a failed one does ([`mark`]).
    fn poll_marking(&mut self) {
        if let Some((task, _)) = &mut self.marking
            && !matches!(task.poll(), TaskPoll::Pending)
        {
            self.marked = self.marking.take().map(|(_, checkout)| checkout);
        }
    }

    /// The patch [`Self::copy_changes`] built, once it is there.
    fn poll_patch(&mut self) -> Option<RunnerEvent> {
        let patch = match self.patch.as_mut()?.poll() {
            TaskPoll::Pending => return None,
            TaskPoll::Done(patch) => patch,
            TaskPoll::Lost => Err("The copy of the changes stopped unexpectedly.".to_owned()),
        };
        self.patch = None;
        Some(RunnerEvent::PatchReady(patch))
    }

    /// What finished since the last frame; re-arms the receiver while the turn goes on.
    pub(crate) fn poll(&mut self, background: &Background) -> Vec<RunnerEvent> {
        let mut finished = Vec::new();
        if let Some(task) = &mut self.checkout {
            match task.poll() {
                TaskPoll::Pending => {}
                TaskPoll::Done(Ok(prepared)) => {
                    finished.push(match prepared {
                        Prepared::Ready(checkout) => RunnerEvent::CheckoutReady(checkout),
                        Prepared::Changed(changes) => RunnerEvent::CheckoutChanged(changes),
                        Prepared::Orphaned => RunnerEvent::CheckoutOrphaned,
                    });
                    self.checkout = None;
                }
                TaskPoll::Done(Err(message)) => {
                    finished.push(RunnerEvent::CheckoutFailed(message));
                    self.checkout = None;
                }
                TaskPoll::Lost => {
                    finished.push(RunnerEvent::CheckoutFailed(
                        "The checkout stopped unexpectedly.".to_owned(),
                    ));
                    self.checkout = None;
                }
            }
        }
        self.poll_marking();
        finished.extend(self.poll_patch());
        if let Some(task) = &mut self.starting {
            match task.poll() {
                TaskPoll::Pending => {}
                TaskPoll::Done(Ok((session, events))) => {
                    self.session = Some(session);
                    self.resting = Some(events);
                    self.starting = None;
                }
                TaskPoll::Done(Err(error)) => {
                    self.starting = None;
                    finished.push(RunnerEvent::SessionFailed(error));
                }
                TaskPoll::Lost => {
                    self.starting = None;
                    let error = AgentError::Spawn("the start stopped unexpectedly".to_owned());
                    finished.push(RunnerEvent::SessionFailed(error));
                }
            }
        }
        if let Some(task) = &mut self.events {
            match task.poll() {
                TaskPoll::Pending => {}
                TaskPoll::Done((batch, receiver)) => {
                    self.events = None;
                    // A failure is followed by the turn's end or the session's.
                    let goes_on = batch.last().is_some_and(|event| {
                        !matches!(event, AgentEvent::TurnDone(_) | AgentEvent::Closed)
                    });
                    let is_closed = batch.contains(&AgentEvent::Closed);
                    finished.extend(batch.into_iter().map(RunnerEvent::Agent));
                    if is_closed {
                        self.session = None;
                    } else {
                        self.resting = Some(receiver);
                        if goes_on {
                            self.arm(background);
                        }
                    }
                }
                TaskPoll::Lost => {
                    self.events = None;
                    self.session = None;
                    finished.push(RunnerEvent::Agent(AgentEvent::Closed));
                }
            }
        }
        finished
    }
}

/// Marks `checkout` as holding an agent's work on the background, for a terminal opened there
/// and for a running Auto session whose checkout just moved (a clean move cleared the marker);
/// neither waits for it.
pub(crate) fn mark_work(background: &Background, checkout: &Path) {
    let checkout = checkout.to_path_buf();
    background.spawner().spawn(async move { mark(&checkout) });
}

/// Writes the agent-work marker of `checkout`. A marker that cannot be written leaves the work
/// unprotected only once the repository copy is gone; while it exists, git still sees every
/// change, so the session or the terminal goes on.
fn mark(checkout: &Path) {
    let _unmarked = mark_agent_work(checkout);
}

#[cfg(test)]
mod tests {
    use cv_runtime::background::Background;
    use cv_testkit::poll_until;
    use review_agent::{AgentError, AgentEvent, AskAnswer, Session, Usage};

    use super::{Runner, RunnerEvent};

    /// The agent events the runner hands out until `count` arrived.
    fn agent_events(runner: &mut Runner, background: &Background, count: usize) -> Vec<AgentEvent> {
        let mut events = Vec::new();
        poll_until("the agent's events", || {
            let finished = runner.poll(background).into_iter();
            events.extend(finished.filter_map(|event| match event {
                RunnerEvent::Agent(event) => Some(event),
                _ => None,
            }));
            events.len() >= count
        });
        events
    }

    /// A failed turn still ends with its `TurnDone`: left in the receiver, it would end the next
    /// question before its answer came.
    #[test]
    fn a_failed_turn_keeps_listening_for_its_end() {
        let background = Background::new(egui::Context::default());
        let (session, events, agent) = Session::fake();
        let mut runner =
            Runner { session: Some(session), resting: Some(events), ..Runner::default() };
        runner.ask(&background, "Why?");
        let failed = AgentEvent::Failed(AgentError::Turn("rate limited".to_owned()));
        agent.emit(failed.clone());
        assert_eq!(agent_events(&mut runner, &background, 1), [failed]);

        agent.emit(AgentEvent::TurnDone(Usage::default()));
        assert_eq!(
            agent_events(&mut runner, &background, 1),
            [AgentEvent::TurnDone(Usage::default())]
        );
    }

    /// An answer and a prompt sent one after the other each land in their own buffer of the fake
    /// agent, whichever buffer is taken first.
    #[test]
    fn answers_and_prompts_reach_the_agent_apart() {
        let (session, events, mut agent) = Session::fake();
        let background = Background::new(egui::Context::default());
        let mut runner =
            Runner { session: Some(session), resting: Some(events), ..Runner::default() };
        runner.ask(&background, "Why?");
        runner.answer("r1", AskAnswer::Deny("Not now.".to_owned()));
        runner.ask(&background, "And then?");
        assert_eq!(
            agent.take_answers(),
            [("r1".to_owned(), AskAnswer::Deny("Not now.".to_owned()))]
        );
        assert_eq!(agent.take_prompts(), [Some("Why?".to_owned()), Some("And then?".to_owned())]);
        assert_eq!(agent.take_answers(), []);
    }
}
