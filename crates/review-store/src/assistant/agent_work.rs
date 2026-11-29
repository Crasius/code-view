//! The agent-work marker of a checkout in [`super::chats::agent_checkouts_dir`]: it says
//! "something that can write ran in this checkout" (an agent in Auto access, or a terminal the
//! reviewer opened there), so the checkout may hold changes git alone can no longer report once
//! the mirror is gone. It lives beside the checkout, not in it or in the mirror, so it survives
//! the loss of the mirror and no agent edits it with the files; retention keeps a mirror while
//! one of its checkouts is marked (`retention::mirrors`).
//!
//! Plain files, no git (this crate does not depend on `review-git`). The calls touch the disk, so
//! callers run them on `Background`, never on the UI thread.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

/// Appended to the checkout's folder name: `pr-1` → `pr-1.agent-work`.
const MARKER_SUFFIX: &str = ".agent-work";

/// Marks `checkout` as holding an agent's work. Its parent folder must exist.
pub fn mark_agent_work(checkout: &Path) -> io::Result<()> {
    std::fs::write(marker(checkout)?, b"")
}

/// Removes the mark of `checkout`; a checkout without one is fine.
pub fn clear_agent_work(checkout: &Path) -> io::Result<()> {
    match std::fs::remove_file(marker(checkout)?) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// True when `checkout` is marked.
pub fn has_agent_work(checkout: &Path) -> bool {
    marker(checkout).is_ok_and(|marker| marker.is_file())
}

/// `<parent>/<name>.agent-work`. The suffix is appended: a checkout's name may hold a dot, which
/// `with_extension` would replace.
fn marker(checkout: &Path) -> io::Result<PathBuf> {
    let name = checkout.file_name().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} names no checkout folder", checkout.display()),
        )
    })?;
    let mut marker_name = OsString::from(name);
    marker_name.push(MARKER_SUFFIX);
    Ok(checkout.with_file_name(marker_name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestDir;

    #[test]
    fn a_mark_stays_until_it_is_cleared() {
        let dir = TestDir::new("agent-work");
        let checkout = dir.path().join("pr-1");
        std::fs::create_dir_all(&checkout).unwrap();
        assert!(!has_agent_work(&checkout));

        mark_agent_work(&checkout).unwrap();
        assert!(has_agent_work(&checkout));
        assert!(dir.path().join("pr-1.agent-work").is_file(), "beside the checkout");
        clear_agent_work(&checkout).unwrap();
        assert!(!has_agent_work(&checkout));
        clear_agent_work(&checkout).unwrap();
    }

    #[test]
    fn a_name_with_a_dot_keeps_it() {
        let dir = TestDir::new("agent-work-dot");
        let checkout = dir.path().join("cli.cli-12");
        mark_agent_work(&checkout).unwrap();
        assert!(dir.path().join("cli.cli-12.agent-work").is_file());
        assert!(!has_agent_work(&dir.path().join("cli")), "no other checkout is marked");
        assert!(has_agent_work(&checkout));
    }
}
