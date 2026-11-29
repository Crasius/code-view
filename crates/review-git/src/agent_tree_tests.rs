//! An agent's tree over a local origin served by `file://`: a mirror and its detached tree, built
//! the way `mirror_tests.rs` builds them, then changed by hand as an agent would.

use std::path::{Path, PathBuf};

use review_core::ProviderError;

use crate::GitMirror;
use crate::agent_tree::{self, TreeChanges, TreeState};
use crate::test_repo::{Scratch, file_remote, git, numbered_lines, write};

/// Bytes git takes as binary (they hold NUL).
const BINARY: &[u8] = &[0, 1, 2, 3, 255, 254, 0, 10, 0, 7];

/// A mirror of an origin with a source file, a doc, a binary file, a file to delete and a
/// `.gitignore` for `target/`, and the agent's tree `assistant/pr-1` at its one commit.
struct Fixture {
    scratch: Scratch,
    mirror: GitMirror,
    head: String,
    tree: PathBuf,
}

async fn fixture(name: &str) -> Fixture {
    let scratch = Scratch::new(name);
    let origin = scratch.origin();
    write(&origin, "src/lib.rs", numbered_lines("", 20));
    write(&origin, "docs/old.md", "# Title\n\nText that stays the same across the rename.\n");
    write(&origin, "logo.bin", BINARY);
    write(&origin, "delete-me.txt", "going\n");
    write(&origin, ".gitignore", "target/\n");
    git(&origin, &["add", "-A"]);
    git(&origin, &["commit", "-q", "-m", "base"]);
    let head = git(&origin, &["rev-parse", "HEAD"]);

    let mirror = GitMirror::open(&scratch.0.join("cache"), &file_remote(&origin)).await.unwrap();
    let refs = vec!["refs/heads/main".to_owned()];
    mirror.ensure_commits(&refs, &[&head], &|_| {}).await.unwrap();
    let tree = scratch.0.join("assistant").join("pr-1");
    mirror.checkout_detached(&head, &tree).await.unwrap();
    Fixture { scratch, mirror, head, tree }
}

/// What an agent does: a commit on top, then an edit, a new file, a deletion, a rename, an
/// ignored file and a changed binary file.
fn change_like_an_agent(tree: &Path) {
    write(tree, "committed.txt", "made by the agent\n");
    git(tree, &["add", "committed.txt"]);
    git(tree, &["commit", "-q", "-m", "agent work"]);
    write(tree, "src/lib.rs", numbered_lines("", 20).replace("line 5\n", "line five\n"));
    write(tree, "notes/new.txt", "new\n");
    std::fs::remove_file(tree.join("delete-me.txt")).unwrap();
    git(tree, &["mv", "docs/old.md", "docs/new.md"]);
    write(tree, "target/out.o", "ignored\n");
    write(tree, "logo.bin", [BINARY, BINARY].concat());
}

/// The tree's git dir in the mirror is gone, as after the mirror was deleted.
fn unregister(mirror: &GitMirror, tree: &Path) {
    let name = tree.file_name().unwrap();
    std::fs::remove_dir_all(mirror.git_dir().join("worktrees").join(name)).unwrap();
}

#[tokio::test]
async fn state_tells_clean_changed_orphaned_and_missing_apart() {
    let Fixture { scratch, mirror, head, tree } = fixture("tree-state").await;
    assert_eq!(agent_tree::state(&tree, &head).await.unwrap(), TreeState::Clean);

    change_like_an_agent(&tree);
    let changes = TreeChanges {
        files: [
            "delete-me.txt",
            "docs/new.md",
            "docs/old.md",
            "logo.bin",
            "notes/new.txt",
            "src/lib.rs",
        ]
        .map(str::to_owned)
        .into(),
        more: 0,
        commits: 1,
    };
    assert_eq!(changes.file_count(), 6);
    assert_eq!(
        agent_tree::state(&tree, &head).await.unwrap(),
        TreeState::Changed(changes),
        "the ignored file is not reported"
    );

    let missing = scratch.0.join("assistant").join("pr-9");
    assert_eq!(agent_tree::state(&missing, &head).await.unwrap(), TreeState::Missing);
    write(&missing, ".git", "gitdir: /nowhere/worktrees/pr-9\n");
    assert_eq!(agent_tree::state(&missing, &head).await.unwrap(), TreeState::Missing);

    unregister(&mirror, &tree);
    assert_eq!(agent_tree::state(&tree, &head).await.unwrap(), TreeState::Orphaned);
}

