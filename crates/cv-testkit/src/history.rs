//! A fixture repository's history written straight into its object database: one `git fast-import`
//! for all commits, whatever their number of files. A work tree costs a write and a read per file
//! and half a dozen git processes; the audit's two commits of 3,000 files took over 30 s that way
//! on Windows.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The commits to add to the bare repository `git_dir`, in order; [`Self::write`] adds them.
pub struct History {
    git_dir: PathBuf,
    stream: Vec<u8>,
    commits: usize,
}

impl History {
    /// For the bare repository `git_dir`, made when it is not there: its HEAD is `main`, and it
    /// serves the app's partial clones. No git process: an empty repository is three files.
    pub fn of(git_dir: &Path) -> Self {
        if !git_dir.join("HEAD").exists() {
            for folder in ["objects", "refs"] {
                std::fs::create_dir_all(git_dir.join(folder)).expect("a repository folder");
            }
            let config = "[core]\n\trepositoryformatversion = 0\n\tbare = true\n\
                          [uploadpack]\n\tallowFilter = true\n\tallowAnySHA1InWant = true\n";
            std::fs::write(git_dir.join("config"), config).expect("the repository's config");
            std::fs::write(git_dir.join("HEAD"), "ref: refs/heads/main\n").expect("its HEAD");
        }
        Self { git_dir: git_dir.to_owned(), stream: Vec::new(), commits: 0 }
    }

    /// Starts a commit on `reference` with every file of `parent`; [`Self::file`] adds and replaces
    /// some. `parent` is a branch this history wrote, `reference` itself among them, or
    /// `<branch>^0` for one that was in the repository before.
    pub fn commit(&mut self, reference: &str, message: &str, parent: Option<&str>) {
        self.commits += 1;
        let (mark, time) = (self.commits, 1_700_000_000 + self.commits);
        let head = format!(
            "commit {reference}\nmark :{mark}\ncommitter Test <test@example.org> {time} +0000\n\
             data {}\n{message}\n",
            message.len()
        );
        self.stream.extend(head.into_bytes());
        // A branch goes on from its own last commit unasked; git refuses to be told so.
        if let Some(parent) = parent.filter(|parent| *parent != reference) {
            self.stream.extend(format!("from {parent}\n").into_bytes());
        }
    }

    /// `path` holds `bytes` from the commit started last on.
    pub fn file(&mut self, path: &str, bytes: &[u8]) {
        assert!(self.commits > 0, "a file belongs to a commit");
        self.stream.extend(format!("M 100644 inline {path}\ndata {}\n", bytes.len()).into_bytes());
        self.stream.extend_from_slice(bytes);
        self.stream.push(b'\n');
    }

    /// Adds the commits; their ids, in order. Panics with git's message.
    pub fn write(mut self) -> Vec<String> {
        for mark in 1..=self.commits {
            self.stream.extend(format!("get-mark :{mark}\n").into_bytes());
        }
        crate::take_process_slot();
        let mut child = Command::new("git")
            .arg("--git-dir")
            .arg(&self.git_dir)
            .args(["fast-import", "--quiet"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("git fast-import runs");
        // A git that stops early closes its input: its own message says why, not the failed write.
        let fed = child.stdin.take().expect("git fast-import's input").write_all(&self.stream);
        let output = child.wait_with_output().expect("git fast-import ends");
        let message = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "git fast-import: {message}");
        fed.expect("feed git fast-import");
        String::from_utf8_lossy(&output.stdout).lines().map(str::to_owned).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::History;
    use crate::{ScratchDir, file_url, git_in};

    #[test]
    fn a_history_holds_its_commits_and_takes_more() {
        let scratch = ScratchDir::new("history");
        let git_dir = scratch.path().join("origin.git");
        let mut history = History::of(&git_dir);
        history.commit("refs/heads/main", "first", None);
        history.file("a.txt", b"a\n");
        history.file("kept/b.txt", b"b\n");
        history.commit("refs/heads/feature", "second", Some("refs/heads/main"));
        history.file("a.txt", b"half\n");
        history.commit("refs/heads/feature", "third", Some("refs/heads/feature"));
        history.file("a.txt", b"changed\n");
        let ids = history.write();

        let git = |args: &[&str]| git_in(Some(&git_dir), args);
        assert_eq!(ids, ["main", "feature~1", "feature"].map(|name| git(&["rev-parse", name])));
        assert_eq!(git(&["rev-parse", "feature~2"]), ids[0], "the branch starts at main");
        assert_eq!(git(&["show", "feature:a.txt"]), "changed");
        assert_eq!(git(&["show", "feature:kept/b.txt"]), "b", "the parent's other files stay");

        let mut more = History::of(&git_dir);
        more.commit("refs/heads/feature", "fourth", Some("refs/heads/feature^0"));
        more.file("a.txt", b"again\n");
        let fourth = more.write().remove(0);
        assert_eq!(git(&["rev-parse", "feature~1"]), ids[2], "a push goes on from the branch");
        let listed = git_in(None, &["ls-remote", &file_url(&git_dir), "refs/heads/feature"]);
        assert!(listed.starts_with(&fourth), "git reaches the repository by its URL: {listed}");
    }
}
