//! The lost resume: a session started with a stored session id that fails before its `Started`
//! (the process exits, answers what we cannot read, or reports a failed turn) most likely means
//! the CLI no longer has that conversation. The question then starts once more without the id,
//! with the same prompt. The stored id stays in the chat until the fresh session reports
//! `Started` (the transcript replaces it there), so a fresh start that fails too leaves the old
//! id for the next try. A failure to spawn or a timeout says nothing about the stored
//! conversation and never triggers the retry.
//!
//! Once the fresh session started, [`ResumeState::earlier`] names the id the CLI could not
//! continue, for the line that offers it in a terminal. It is not stored: it goes with
//! "Dismiss", a new conversation or a switched agent.

use review_agent::AgentError;

/// What the running start resumed, and what the line about a lost conversation shows.
#[derive(Debug, Default)]
pub(crate) struct ResumeState {
    /// The session id the running start resumed, until its `Started`.
    resumed: Option<String>,
    /// The id the CLI could not continue, while the fresh retry starts.
    lost: Option<String>,
    /// The id the fresh session replaced, for the line.
    earlier: Option<String>,
}

impl ResumeState {
    /// What the next start resumes: nothing for the fresh retry, `stored` otherwise.
    pub(crate) fn resume_for(&mut self, stored: Option<&str>) -> Option<String> {
        self.resumed = if self.lost.is_some() { None } else { stored.map(str::to_owned) };
        self.resumed.clone()
    }

    /// `error` ended a resumed start before its `Started`, and no fresh retry ran yet.
    pub(crate) fn is_lost(&self, error: &AgentError) -> bool {
        let says_lost = matches!(
            error,
            AgentError::Exited { .. } | AgentError::Protocol(_) | AgentError::Turn(_)
        );
        says_lost && self.resumed.is_some() && self.lost.is_none()
    }

    /// The resumed start failed as [`Self::is_lost`] says: the next start is the fresh retry.
    pub(crate) fn lose(&mut self) {
        self.lost = self.resumed.take();
    }

    /// The running start reported `Started`; after the fresh retry, its line shows.
    pub(crate) fn started(&mut self) {
        self.resumed = None;
        if let Some(lost) = self.lost.take() {
            self.earlier = Some(lost);
        }
    }

    /// The start ended another way (a failure, a restart): what belonged to it goes.
    pub(crate) fn end_start(&mut self) {
        self.resumed = None;
        self.lost = None;
    }

    /// The line goes ("Dismiss").
    pub(crate) fn dismiss(&mut self) {
        self.earlier = None;
    }

    /// Another conversation shows: nothing of this one's starts stays.
    pub(crate) fn forget(&mut self) {
        self.end_start();
        self.dismiss();
    }

    /// The session id the CLI could not continue, once a fresh session took its place.
    pub(crate) fn earlier(&self) -> Option<&str> {
        self.earlier.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use review_agent::AgentError;

    use super::ResumeState;

    fn exited() -> AgentError {
        AgentError::Exited { code: Some(1), stderr_tail: "No conversation found".into() }
    }

    #[test]
    fn only_a_resumed_start_that_fails_before_it_started_is_retried_once_fresh() {
        let mut state = ResumeState::default();
        assert_eq!(state.resume_for(None), None);
        assert!(!state.is_lost(&exited()), "nothing was resumed");

        assert_eq!(state.resume_for(Some("s-1")).as_deref(), Some("s-1"));
        assert!(!state.is_lost(&AgentError::Spawn("no such file".into())));
        assert!(!state.is_lost(&AgentError::Timeout("the start")));
        assert!(state.is_lost(&AgentError::Turn("No conversation found".into())));
        state.lose();

        assert_eq!(state.resume_for(Some("s-1")), None, "the fresh retry");
        assert!(!state.is_lost(&exited()), "the fresh retry is not retried");
        assert_eq!(state.earlier(), None, "the line waits for the fresh start");
        state.started();
        assert_eq!(state.earlier(), Some("s-1"));

        assert_eq!(state.resume_for(Some("s-2")).as_deref(), Some("s-2"));
        state.started();
        assert!(!state.is_lost(&exited()), "a failure after the start is the turn's");
        state.dismiss();
        assert_eq!(state.earlier(), None);
    }
}
