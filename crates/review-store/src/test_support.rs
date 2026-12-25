//! What the crate's tests share: a temporary folder per test with the app's folders in it, the
//! connection list and other files written as the app writes them, a wait for the passes of
//! the retention thread, and the problem of a token store that refuses every token.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, mpsc};

use crate::retention::remove_tree;
use crate::{AppPaths, LINUX_HELP_URL, VaultProblem};

static NEXT: AtomicU64 = AtomicU64::new(0);

/// A temporary folder for one test, removed when the test ends.
pub(crate) struct TestDir(PathBuf);

impl TestDir {
    pub(crate) fn new(name: &str) -> Self {
        let unique = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir()
            .join(format!("review-store-{name}-{}-{unique}", std::process::id()));
        remove_tree(&path).expect("remove what an earlier run with this process id left");
        std::fs::create_dir_all(&path).expect("create the test folder");
        Self(path)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }

    /// The app's config and cache folders inside this folder.
    pub(crate) fn paths(&self) -> AppPaths {
        AppPaths::new(self.0.join("config"), self.0.join("cache"))
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        // Best effort: a folder left in the temp directory harms nothing, and a panic in drop
        // would hide the test's own failure.
        let _cleanup_is_best_effort = remove_tree(&self.0);
    }
}

/// Writes the connection list with `ids`, as Settings saves it.
pub(crate) fn write_connections(paths: &AppPaths, ids: &[&str]) {
    let list: Vec<String> = ids
        .iter()
        .map(|id| {
            format!(r#"{{"id":"{id}","name":"n","kind":"GitHub","base_url":"https://github.com"}}"#)
        })
        .collect();
    write_file(
        &paths.connections_file(),
        format!(r#"{{"connections":[{}]}}"#, list.join(",")).as_bytes(),
    );
}

/// Writes `bytes` to `path`, creating its folders, and returns the path.
pub(crate) fn write_file(path: &Path, bytes: &[u8]) -> PathBuf {
    std::fs::create_dir_all(path.parent().expect("a file in a folder"))
        .expect("create the folders");
    std::fs::write(path, bytes).expect("write the file");
    path.to_owned()
}

/// The passes of a [`Retention`](crate::Retention) thread, each told through its `notify`: what a
/// test blocks on until the thread did its work.
pub(crate) struct Passes(mpsc::Receiver<()>);

impl Passes {
    /// The `notify` to start the thread with, and the passes it tells.
    pub(crate) fn new() -> (Arc<dyn Fn() + Send + Sync>, Self) {
        let (told, passes) = mpsc::channel();
        let notify = move || {
            // The test may be over while the thread still ends its pass.
            let _test_over = told.send(());
        };
        (Arc::new(notify), Self(passes))
    }

    /// Looks at `is_done` now and after every pass until it holds.
    pub(crate) fn wait_until(&self, is_done: impl Fn() -> bool) {
        while !is_done() {
            self.0.recv().expect("the retention thread runs while the test waits for it");
        }
    }
}

/// What a Linux session without a keyring answers, for [`crate::TokenVault::Refusing`].
pub(crate) fn no_keyring() -> &'static VaultProblem {
    static PROBLEM: LazyLock<VaultProblem> = LazyLock::new(|| VaultProblem {
        title: "No keyring".to_owned(),
        fix: "Start one.".to_owned(),
        commands: Vec::new(),
        help_url: LINUX_HELP_URL,
    });
    &PROBLEM
}
