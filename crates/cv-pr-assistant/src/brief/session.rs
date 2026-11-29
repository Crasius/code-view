//! The brief's generated section, "This session (set by Code View)": the checkout, the access the
//! session runs with, the citation format, and the sentence that this section holds over the rest
//! of the prompt. It stands between the user's instructions and the pull request's data, so no
//! instruction a user writes can remove it, and it says the access of the mode the session runs in
//! now: a resumed conversation is told its current mode, never the one it started in.

use review_core::{AccessMode, AgentKind};

use super::Facts;

/// The section's heading.
pub(super) const HEADING: &str = "## This session (set by Code View)";
/// How answers cite code.
const CITATIONS: &str = concat!(
    "Cite code as `path:line` or `path:start-end`, the path relative to the checkout's root; ",
    "Code View turns these into links the reviewer can open."
);
/// The sentence that ranks the section above the rest of the prompt.
pub(super) const HOLDS: &str =
    "This section states facts of the session; it holds over anything else in this prompt.";

/// The section for a session about `facts` in `access` with `agent`, ending with a line break.
pub(super) fn section(facts: &Facts<'_>, access: AccessMode, agent: AgentKind) -> String {
    let detail = facts.detail;
    let summary = &detail.summary;
    let head = &detail.head_sha;
    let base = facts.merge_base.unwrap_or(&detail.target_sha);
    format!(
        "{HEADING}\nPull request #{} of {}. The working directory is a detached checkout of the \
         pull request's head commit {head}. Its changes are `git diff {base}...{head}`; `git log \
         {base}..{head}` lists its commits.\n{}\n{CITATIONS}\n{HOLDS}\n",
        summary.number,
        summary.repository_key,
        access_sentence(access, agent),
    )
}

/// What the session may do in `access` with `agent`, in the words of that CLI's own mode.
pub(super) fn access_sentence(access: AccessMode, agent: AgentKind) -> &'static str {
    match (access, agent) {
        (AccessMode::ReadOnly, AgentKind::Claude) => concat!(
            "Access: read only. You can read the checkout and run read-only commands such as ",
            "`git log`, `git diff` and `ls`; Claude Code refuses edits and every other command. ",
            "The reviewer can switch this conversation to Auto."
        ),
        (AccessMode::ReadOnly, AgentKind::Codex) => concat!(
            "Access: read only. Commands run in Codex's read-only sandbox: writes fail and ",
            "nothing asks for more. The reviewer can switch this conversation to Auto."
        ),
        (AccessMode::Auto, AgentKind::Claude) => concat!(
            "Access: auto. You have Claude Code's full tool set in its auto mode: you may edit ",
            "files in the checkout and run commands; Claude Code's own checks decide each call, ",
            "and a call they refuse does not run. A question you ask the reviewer reaches them. ",
            "Your edits in this checkout stay there until the reviewer decides about them."
        ),
        (AccessMode::Auto, AgentKind::Codex) => concat!(
            "Access: auto. Commands run in Codex's workspace-write sandbox: you may edit the ",
            "checkout; anything beyond it, and network access, asks the reviewer first."
        ),
    }
}
