//! How a question gets to the agent ([`drive`]), and how a conversation gets past a failure.
//!
//! A question walks through: checkout of the head (`checkout`, under the cache folder) → the
//! CLI found and its models listed ([`cv_services::agents`]) → a session started with the
//! pull request's `brief` → the answer streaming in (`transcript`). Each step runs on the
//! background (`runner`); [`crate::Assistant::update`] advances them every frame on every tab, so
//! an answer keeps arriving while the Files tab shows. A step that cannot go on (no CLI, no
//! sign-in, a usage limit, a failed checkout, a stopped agent) shows its own fix
//! ([`failures::Block`]). The conversation's model and reasoning effort start from Settings and
//! change from the chip, from the next question on. The agent's requests to the reviewer wait in
//! [`crate::Assistant`] until answered ([`asks`]); the access mode lives in Settings and the chip
//! and applies from the next question on ([`access`]).
//!
//! A failure either blocks or ends the question. A missing CLI or sign-in, a usage limit, a model
//! the account cannot use, an account problem, a conversation too long for the model and a CLI
//! that is too old block: the question waits, and the card shows the fix ([`failures::Block`]);
//! once fixed, the same prompt goes on. Anything else (an overloaded service, a crashed process)
//! ends the question as failed, with Retry.
//!
//! Two failures need more than a message. A Stop whose turn end never comes would leave the
//! question running for good: after [`grace::STOP_GRACE_SECONDS`] the app ends the process itself
//! and the turn ends as stopped, the session id kept, so the next question resumes. And a session
//! resumed from a stored id may fail before it starts, because the CLI lost that conversation:
//! the question then starts once more without the id ([`resume`]), and a line tells the user that
//! the agent does not know the earlier answers.
//!
//! The rest is how questions get out: the review [`presets`], one follow-up [`queue`]d while an
//! answer runs, and the [`state_note`] that tells a resumed conversation what changed on the pull
//! request since it last looked. While an answer runs, the agent's requests to the reviewer wait
//! in [`asks`]; the access mode a session starts in is switched by [`access`]. A checkout that
//! holds the agent's changes never moves unasked: [`changes`] carries out the user's choice.

pub(crate) mod access;
pub(crate) mod asks;
pub(crate) mod changes;
pub(crate) mod drive;
pub(crate) mod failures;
pub(crate) mod grace;
pub(crate) mod presets;
pub(crate) mod queue;
pub(crate) mod resume;
pub(crate) mod state_note;
