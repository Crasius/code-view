use crate::AgentKind;

/// Why the assistant cannot answer. Every variant maps to one next step in the chat.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AgentError {
    /// The CLI is not on `PATH`: the chat links its install guide.
    #[error("{} is not installed", .0.label())]
    NotInstalled(AgentKind),
    /// The CLI runs but has no sign-in: the chat offers a terminal to sign in.
    #[error("{} is not signed in", .0.label())]
    NotSignedIn(AgentKind),
    /// The process could not start.
    #[error("could not start the agent: {0}")]
    Spawn(String),
    /// The CLI answered something this version cannot read.
    #[error("unexpected answer from the agent: {0}")]
    Protocol(String),
    /// The CLI reported an error for the turn (rate limit, model not available, ...), its own words.
    #[error("{0}")]
    Turn(String),
    /// The process ended: its exit code and the last lines it wrote to stderr.
    #[error("the agent stopped (exit code {code:?}): {stderr_tail}")]
    Exited { code: Option<i32>, stderr_tail: String },
    /// The CLI did not give the named answer within our time limit.
    #[error("{0} did not answer in time")]
    Timeout(&'static str),
    /// The account's usage limit is reached: the chat says when it resets (`resets_at`, Unix
    /// seconds, when the CLI says) and offers the other agent.
    #[error("{message}")]
    UsageLimit { kind: AgentKind, resets_at: Option<u64>, message: String },
    /// The chosen model is not available to this account: the chat offers the CLI's default model.
    #[error("{message}")]
    ModelUnavailable { kind: AgentKind, message: String },
    /// The account cannot be used (billing, a hold, an organisation that does not allow it): the
    /// chat offers a terminal to sign in with another account.
    #[error("{message}")]
    Account { kind: AgentKind, message: String },
    /// The service is overloaded: the turn fails and the chat offers Retry.
    #[error("{message}")]
    Overloaded { kind: AgentKind, message: String },
    /// The conversation no longer fits the model's context: the chat offers a new conversation.
    #[error("{message}")]
    ContextFull { kind: AgentKind, message: String },
    /// The CLI is older than the assistant needs: the chat offers to update it in a terminal.
    #[error("{} {found} is too old; the assistant needs {needed} or newer", .kind.label())]
    Outdated { kind: AgentKind, found: String, needed: String },
    /// The CLI reported `file` of the pull request's checkout among the instructions or the
    /// configuration it loaded: the session stops before the first question, and the chat offers
    /// the other agent.
    #[error("{} read {file} from the pull request's checkout", .kind.label())]
    CheckoutConfig { kind: AgentKind, file: String },
    /// The CLI did not report which instructions and configuration it loaded, so Auto cannot run:
    /// the chat offers Read only and the other agent.
    #[error(
        "{} did not report which instruction and configuration files it loaded",
        .kind.label()
    )]
    ConfigNotReported { kind: AgentKind },
}
