//! The agent's checkout: a detached working tree of the pull request's head commit, made from the
//! page's git mirror under the cache folder (`agent-checkouts/<repository hash>-<number>`), so the
//! agent can read and grep the whole repository as of the pull request. A checkout already at the
//! head is reused as it is. At most [`MAX_CHECKOUTS`] stay (our own budget): the least recently
//! used leave through [`agent_tree::remove`].
//!
//! An agent in Auto, or a terminal the reviewer opened there, may have changed the checkout, and
//! those changes are the user's: nothing here throws them away unasked. Before the tree moves,
//! [`prepare`] asks [`agent_tree::state`] against the commit the app last moved it to
//! ([`moved_to`], kept in the tree's git dir). A clean tree moves; a changed one moves only on
//! [`OnChanges::Discard`], stays where it is on [`OnChanges::Keep`] and otherwise comes back as
//! [`Prepared::Changed`] for the user to decide; a tree already at the head is used as it is,
//! changes and all. A tree that lost its repository copy is emptied only when no agent-work
//! marker says something wrote there, or removed whole on [`OnChanges::Discard`]. The marker stays
//! until the work is gone: a discard, a removal or a missing folder clears it, a clean state never
//! does, since a terminal in the checkout may write there after it was read. Eviction skips a
//! changed tree and a marked one without its repository copy; a marked, clean tree with its copy
//! may leave. Everything here waits on git and the disk and runs inside the background job that
//! prepares the checkout.
#![warn(clippy::string_slice, clippy::indexing_slicing)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use review_git::GitMirror;
use review_git::agent_tree::{self, TreeChanges, TreeState};
use review_store::{AppPaths, agent_checkouts_dir, clear_agent_work, has_agent_work, stable_hash};

/// Checkouts kept; each is a full working tree of its repository.
pub(crate) const MAX_CHECKOUTS: usize = 5;

/// The file in the tree's git dir that names the commit the app last moved the tree to.
const MOVED_TO: &str = "codeview-head";

/// The checkout the agent reads, and its commit.
pub(crate) struct Checkout {
    pub dir: PathBuf,
    pub head: String,
}

/// What [`prepare`] does with a tree that holds changes and would have to move.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum OnChanges {
    /// Leaves the tree untouched and reports the changes.
    #[default]
    Ask,
    /// Throws the changes away, then moves.
    Discard,
    /// Leaves the tree at its commit and uses it there.
    Keep,
}

/// How [`prepare`] ended.
pub(crate) enum Prepared {
    Ready(Checkout),
    /// The tree holds changes and was left as it is.
    Changed(TreeChanges),
    /// The tree lost its repository copy and is marked: it may hold an agent's changes.
    Orphaned,
}

/// The checkout folder of pull request `number` of `repository_key`.
pub(crate) fn dir(paths: &AppPaths, repository_key: &str, number: u64) -> PathBuf {
    agent_checkouts_dir(paths).join(format!("{}-{number}", stable_hash(repository_key)))
}

/// Puts the checkout at `dest` on `head`, as `on_changes` says for a changed tree, and drops the
/// least recently used others. Returns what became of it, or git's message.
pub(crate) async fn prepare(
    git: Arc<GitMirror>,
    head: String,
    dest: PathBuf,
    on_changes: OnChanges,
) -> Result<Prepared, String> {
    let at = moved_to(&dest);
    // A registered tree whose HEAD names a branch and that no move recorded: git's own HEAD.
    let base = at.clone().unwrap_or_else(|| "HEAD".to_owned());
    let state = agent_tree::state(&dest, &base).await.map_err(|error| error.to_string())?;
    let is_at_head = at.as_deref() == Some(head.as_str());
    match state {
        // No folder: whatever an agent wrote there is gone.
        TreeState::Missing => forget_work(&dest),
        // The user chose to start over: the folder goes whole, with or without its `.git` file.
        TreeState::Orphaned if on_changes == OnChanges::Discard => {
            let removed = agent_tree::remove(git.git_dir(), &dest).await;
            removed.map_err(|error| error.to_string())?;
            forget_work(&dest);
        }
        TreeState::Orphaned => {
            if has_agent_work(&dest) {
                return Ok(Prepared::Orphaned);
            }
        }
        // Clean now says nothing about later: a terminal the user opened in the checkout may
        // still write there, and nothing would mark the tree again. Its marker stays.
        TreeState::Clean => {}
        TreeState::Changed(_) if is_at_head => return Ok(ready(dest, head).await),
        TreeState::Changed(changes) => match on_changes {
            OnChanges::Ask => return Ok(Prepared::Changed(changes)),
            OnChanges::Keep => return Ok(ready(dest, at.unwrap_or(head)).await),
            OnChanges::Discard => {
                agent_tree::discard(&dest, &base).await.map_err(|error| error.to_string())?;
                forget_work(&dest);
            }
        },
    }
    if !is_at_head {
        git.checkout_detached(&head, &dest).await.map_err(|error| error.to_string())?;
        record_move(&dest, &head)?;
    }
    Ok(ready(dest, head).await)
}

