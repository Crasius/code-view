//! Bitbucket Cloud provider against a mock host shaped after Bitbucket's published schema
//! (`support.rs`), plus one ignored live read (`live.rs`).

mod comments;
mod images;
mod listing;
mod live;
mod merge;
mod pipelines;
mod pull_requests;
mod setup;
mod support;
mod votes;
