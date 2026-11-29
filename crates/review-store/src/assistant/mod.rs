//! What the pull request assistant keeps on disk: its conversations ([`chats`]), the steps of their
//! turns ([`steps`]) and its defaults ([`settings`]).

pub(crate) mod chats;
pub(crate) mod settings;
pub(crate) mod steps;

#[cfg(test)]
mod chats_tests;