/// Regression: a tree whose HEAD was moved back off `head` without new commits read as clean,
/// though its files were no longer those of `head`.
#[tokio::test]
async fn a_head_moved_back_is_a_change() {
    let Fixture { scratch: _scratch, mirror: _mirror, head: base, tree } =
        fixture("tree-state-moved").await;
    write(&tree, "committed.txt", "made by the agent\n");
    git(&tree, &["add", "committed.txt"]);
    git(&tree, &["commit", "-q", "-m", "agent work"]);
    let head = git(&tree, &["rev-parse", "HEAD"]);
    git(&tree, &["checkout", "-q", "--detach", &base]);

    let changes = TreeChanges { files: vec!["committed.txt".to_owned()], more: 0, commits: 0 };
    assert_eq!(agent_tree::state(&tree, &head).await.unwrap(), TreeState::Changed(changes));
    assert!(agent_tree::patch(&tree, &head).await.unwrap().contains("committed.txt"));
}

#[tokio::test]
async fn a_long_list_of_changes_is_cut_and_counted() {
    // `..` would drop the scratch folder at once.
    let Fixture { scratch: _scratch, mirror: _mirror, head, tree } =
        fixture("tree-state-many").await;
    for number in 0..205 {
        write(&tree, &format!("many/{number:03}.txt"), "x\n");
    }
    let TreeState::Changed(changes) = agent_tree::state(&tree, &head).await.unwrap() else {
        panic!("the tree changed");
    };
    assert_eq!(changes.files.len(), agent_tree::MAX_LISTED_FILES);
    assert_eq!(changes.files.first().map(String::as_str), Some("many/000.txt"));
    assert_eq!(changes.more, 5);
    assert_eq!(changes.file_count(), 205);
}

/// The patch replays every change on a fresh tree at `head`, binary files and the commit on top
/// included, and leaves the agent's tree, its index included, as it was.
#[tokio::test]
async fn a_patch_replays_the_changes_on_a_fresh_tree() {
    let Fixture { scratch, mirror, head, tree } = fixture("tree-patch").await;
    write(&tree, "new.bin", BINARY);
    change_like_an_agent(&tree);
    let status_before = git(&tree, &["status", "--porcelain"]);

    let patch = agent_tree::patch(&tree, &head).await.unwrap();
    assert_eq!(git(&tree, &["status", "--porcelain"]), status_before, "the tree's index stays");
    assert!(!patch.contains("target/out.o"), "ignored files stay out:\n{patch}");

    let fresh = scratch.0.join("assistant").join("pr-2");
    mirror.checkout_detached(&head, &fresh).await.unwrap();
    let patch_file = scratch.0.join("changes.patch");
    std::fs::write(&patch_file, &patch).unwrap();
    git(&fresh, &["apply", "--binary", &patch_file.display().to_string()]);

    let files =
        ["src/lib.rs", "notes/new.txt", "docs/new.md", "logo.bin", "new.bin", "committed.txt"];
    for file in files {
        let replayed = std::fs::read(fresh.join(file)).unwrap();
        assert_eq!(replayed, std::fs::read(tree.join(file)).unwrap(), "{file}");
    }
    assert!(!fresh.join("delete-me.txt").exists());
    assert!(!fresh.join("docs/old.md").exists());
}

#[tokio::test]
async fn a_patch_over_the_bound_is_an_error_that_says_so() {
    let Fixture { scratch: _scratch, mirror: _mirror, head, tree } =
        fixture("tree-patch-large").await;
    write(&tree, "large.txt", numbered_lines("a long generated line of text ", 150_000));

    let error = agent_tree::patch(&tree, &head).await.unwrap_err();
    let ProviderError::Local(message) = error else { panic!("a local error: {error:?}") };
    assert!(message.starts_with("The changes are too large to copy as a patch ("), "{message}");
    assert!(message.ends_with(" MB)."), "{message}");
}

