//! An agent's tree: a detached worktree of an app-owned mirror
//! ([`crate::GitMirror::checkout_detached`]) in which the pull request assistant's agent runs. In
//! Auto access the agent, or a terminal the reviewer opened there, may edit, add and delete files
//! and commit; those changes are never thrown away silently. These functions tell the caller what
//! is there ([`state`]), copy it as one patch ([`patch`]), throw it away on request ([`discard`])
//! and remove the tree ([`remove`]).
//!
//! Every command runs through `GitCommand::in_agent_tree`: a pull request wrote the files and an
//! agent's tool may have changed the config, so no hook and no fsmonitor runs, and no credential
//! goes along. Nothing here needs the network: the blobs of `head` arrived with the checkout, and
//! a missing one fails the command instead of being fetched. Every function waits on git and the
//! disk, so callers run it on `Background`, never on the UI thread.

#![warn(clippy::string_slice, clippy::indexing_slicing)]

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use review_core::{ProviderError, Result};

use crate::command::GitCommand;

/// The most changed files [`TreeChanges::files`] lists (our own bound).
pub const MAX_LISTED_FILES: usize = 200;
/// The largest patch [`patch`] returns (our own bound): 4 MiB.
pub const MAX_PATCH_BYTES: usize = 4 * 1024 * 1024;

/// What an agent's tree holds beyond `head`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeChanges {
    /// Changed paths relative to the tree, edited, new and deleted (both paths of a rename),
    /// sorted; at most [`MAX_LISTED_FILES`]. When HEAD was moved off `head` (a reset or a
    /// checkout of an older or another commit), also the paths that differ between `head` and
    /// HEAD.
    pub files: Vec<String>,
    /// How many changed paths [`Self::files`] leaves out.
    pub more: usize,
    /// Commits made on top of `head`.
    pub commits: u32,
}

impl TreeChanges {
    /// Every changed path, listed or not.
    pub fn file_count(&self) -> usize {
        self.files.len() + self.more
    }
}

/// What [`state`] finds at a tree's folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreeState {
    /// The files are those of `head`, and nothing was committed on top. A commit the agent made
    /// and then left (HEAD moved back to `head`) is not seen: only the tree's HEAD reflog, which
    /// also holds the tree's earlier heads, still names it, and [`remove`] drops that reflog.
    Clean,
    Changed(TreeChanges),
    /// The folder holds files, but its git dir is gone (the mirror was deleted or made anew):
    /// git can no longer say what changed.
    Orphaned,
    /// No folder, or one with nothing in it besides a `.git` file.
    Missing,
}

/// What the tree at `tree` holds compared with the commit `head` it was checked out at. Ignored
/// files are not reported.
pub async fn state(tree: &Path, head: &str) -> Result<TreeState> {
    if !tree.is_dir() {
        return Ok(TreeState::Missing);
    }
    if !is_registered(tree).await {
        let is_empty = holds_only_git_file(tree).await?;
        return Ok(if is_empty { TreeState::Missing } else { TreeState::Orphaned });
    }
    let git = GitCommand::in_agent_tree(tree);
    let status =
        git.run_offline(["status", "--porcelain=v1", "-z", "--untracked-files=all"]).await?;
    let mut files = status_paths(&status);
    // `behind`: commits of `head` that HEAD lacks, when HEAD was moved off `head` (a reset or a
    // checkout of another commit); `commits`: those on top.
    let range = format!("{head}...HEAD");
    let counts = git.run_offline(["rev-list", "--left-right", "--count", range.as_str()]).await?;
    let (behind, commits) = left_right_counts(&counts)?;
    if behind > 0 {
        let moved =
            git.run_offline(["diff", "--name-only", "-z", "--no-renames", head, "HEAD"]).await?;
        files.extend(name_list(&moved));
        files.sort();
        files.dedup();
    }
    if files.is_empty() && commits == 0 {
        return Ok(TreeState::Clean);
    }
    let more = files.len().saturating_sub(MAX_LISTED_FILES);
    files.truncate(MAX_LISTED_FILES);
    Ok(TreeState::Changed(TreeChanges { files, more, commits }))
}

/// Everything between `head` and the files as they are now, commits on top included, as one
/// patch that `git apply` replays on a tree at `head`, binary files included (`--binary`). The
/// tree's own index stays untouched: the files are staged into a temporary index. An error when
/// the patch is over [`MAX_PATCH_BYTES`] or holds text that is not UTF-8.
pub async fn patch(tree: &Path, head: &str) -> Result<String> {
    ensure_registered(tree).await?;
    let index = TempIndex::new();
    let git = GitCommand::in_agent_tree(tree).with_index_file(&index.0);
    git.run_offline(["read-tree", head]).await?;
    git.run_offline(["add", "-A"]).await?;
    // The prefixes and the colour stay git's defaults whatever the user's config says, so
    // `git apply` takes the patch as it is.
    let diff = [
        "diff",
        "--cached",
        "--binary",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        head,
    ];
    let Some(patch) = git.run_offline_bounded(diff, MAX_PATCH_BYTES).await? else {
        return Err(ProviderError::Local(too_large(MAX_PATCH_BYTES)));
    };
    String::from_utf8(patch).map_err(|_| {
        ProviderError::Local(
            "The changes hold text that is not UTF-8 and cannot be copied as a patch.".into(),
        )
    })
}

/// Leaves the tree clean at `head`: commits on top, edits and new files go, repositories an agent
/// made inside the tree too (`-ff`); ignored files stay (no `-x`).
pub async fn discard(tree: &Path, head: &str) -> Result<()> {
    ensure_registered(tree).await?;
    let git = GitCommand::in_agent_tree(tree);
    git.run_offline(["reset", "--quiet", "--hard", head]).await?;
    git.run_offline(["clean", "--quiet", "-ffd"]).await?;
    Ok(())
}

