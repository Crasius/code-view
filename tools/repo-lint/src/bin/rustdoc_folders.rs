//! rustdoc for the doc step of `scripts/check-rust.sh` (cargo starts it through `RUSTDOC`): every
//! crate's pages go into an output folder of their own.
//!
//! In the shared `target/doc` each crate merges the search index and the page lists of all others
//! under one file lock, so cargo's parallel rustdoc processes wait for each other: 14.7 s for the
//! workspace against 3.9 s this way (32 threads, 2026-12-25). The step reads rustdoc's findings,
//! not the pages, so nothing misses the shared index.
#![forbid(unsafe_code)]

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::{Command, ExitCode};

#[expect(clippy::disallowed_methods, reason = "a CLI tool waits for the rustdoc it stands in for")]
fn main() -> std::io::Result<ExitCode> {
    let args = with_own_folder(std::env::args_os().skip(1).collect());
    let status = Command::new("rustdoc").args(args).status()?;
    Ok(if status.success() { ExitCode::SUCCESS } else { ExitCode::FAILURE })
}

/// `args` with `by-crate/<crate name>` added to the output folder. Without both arguments, as when
/// cargo asks for the version, they stay as they are.
fn with_own_folder(mut args: Vec<OsString>) -> Vec<OsString> {
    let value_of = |names: &[&str]| {
        let flag = args.iter().position(|arg| names.iter().any(|name| arg == name))?;
        (flag + 1 < args.len()).then_some(flag + 1)
    };
    if let (Some(name), Some(folder)) =
        (value_of(&["--crate-name"]), value_of(&["-o", "--out-dir", "--output"]))
    {
        args[folder] = PathBuf::from(&args[folder]).join("by-crate").join(&args[name]).into();
    }
    args
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::Path;

    use super::with_own_folder;

    fn args(words: &[&str]) -> Vec<OsString> {
        words.iter().map(OsString::from).collect()
    }

    #[test]
    fn each_crate_gets_a_folder_and_other_calls_stay_as_they_are() {
        let changed = with_own_folder(args(&["--crate-name", "cv_base", "lib.rs", "-o", "doc"]));
        assert_eq!(changed[..4], args(&["--crate-name", "cv_base", "lib.rs", "-o"]));
        assert_eq!(Path::new(&changed[4]), Path::new("doc").join("by-crate").join("cv_base"));
        assert_eq!(with_own_folder(args(&["-vV"])), args(&["-vV"]));
    }
}
