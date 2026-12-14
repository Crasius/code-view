//! The provider against a mock GitHub Enterprise host, one module per subject, in one test binary.

mod authoring;
mod auto_merge;
mod comment_edits;
mod images;
mod linked;
mod live_updates;
mod merge_policy;
mod pipelines;
mod rate_limits;
mod support;
mod writes;
