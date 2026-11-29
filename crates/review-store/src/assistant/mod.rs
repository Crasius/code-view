//! What the pull request assistant keeps on disk: its conversations ([`chats`]), the steps of their
//! turns ([`steps`]) and its defaults ([`settings`]).

pub(crate) mod agent_work;
pub(crate) mod chats;
pub(crate) mod settings;
pub(crate) mod steps;

pub use agent_work::{clear_agent_work, has_agent_work, mark_agent_work};

#[cfg(test)]
mod chats_tests;