/// Removes the tree at `tree` and its registration in the mirror at `mirror_git_dir`; a tree
/// whose registration is already gone loses its folder, and a mirror that is gone has nothing to
/// prune. It never checks for changes: the caller asks [`state`] first.
pub async fn remove(mirror_git_dir: &Path, tree: &Path) -> Result<()> {
    let mirror = GitCommand::new(mirror_git_dir, None);
    if is_registered(tree).await {
        mirror
            .run_offline([
                OsStr::new("worktree"),
                OsStr::new("remove"),
                OsStr::new("--force"),
                tree.as_os_str(),
            ])
            .await?;
    } else if tree.exists() {
        tokio::fs::remove_dir_all(tree).await?;
    }
    if mirror_git_dir.join("HEAD").is_file() {
        mirror.run_offline(["worktree", "prune"]).await?;
    }
    Ok(())
}

/// True when the tree's `.git` file names a git dir that still exists.
async fn is_registered(tree: &Path) -> bool {
    let gitfile = tree.join(".git");
    let Ok(link) = tokio::fs::read_to_string(&gitfile).await else {
        return false;
    };
    let Some(git_dir) = link.trim().strip_prefix("gitdir:").map(|path| Path::new(path.trim()))
    else {
        return false;
    };
    let git_dir = if git_dir.is_absolute() { git_dir.to_path_buf() } else { tree.join(git_dir) };
    git_dir.join("HEAD").is_file()
}

/// An error for a tree that [`state`] calls orphaned or missing. Without its own git dir, git
/// would look for a repository in the folders above the tree and act on that one.
async fn ensure_registered(tree: &Path) -> Result<()> {
    if is_registered(tree).await {
        return Ok(());
    }
    Err(ProviderError::Local(format!(
        "{} is no longer a checkout of the app's repository copy.",
        tree.display()
    )))
}

/// True when `tree` holds nothing but (maybe) its `.git` file.
async fn holds_only_git_file(tree: &Path) -> Result<bool> {
    let mut entries = tokio::fs::read_dir(tree).await?;
    while let Some(entry) = entries.next_entry().await? {
        if entry.file_name() != ".git" {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The paths of `git status --porcelain=v1 -z`, sorted and without repeats: `XY path` records,
/// a rename or copy followed by a record with its source path.
fn status_paths(status: &[u8]) -> Vec<String> {
    let mut paths = Vec::new();
    let mut records = status.split(|byte| *byte == 0).filter(|record| !record.is_empty());
    while let Some(record) = records.next() {
        let (Some(code), Some(path)) = (record.first(), record.get(3..)) else { continue };
        paths.push(String::from_utf8_lossy(path).into_owned());
        let has_source = matches!(code, b'R' | b'C') || matches!(record.get(1), Some(b'R' | b'C'));
        if has_source && let Some(source) = records.next() {
            paths.push(String::from_utf8_lossy(source).into_owned());
        }
    }
    paths.sort();
    paths.dedup();
    paths
}

/// The `<left>\t<right>` of `rev-list --left-right --count`.
fn left_right_counts(output: &[u8]) -> Result<(u32, u32)> {
    let text = String::from_utf8_lossy(output);
    let mut counts = text.split_whitespace().map(str::parse::<u32>);
    match (counts.next(), counts.next(), counts.next()) {
        (Some(Ok(left)), Some(Ok(right)), None) => Ok((left, right)),
        _ => Err(ProviderError::Local(format!("git rev-list gave no counts: {}", text.trim()))),
    }
}

/// The paths of `diff --name-only -z`.
fn name_list(output: &[u8]) -> impl Iterator<Item = String> + '_ {
    output
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
        .map(|name| String::from_utf8_lossy(name).into_owned())
}

/// "The changes are too large to copy as a patch (over 4.0 MB)." for a patch over `bound`
/// bytes: the read stops at the bound, so the full size is never known.
fn too_large(bound: usize) -> String {
    const MIB: usize = 1024 * 1024;
    let tenths = bound.saturating_mul(10) / MIB;
    format!(
        "The changes are too large to copy as a patch (over {}.{} MB).",
        tenths / 10,
        tenths % 10
    )
}

/// A temporary index file in the temp folder, removed when dropped. `read-tree` creates it.
struct TempIndex(PathBuf);

impl TempIndex {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("codeview-patch-index-{}-{number}", std::process::id());
        Self(std::env::temp_dir().join(name))
    }
}

impl Drop for TempIndex {
    fn drop(&mut self) {
        // A file left in the temp folder harms nothing, and git may not have written one.
        let _left_in_temp = std::fs::remove_file(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::{left_right_counts, status_paths, too_large};

    #[test]
    fn left_right_counts_read_behind_and_ahead() {
        assert_eq!(left_right_counts(b"2\t5\n").unwrap(), (2, 5));
        assert!(left_right_counts(b"7\n").is_err());
    }

    #[test]
    fn status_records_give_every_path_once() {
        let status =
            b" M src/a.rs\0?? new file.txt\0 D gone.rs\0R  moved.rs\0old.rs\0M  src/a.rs\0";
        assert_eq!(
            status_paths(status),
            ["gone.rs", "moved.rs", "new file.txt", "old.rs", "src/a.rs"]
        );
    }

    #[test]
    fn the_size_error_names_the_size() {
        assert_eq!(
            too_large(super::MAX_PATCH_BYTES),
            "The changes are too large to copy as a patch (over 4.0 MB)."
        );
    }
}
