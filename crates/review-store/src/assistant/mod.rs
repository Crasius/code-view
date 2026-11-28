//! What the pull request assistant keeps on disk: its conversations ([`chats`]) and its defaults
//! ([`settings`]).

pub(crate) mod chats;
pub(crate) mod settings;

#[cfg(test)]
mod chats_tests;
