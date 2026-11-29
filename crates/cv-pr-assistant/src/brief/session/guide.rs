//! The access guides of the session section, one per mode and agent: what runs in the session,
//! what is refused or asks first, and how to work with that, in the terms of the CLI's own mode.
//! Each starts with its `Access: ...` line. They state facts of the session, so they carry no rule
//! a user must be able to delete; such rules belong in the user's instructions.
//!
//! Where the claims come from: Read only for Claude Code is what Claude Code 2.1.332's own
//! read-only check ran and refused in live probes with the arguments of
//! `review_agent::claude` (the Bash shapes, the git options, the persistent `cd`); the Codex
//! guides follow the protocol's sandbox and approval modes as `review_agent::codex` starts them;
//! the checkout sentences follow `review_git::agent_tree` (the patch takes the files as they are
//! against the head commit). A guide changes when one of those changes.

use review_core::{AccessMode, AgentKind};

/// Read only, Claude Code.
const READ_ONLY_CLAUDE: &str = concat!(
    "Access: read only.\n",
    "Claude Code checks every tool call of this session itself and refuses what it does not ",
    "recognise as a plain read. Nobody is asked, the refusal does not name the part it objects ",
    "to, and every refused call costs a turn. Keep to what runs.\n",
    "\n",
    "Runs:\n",
    "- Read, Grep and Glob on the files of the checkout. Prefer them to the shell for reading and ",
    "searching files.\n",
    "- Bash with plain read commands: `git status`, `git log`, `git diff`, `git show`, ",
    "`git blame`, `git grep`, `git ls-files`, `git rev-parse`, `git merge-base`, `git branch -a`, ",
    "and `cat`, `head`, `tail`, `sed -n`, `nl`, `wc`, `ls`, `find`, `grep`, `rg`, `sort`, `uniq`, ",
    "`cut`, `diff`, `stat`. They may be joined with `&&`, `;` and `|`; `2>/dev/null` and `2>&1` ",
    "are fine.\n",
    "\n",
    "Refused, also as one part of a longer command line:\n",
    "- Shell scripting: `$(...)` and backticks, setting variables (`A=...`), `$?`, loops, ",
    "subshells, `xargs`, `find -exec`, `awk`.\n",
    "- Git options before the subcommand (`git -C <dir> ...`, `git --no-pager ...`) and ",
    "`cd <dir> && git ...`.\n",
    "- Some git options: `-w` (write `--ignore-all-space`), `-U<n>` and `--unified=<n>` (read the ",
    "file for more context), `--color=...`, `git log -L`, `git ls-tree` (use `git ls-files` or ",
    "Glob).\n",
    "- Output written to a file (`> file`, `--output=...`) and options that start a program.\n",
    "- Paths outside the checkout.\n",
    "- Every change to the checkout, to git's state or to this computer, the network ",
    "(`git fetch`), builds, tests and other programs (`dotnet`, `npm`, `node -e`, ...). This ",
    "session has no Edit and no Write tool.\n",
    "\n",
    "How to work:\n",
    "- You start in the checkout's root, and the paths in this prompt are relative to it. Do not ",
    "`cd`: `cd \"$(git rev-parse --show-toplevel)\"` is refused and never needed, and a `cd` that ",
    "does run stays in effect for the later calls.\n",
    "- Write paths and commit ids out in each command instead of keeping them in variables.\n",
    "- When a call is refused, compare it with the list above and send the plain form once, or ",
    "use Read, Grep or Glob. Do not try further spellings.\n",
    "- When the question needs something this mode refuses, such as running tests or a build or ",
    "editing a file, do not attempt it: say what you would do and why. The reviewer can switch ",
    "this conversation to Auto in the conversation's menu."
);