/// The tree is in use at `head`: it counts as the most recent, and the budget is kept.
async fn ready(dest: PathBuf, head: String) -> Prepared {
    mark_used(&dest);
    evict(&dest).await;
    Prepared::Ready(Checkout { dir: dest, head })
}

/// Clears the agent-work marker of a tree whose work is gone: discarded, removed or never there.
/// Never for a tree found clean, which a terminal may still write to. A marker left behind by a
/// failed clear only keeps the repository copy longer; the next discard or removal clears it.
fn forget_work(dest: &Path) {
    let _kept_until_next_time = clear_agent_work(dest);
}

/// The commit the app last moved the tree at `dest` to; for a tree an older build made, which
/// recorded none, the commit its HEAD names. Reads the disk: call it on `Background`.
pub(crate) fn moved_to(dest: &Path) -> Option<String> {
    let recorded = std::fs::read_to_string(git_dir_of(dest)?.join(MOVED_TO));
    match recorded {
        Ok(text) => as_commit(&text),
        Err(_) => detached_head(dest),
    }
}

/// Writes `head` as the commit the tree at `dest` stands on.
fn record_move(dest: &Path, head: &str) -> Result<(), String> {
    let Some(git_dir) = git_dir_of(dest) else {
        return Err(format!("{} is not a checkout of the repository copy.", dest.display()));
    };
    std::fs::write(git_dir.join(MOVED_TO), head)
        .map_err(|error| format!("Could not note the checkout's commit: {error}"))
}

/// The commit a detached checkout is at, read from its git files without starting git.
fn detached_head(checkout: &Path) -> Option<String> {
    as_commit(&std::fs::read_to_string(git_dir_of(checkout)?.join("HEAD")).ok()?)
}

/// `text` when it is a commit id.
fn as_commit(text: &str) -> Option<String> {
    let text = text.trim();
    let is_commit = text.len() >= 40 && text.bytes().all(|byte| byte.is_ascii_hexdigit());
    is_commit.then(|| text.to_owned())
}

/// The worktree's own folder in the mirror (`<mirror>/worktrees/<name>`), from its `.git` file.
fn git_dir_of(checkout: &Path) -> Option<PathBuf> {
    let link = std::fs::read_to_string(checkout.join(".git")).ok()?;
    let dir = link.trim().strip_prefix("gitdir:")?.trim();
    let dir = Path::new(dir);
    Some(if dir.is_absolute() { dir.to_path_buf() } else { checkout.join(dir) })
}

/// Using a checkout stamps its `.git` file, which orders the checkouts by last use.
fn mark_used(checkout: &Path) {
    if let Ok(file) = std::fs::File::options().write(true).open(checkout.join(".git")) {
        // A checkout without the stamp only goes earlier when the budget is full.
        let _unstamped = file.set_modified(review_core::clock::system_now());
    }
}

fn used_checkouts(root: &Path) -> Vec<(PathBuf, SystemTime)> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .map(|path| {
            let used = path
                .join(".git")
                .metadata()
                .and_then(|metadata| metadata.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            (path, used)
        })
        .collect()
}

/// Which checkouts may leave so that `budget` stay, `keep` among them.
#[derive(Debug, PartialEq, Eq)]
struct Eviction {
    /// How many must leave.
    excess: usize,
    /// The others, least recently used first.
    oldest_first: Vec<PathBuf>,
}

fn eviction(checkouts: &[(PathBuf, SystemTime)], keep: &Path, budget: usize) -> Eviction {
    let mut others: Vec<&(PathBuf, SystemTime)> =
        checkouts.iter().filter(|(path, _)| path != keep).collect();
    let excess = others.len().saturating_sub(budget.saturating_sub(1));
    others.sort_by_key(|(_, used)| *used);
    Eviction { excess, oldest_first: others.into_iter().map(|(path, _)| path.clone()).collect() }
}

