//! Pull request authoring: the page that opens a pull request from a remote branch
//! ([`create::NewPullRequestPage`]), keyboard first (every field starts filled in, the title has
//! the keyboard, Ctrl+Enter submits, Esc leaves), and the in-place editing of an open one's title,
//! target branch and description where its page shows them ([`edit`]). Descriptions are written
//! in the platform's own Markdown flavour.
#![forbid(unsafe_code)]

mod branches;
pub mod create;
pub mod edit;
mod form;
mod title;