/// Discarding keeps ignored files; removing takes the tree and its registration, also when the
/// registration is gone already.
#[tokio::test]
async fn discard_and_remove_leave_nothing_behind() {
    let Fixture { scratch, mirror, head, tree } = fixture("tree-discard").await;
    change_like_an_agent(&tree);
    // Regression: `clean -fd` left a repository the agent made inside the tree.
    let nested = tree.join("nested");
    write(&nested, "inside.txt", "x\n");
    git(&nested, &["init", "-q"]);

    agent_tree::discard(&tree, &head).await.unwrap();
    assert!(!nested.exists(), "a nested repository goes too");
    assert_eq!(agent_tree::state(&tree, &head).await.unwrap(), TreeState::Clean);
    assert_eq!(git(&tree, &["rev-parse", "HEAD"]), head);
    assert!(tree.join("target/out.o").exists(), "ignored files stay");
    assert!(tree.join("docs/old.md").exists());

    agent_tree::remove(mirror.git_dir(), &tree).await.unwrap();
    assert!(!tree.exists());
    assert!(!git(mirror.git_dir(), &["worktree", "list"]).contains("pr-1"));

    let other = scratch.0.join("assistant").join("pr-2");
    mirror.checkout_detached(&head, &other).await.unwrap();
    unregister(&mirror, &other);
    agent_tree::remove(mirror.git_dir(), &other).await.unwrap();
    assert!(!other.exists());
    assert!(agent_tree::discard(&other, &head).await.is_err(), "no tree, no git above it");
}

/// Regression: removing an orphaned tree whose mirror is gone deleted the folder, then failed on
/// the mirror's `worktree prune`.
#[tokio::test]
async fn removing_a_tree_whose_mirror_is_gone_succeeds() {
    let Fixture { scratch, mirror, head, tree } = fixture("tree-remove-orphan").await;
    write(&tree, "notes/new.txt", "new\n");
    // Renamed, not deleted: the same for the tree, and no read-only pack file to fight.
    std::fs::rename(mirror.git_dir(), scratch.0.join("mirror-gone")).unwrap();
    assert_eq!(agent_tree::state(&tree, &head).await.unwrap(), TreeState::Orphaned);

    agent_tree::remove(mirror.git_dir(), &tree).await.unwrap();
    assert!(!tree.exists());
}

/// Writes a hook script at `path` that leaves `marker` when git runs it.
fn marker_script(path: &Path, marker: &Path) {
    let marker = marker.display().to_string().replace('\\', "/");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, format!("#!/bin/sh\necho ran > \"{marker}\"\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

/// Regression: a `post-checkout` hook that a pull request's hook manager configured ran under
/// the app's own checkout, which carries the host's authorization.
#[tokio::test]
async fn no_hook_runs_when_a_tree_is_added_or_moved() {
    let Fixture { scratch, mirror, head, tree } = fixture("tree-hooks").await;
    let marker = scratch.0.join("hook-ran");
    let hooks = scratch.0.join("planted-hooks");
    marker_script(&hooks.join("post-checkout"), &marker);
    marker_script(&mirror.git_dir().join("hooks").join("post-checkout"), &marker);
    let hooks = hooks.display().to_string().replace('\\', "/");
    git(mirror.git_dir(), &["config", "core.hooksPath", &hooks]);

    let other = scratch.0.join("assistant").join("pr-2");
    mirror.checkout_detached(&head, &other).await.unwrap();
    mirror.checkout_detached(&head, &tree).await.unwrap();
    assert!(!marker.exists(), "a hook ran");
}

/// Regression: an fsmonitor command an agent's tool configured ran under the app's status.
#[tokio::test]
async fn no_fsmonitor_runs_when_the_state_is_read() {
    let Fixture { scratch, head, tree, .. } = fixture("tree-fsmonitor").await;
    let marker = scratch.0.join("fsmonitor-ran");
    let script = scratch.0.join("fsmonitor.sh");
    marker_script(&script, &marker);
    let script = script.display().to_string().replace('\\', "/");
    git(&tree, &["config", "core.fsmonitor", &script]);

    write(&tree, "notes/new.txt", "new\n");
    assert!(matches!(agent_tree::state(&tree, &head).await.unwrap(), TreeState::Changed(_)));
    assert!(!marker.exists(), "the fsmonitor command ran");
}