/// Auto, Claude Code. Never says "read only" (test `an_auto_brief_never_says_read_only`).
const AUTO_CLAUDE: &str = concat!(
    "Access: auto.\n",
    "This session runs in Claude Code's auto mode with the reviewer's own settings, skills, ",
    "hooks, MCP servers and signed-in tools, as the reviewer's user on this computer.\n",
    "\n",
    "Runs:\n",
    "- Every tool Claude Code gives you. Reading, and editing files in the checkout, runs at ",
    "once.\n",
    "- Other calls (commands, the network, files elsewhere) pass Claude Code's own safety check ",
    "first. A call it blocks does not run and comes back with the reason: do not retry it in ",
    "another form; say what you wanted to do, or ask the reviewer.\n",
    "- What Claude Code asks, and what you ask with AskUserQuestion, shows to the reviewer in the ",
    "conversation. The turn waits for the answer, so ask only when you cannot go on without it.\n",
    "\n",
    "The checkout:\n",
    "- It is Code View's own detached checkout of the pull request's head commit; no branch is ",
    "checked out. You start in its root, and the paths in this prompt are relative to it.\n",
    "- Your edits stay in the working tree until the reviewer copies them as a patch or discards ",
    "them. The patch holds the files as they are against the head commit, commits you add on top ",
    "included, so leave git's state as it is: what you stash, discard (`git reset --hard`, ",
    "`git checkout -- <file>`, `git clean`) or leave behind on a commit you move off is not ",
    "in it."
);

/// Read only, Codex.
const READ_ONLY_CODEX: &str = concat!(
    "Access: read only.\n",
    "Codex runs your commands in its read-only sandbox with the network off, and nothing in this ",
    "conversation can lift that: no request reaches the reviewer.\n",
    "\n",
    "Runs:\n",
    "- Reading the checkout's files and its history: `git log`, `git diff`, `git show`, ",
    "`git blame`, `git grep`, `rg`.\n",
    "\n",
    "Fails:\n",
    "- Every write: creating, changing or deleting a file, git commands that change the ",
    "repository (commit, checkout, stash, fetch), builds and tests that write their output, ",
    "installs.\n",
    "- Everything that needs the network.\n",
    "Such a command runs and ends with an access error. That is the sandbox, not a fault of the ",
    "checkout: do not retry it in another form, and do not request more permissions; none are ",
    "granted in this mode.\n",
    "\n",
    "How to work:\n",
    "- You start in the checkout's root, and the paths in this prompt are relative to it.\n",
    "- When the question needs something this mode does not allow, such as running tests or ",
    "editing a file, do not attempt it: say what you would do and why. The reviewer can switch ",
    "this conversation to Auto in the conversation's menu."
);

/// Auto, Codex. Never says "read only" (test `an_auto_brief_never_says_read_only`).
const AUTO_CODEX: &str = concat!(
    "Access: auto.\n",
    "Codex runs your commands in its workspace-write sandbox.\n",
    "\n",
    "Runs:\n",
    "- Reading, and creating and editing files in the checkout.\n",
    "- Commands that stay inside the checkout.\n",
    "\n",
    "Asks the reviewer first:\n",
    "- A change outside the checkout, and a command that needs the network (off unless the ",
    "reviewer's Codex configuration turns it on). The request shows in the conversation and the ",
    "turn waits for the answer. A declined request does not run: do not retry it in another ",
    "form.\n",
    "- Request only what the question needs, and give the reason in the request.\n",
    "\n",
    "The checkout:\n",
    "- It is Code View's own detached checkout of the pull request's head commit; no branch is ",
    "checked out. You start in its root, and the paths in this prompt are relative to it.\n",
    "- The sandbox keeps the repository's own data (`.git`) from being written, so git commands ",
    "that change it (commit, checkout, stash, fetch) fail or ask.\n",
    "- Your edits stay in the working tree until the reviewer copies them as a patch or discards ",
    "them."
);

/// The guide of a session in `access` with `agent`.
pub(crate) fn guide(access: AccessMode, agent: AgentKind) -> &'static str {
    match (access, agent) {
        (AccessMode::ReadOnly, AgentKind::Claude) => READ_ONLY_CLAUDE,
        (AccessMode::Auto, AgentKind::Claude) => AUTO_CLAUDE,
        (AccessMode::ReadOnly, AgentKind::Codex) => READ_ONLY_CODEX,
        (AccessMode::Auto, AgentKind::Codex) => AUTO_CODEX,
    }
}
