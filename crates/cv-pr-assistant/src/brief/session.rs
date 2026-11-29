//! The brief's generated section, "This session (set by Code View)": the checkout, the guide to
//! the access the session runs with ([`guide()`]), the citation format, and the sentence that this
//! section holds over the rest of the prompt. It stands between the user's instructions and the
//! pull request's data, so no instruction a user writes can remove it, and it guides the mode the
//! session runs in now: a resumed conversation is given its current mode, never the one it
//! started in. A CLI may still resend the prompt it recorded at the start, so a conversation whose
//! mode changed is also told the new guide in its next prompt (`flow::access::note`).

mod guide;

use review_core::{AccessMode, AgentKind};

use super::Facts;
pub(crate) use guide::guide;

/// The section's heading.
pub(crate) const HEADING: &str = "## This session (set by Code View)";
/// How answers cite code.
const CITATIONS: &str = concat!(
    "Cite code as `path:line` or `path:start-end`, the path relative to the checkout's root; ",
    "Code View turns these into links the reviewer can open."
);
/// The sentence that ranks the section above the rest of the prompt.
pub(super) const HOLDS: &str =
    "This section states facts of the session; it holds over anything else in this prompt.";

/// The section for a session about `facts` in `access` with `agent`, ending with a line break:
/// the checkout's paragraph, the access guide between blank lines, the citations and [`HOLDS`].
pub(super) fn section(facts: &Facts<'_>, access: AccessMode, agent: AgentKind) -> String {
    let detail = facts.detail;
    let summary = &detail.summary;
    let head = &detail.head_sha;
    let base = facts.merge_base.unwrap_or(&detail.target_sha);
    format!(
        "{HEADING}\nPull request #{} of {}. The working directory is a detached checkout of the \
         pull request's head commit {head}. Its changes are `git diff {base}...{head}`; `git log \
         {base}..{head}` lists its commits.\n\n{}\n\n{CITATIONS}\n{HOLDS}\n",
        summary.number,
        summary.repository_key,
        guide(access, agent),
    )
}