/// Removes the least recently used checkouts beyond the budget, passing over those that hold an
/// agent's work: they stay, and no other checkout leaves in their place beyond the excess.
async fn evict(dest: &Path) {
    let Some(root) = dest.parent() else {
        return;
    };
    let Eviction { mut excess, oldest_first } =
        eviction(&used_checkouts(root), dest, MAX_CHECKOUTS);
    for old in oldest_first {
        if excess == 0 {
            break;
        }
        if holds_work(&old).await {
            continue;
        }
        excess -= 1;
        remove(&old).await;
    }
}

/// True for a tree with changes, a marked tree without its repository copy, and a tree whose
/// state git could not tell.
async fn holds_work(checkout: &Path) -> bool {
    let base = moved_to(checkout).unwrap_or_else(|| "HEAD".to_owned());
    match agent_tree::state(checkout, &base).await {
        Ok(TreeState::Changed(_)) | Err(_) => true,
        Ok(TreeState::Orphaned) => has_agent_work(checkout),
        Ok(TreeState::Clean | TreeState::Missing) => false,
    }
}

/// Removes a checkout and its registration in its mirror, then its marker. A checkout without a
/// `.git` file names no mirror: its folder goes, and nothing is left at its path to prune. A
/// failed removal is tried again by the next eviction.
async fn remove(checkout: &Path) {
    let mirror = git_dir_of(checkout)
        .and_then(|dir| dir.parent().and_then(Path::parent).map(Path::to_path_buf))
        .unwrap_or_else(|| checkout.to_path_buf());
    if agent_tree::remove(&mirror, checkout).await.is_ok() {
        forget_work(checkout);
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use cv_testkit::{ScratchDir, file_url, git, serve_partial_clones};
    use review_core::GitRemote;
    use review_store::mark_agent_work;

    use super::*;

    #[test]
    fn the_least_recently_used_checkouts_go_first_and_the_current_one_stays() {
        let at = |seconds| SystemTime::UNIX_EPOCH + Duration::from_secs(seconds);
        let checkouts: Vec<(PathBuf, SystemTime)> = [("a", 5), ("b", 1), ("c", 9), ("d", 3)]
            .into_iter()
            .map(|(name, used)| (PathBuf::from(name), at(used)))
            .collect();
        let order = |names: &[&str]| names.iter().map(PathBuf::from).collect::<Vec<_>>();
        let kept_b = eviction(&checkouts, Path::new("b"), 2);
        assert_eq!(kept_b, Eviction { excess: 2, oldest_first: order(&["d", "a", "c"]) });
        assert_eq!(eviction(&checkouts, Path::new("new"), 4).excess, 1);
        assert_eq!(eviction(&checkouts, Path::new("a"), 5).excess, 0, "within the budget");
    }

    /// An origin with one file at two commits, a mirror of both under `cache`, and the folder the
    /// checkouts go to.
    struct Fixture {
        _scratch: ScratchDir,
        git: Arc<GitMirror>,
        first: String,
        second: String,
        root: PathBuf,
    }

    async fn fixture(name: &str) -> Fixture {
        let scratch = ScratchDir::new(name);
        let origin = scratch.path().join("origin");
        std::fs::create_dir_all(&origin).unwrap();
        git(&origin, &["init", "-q", "-b", "main"]);
        serve_partial_clones(&origin);
        std::fs::write(origin.join("lib.rs"), "first\n").unwrap();
        git(&origin, &["add", "-A"]);
        git(&origin, &["commit", "-q", "-m", "first"]);
        let first = git(&origin, &["rev-parse", "HEAD"]);
        std::fs::write(origin.join("lib.rs"), "second\n").unwrap();
        git(&origin, &["commit", "-q", "-am", "second"]);
        let second = git(&origin, &["rev-parse", "HEAD"]);
        let remote = GitRemote { clone_url: file_url(&origin), authorization_header: None };
        let mirror = GitMirror::open(&scratch.path().join("cache"), &remote).await.unwrap();
        let refs = vec!["refs/heads/main".to_owned()];
        mirror.ensure_commits(&refs, &[&first, &second], &|_| {}).await.unwrap();
        let root = scratch.path().join("checkouts");
        std::fs::create_dir_all(&root).unwrap();
        Fixture { _scratch: scratch, git: Arc::new(mirror), first, second, root }
    }

    impl Fixture {
        async fn prepare(&self, name: &str, head: &str, on_changes: OnChanges) -> Prepared {
            let dest = self.root.join(name);
            prepare(self.git.clone(), head.to_owned(), dest, on_changes).await.unwrap()
        }

        /// A checkout `name` at the first commit, with an edited file and a new one.
        async fn changed(&self, name: &str) -> PathBuf {
            self.prepare(name, &self.first, OnChanges::Ask).await;
            let dest = self.root.join(name);
            std::fs::write(dest.join("lib.rs"), "edited\n").unwrap();
            std::fs::write(dest.join("new.txt"), "new\n").unwrap();
            dest
        }
    }

    fn read(dest: &Path) -> String {
        std::fs::read_to_string(dest.join("lib.rs")).unwrap()
    }

    fn head_of(dest: &Path) -> String {
        git(dest, &["rev-parse", "HEAD"])
    }

    /// Regression: a clean state cleared the marker, though a terminal in the checkout may still
    /// write there after it was read and nothing would mark the tree again.
    #[tokio::test]
    async fn a_clean_checkout_moves_notes_the_commit_and_keeps_its_marker() {
        let fixture = fixture("checkout-clean-moves").await;
        let dest = fixture.root.join("pr");
        fixture.prepare("pr", &fixture.first, OnChanges::Ask).await;
        mark_agent_work(&dest).unwrap();
        let moved = fixture.prepare("pr", &fixture.second, OnChanges::Ask).await;
        assert!(matches!(moved, Prepared::Ready(Checkout { head, .. }) if head == fixture.second));
        assert_eq!(read(&dest), "second\n");
        assert_eq!(moved_to(&dest).as_deref(), Some(fixture.second.as_str()));
        assert!(has_agent_work(&dest), "found clean, moved, still marked");
    }

    /// The agent's commit on top of the recorded one is a change: without the record, the tree
    /// would count as clean at its own HEAD and the move would drop the commit.
    #[tokio::test]
    async fn a_commit_the_agent_made_is_asked_about_and_kept() {
        let fixture = fixture("checkout-agent-commit").await;
        let dest = fixture.root.join("pr");
        fixture.prepare("pr", &fixture.first, OnChanges::Ask).await;
        std::fs::write(dest.join("lib.rs"), "agent\n").unwrap();
        git(&dest, &["commit", "-q", "-am", "agent"]);
        let agent_commit = head_of(&dest);

        let asked = fixture.prepare("pr", &fixture.second, OnChanges::Ask).await;
        let Prepared::Changed(changes) = asked else { panic!("the commit is reported") };
        assert_eq!((changes.commits, changes.files.len()), (1, 0), "committed, nothing loose");
        assert_eq!((read(&dest).as_str(), head_of(&dest)), ("agent\n", agent_commit));
    }

    #[tokio::test]
    async fn a_changed_checkout_is_asked_about_and_keeps_its_files() {
        let fixture = fixture("checkout-changed-asks").await;
        let dest = fixture.changed("pr").await;
        let asked = fixture.prepare("pr", &fixture.second, OnChanges::Ask).await;
        let Prepared::Changed(changes) = asked else { panic!("the changes are reported") };
        assert_eq!(changes.files, ["lib.rs", "new.txt"]);
        assert_eq!((read(&dest).as_str(), head_of(&dest)), ("edited\n", fixture.first.clone()));
        assert!(dest.join("new.txt").is_file());
    }

    #[tokio::test]
    async fn discard_moves_a_changed_checkout_without_its_changes() {
        let fixture = fixture("checkout-changed-discard").await;
        let dest = fixture.changed("pr").await;
        mark_agent_work(&dest).unwrap();
        let moved = fixture.prepare("pr", &fixture.second, OnChanges::Discard).await;
        assert!(matches!(moved, Prepared::Ready(_)));
        assert_eq!((read(&dest).as_str(), head_of(&dest)), ("second\n", fixture.second.clone()));
        assert!(!dest.join("new.txt").exists(), "the new file is gone");
        assert!(!has_agent_work(&dest), "the discard clears the marker");
    }

    #[tokio::test]
    async fn keep_leaves_a_changed_checkout_at_its_commit() {
        let fixture = fixture("checkout-changed-keep").await;
        let dest = fixture.changed("pr").await;
        let kept = fixture.prepare("pr", &fixture.second, OnChanges::Keep).await;
        assert!(matches!(kept, Prepared::Ready(Checkout { head, .. }) if head == fixture.first));
        assert_eq!((read(&dest).as_str(), head_of(&dest)), ("edited\n", fixture.first.clone()));
    }

    #[tokio::test]
    async fn a_changed_checkout_already_at_the_head_is_used_as_it_is() {
        let fixture = fixture("checkout-changed-at-head").await;
        let dest = fixture.changed("pr").await;
        let same = fixture.prepare("pr", &fixture.first, OnChanges::Ask).await;
        assert!(matches!(same, Prepared::Ready(Checkout { head, .. }) if head == fixture.first));
        assert_eq!(read(&dest), "edited\n");
    }

    /// The tree's git dir in the mirror goes, as when the repository copy was made anew.
    fn orphan(dest: &Path) {
        std::fs::remove_dir_all(git_dir_of(dest).unwrap()).unwrap();
        std::fs::write(dest.join("lib.rs"), "agent's work\n").unwrap();
    }

    #[tokio::test]
    async fn an_orphaned_checkout_with_a_marker_stays_until_discarded() {
        let fixture = fixture("checkout-orphaned-marked").await;
        let dest = fixture.root.join("pr");
        fixture.prepare("pr", &fixture.first, OnChanges::Ask).await;
        orphan(&dest);
        mark_agent_work(&dest).unwrap();
        let asked = fixture.prepare("pr", &fixture.second, OnChanges::Ask).await;
        assert!(matches!(asked, Prepared::Orphaned));
        assert_eq!(read(&dest), "agent's work\n", "the files stay");

        let started_over = fixture.prepare("pr", &fixture.second, OnChanges::Discard).await;
        assert!(matches!(started_over, Prepared::Ready(_)));
        assert_eq!(read(&dest), "second\n");
        assert!(!has_agent_work(&dest));
    }

    /// "Discard and start over" also recovers a marked tree whose `.git` file is gone, which git
    /// would refuse to check out into.
    #[tokio::test]
    async fn discard_starts_over_an_orphaned_checkout_without_its_git_file() {
        let fixture = fixture("checkout-orphaned-no-git-file").await;
        let dest = fixture.root.join("pr");
        fixture.prepare("pr", &fixture.first, OnChanges::Ask).await;
        orphan(&dest);
        std::fs::remove_file(dest.join(".git")).unwrap();
        mark_agent_work(&dest).unwrap();
        let asked = fixture.prepare("pr", &fixture.second, OnChanges::Ask).await;
        assert!(matches!(asked, Prepared::Orphaned));

        let started_over = fixture.prepare("pr", &fixture.second, OnChanges::Discard).await;
        assert!(matches!(started_over, Prepared::Ready(_)));
        assert_eq!((read(&dest).as_str(), head_of(&dest)), ("second\n", fixture.second.clone()));
        assert!(!has_agent_work(&dest));
    }

    #[tokio::test]
    async fn an_orphaned_checkout_without_a_marker_is_emptied_and_checked_out_again() {
        let fixture = fixture("checkout-orphaned-unmarked").await;
        let dest = fixture.root.join("pr");
        fixture.prepare("pr", &fixture.first, OnChanges::Ask).await;
        orphan(&dest);
        let moved = fixture.prepare("pr", &fixture.second, OnChanges::Ask).await;
        assert!(matches!(moved, Prepared::Ready(_)));
        assert_eq!((read(&dest).as_str(), head_of(&dest)), ("second\n", fixture.second.clone()));
    }

    /// Six checkouts, the least recently used of them changed: the second least recently used
    /// leaves in its place, and only that one, with its marker.
    #[tokio::test]
    async fn eviction_passes_over_a_changed_checkout() {
        let fixture = fixture("checkout-eviction").await;
        let changed = fixture.changed("a").await;
        let used = review_core::clock::system_now() - Duration::from_secs(3_600);
        let stamp = |dest: &Path, minutes: u64| {
            let file = std::fs::File::options().write(true).open(dest.join(".git")).unwrap();
            file.set_modified(used + Duration::from_secs(minutes * 60)).unwrap();
        };
        stamp(&changed, 0);
        for (minutes, name) in (1..).zip(["b", "c", "d", "e"]) {
            fixture.prepare(name, &fixture.first, OnChanges::Ask).await;
            stamp(&fixture.root.join(name), minutes);
        }
        mark_agent_work(&fixture.root.join("b")).unwrap();
        fixture.prepare("f", &fixture.first, OnChanges::Ask).await;

        let left: Vec<bool> =
            ["a", "b", "c", "d", "e", "f"].map(|name| fixture.root.join(name).is_dir()).to_vec();
        assert_eq!(left, [true, false, true, true, true, true]);
        assert!(!has_agent_work(&fixture.root.join("b")), "the removal clears the marker");
        assert_eq!(read(&changed), "edited\n", "the changed checkout keeps its files");
    }
}
