//! Pull request authoring: the page that opens a pull request from a remote branch
//! ([`create::NewPullRequestPage`]) and the editor of an open one's title, description and target
//! branch ([`edit::PullRequestEditor`]). Both are keyboard first: every field starts filled in,
//! the title has the keyboard, Ctrl+Enter submits from anywhere in the form, Esc leaves. They share
//! the title field, the searchable branch picker and the description editor (`form`), which
//! writes Markdown in the platform's own flavour.
#![forbid(unsafe_code)]

mod branches;
pub mod create;
pub mod edit;
mod form;
mod title;
