//! The check that a Codex session loaded nothing of the pull request's checkout, made before the
//! session reports itself started. A pull request can change its own AGENTS.md and `.codex` folder,
//! so the session stops (fails closed) when Codex reports either:
//!
//! 1. The `config/read` answer with `includeLayers`: a layer whose `name.type` is `project`, whose
//!    `name.dotCodexFolder` lies in the checkout and which has no `disabledReason` (protocol
//!    source, `ConfigLayer` and `ConfigLayerSource::Project`). Codex skips the project layers of a
//!    project the user never trusted; this check holds also when the user trusted it.
//! 2. Every thread response (`thread/start` and `thread/resume` alike): an `instructionSources`
//!    path in the checkout (protocol source, the start and the resume response).
//!
//! A Codex that does not report either list may still be run in Read only, whose sandbox and
//! switched-off hooks and MCP servers hold anyway; Auto then cannot run. All of it is read from the
//! protocol source and NOT-VERIFIED live.
//!
//! A path is compared as text with every spelling of the checkout ([`roots`]): the configured
//! folder, its canonical form (Codex may resolve links, junctions, substituted drives and short
//! names, as macOS's `/var` to `/private/var`), and the thread's own `cwd` as Codex reports it.
//! One spelling the path lies under is enough, so a link cannot let a checkout file through.

#![warn(clippy::string_slice, clippy::indexing_slicing)]

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::{AccessMode, AgentError, AgentKind};

/// The spellings of the checkout `workdir`: the folder as configured and, when it exists and reads
/// otherwise, its canonical form.
pub(super) fn roots(workdir: &Path) -> Vec<PathBuf> {
    let mut roots = vec![workdir.to_path_buf()];
    if let Ok(canonical) = std::fs::canonicalize(workdir)
        && canonical != workdir
    {
        roots.push(canonical);
    }
    roots
}

/// The `config/read` result's layers: an error for a live project layer in the checkout, spelled
/// as one of `roots`, or for no layers at all in Auto.
pub(super) fn config_layers(
    answer: &Value,
    roots: &[PathBuf],
    access: AccessMode,
) -> Result<(), AgentError> {
    let Some(layers) = answer.get("layers").and_then(Value::as_array) else {
        return not_reported(access);
    };
    for layer in layers {
        let name = layer.get("name").unwrap_or(&Value::Null);
        let is_project = name.get("type").and_then(Value::as_str) == Some("project");
        let is_disabled = layer.get("disabledReason").is_some_and(|reason| !reason.is_null());
        if !is_project || is_disabled {
            continue;
        }
        let folder = name.get("dotCodexFolder").and_then(Value::as_str).unwrap_or(".codex");
        if is_under_any(folder, roots) {
            return Err(AgentError::CheckoutConfig {
                kind: AgentKind::Codex,
                file: folder.to_owned(),
            });
        }
    }
    Ok(())
}

/// A thread response's `instructionSources`: an error for a file in the checkout, spelled as one
/// of `roots` or as the response's own `cwd`, or for no list at all in Auto.
pub(super) fn instruction_sources(
    response: &Value,
    roots: &[PathBuf],
    access: AccessMode,
) -> Result<(), AgentError> {
    let Some(sources) = response.get("instructionSources").and_then(Value::as_array) else {
        return not_reported(access);
    };
    let mut roots = roots.to_vec();
    roots.extend(response.get("cwd").and_then(Value::as_str).map(PathBuf::from));
    for source in sources {
        // A source that is no text cannot be placed, so it counts as one in the checkout.
        let path = source.as_str().map_or_else(|| source.to_string(), str::to_owned);
        if is_under_any(&path, &roots) {
            return Err(AgentError::CheckoutConfig { kind: AgentKind::Codex, file: path });
        }
    }
    Ok(())
}

fn not_reported(access: AccessMode) -> Result<(), AgentError> {
    match access {
        AccessMode::ReadOnly => Ok(()),
        AccessMode::Auto => Err(AgentError::ConfigNotReported { kind: AgentKind::Codex }),
    }
}

fn is_under_any(path: &str, roots: &[PathBuf]) -> bool {
    roots.iter().any(|root| is_under(path, root))
}

/// Whether `path` is `workdir` or lies in it, compared by path components: both separators, `.`
/// and `..` resolved, a `\\?\` prefix stripped, and on Windows without regard to case. A path that
/// is not absolute is taken as relative to the working directory, so it lies in it.
pub(super) fn is_under(path: &str, workdir: &Path) -> bool {
    let (is_absolute, parts) = components(path);
    if !is_absolute {
        return true;
    }
    let (_, root) = components(&workdir.to_string_lossy());
    parts.starts_with(&root)
}

/// Whether `path` is absolute, and its components.
fn components(path: &str) -> (bool, Vec<String>) {
    let path =
        ["\\\\?\\", "//?/"].iter().find_map(|prefix| path.strip_prefix(prefix)).unwrap_or(path);
    let has_drive = path.chars().nth(1) == Some(':');
    let is_absolute = has_drive || path.starts_with(['/', '\\']);
    let mut parts: Vec<String> = Vec::new();
    for part in path.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part if cfg!(windows) => parts.push(part.to_lowercase()),
            part => parts.push(part.to_owned()),
        }
    }
    (is_absolute, parts)
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use serde_json::{Value, json};

    use super::{config_layers, instruction_sources, is_under, roots};
    use crate::codex::tests::fixture_lines;
    use crate::{AccessMode, AgentError, AgentKind};

    const LAYERS: &str =
        include_str!("../../tests/fixtures/codex/from-source/config-read-layers.jsonl");
    const START: &str = include_str!(
        "../../tests/fixtures/codex/from-source/thread-start-instruction-sources.jsonl"
    );
    const RESUME: &str = include_str!(
        "../../tests/fixtures/codex/from-source/thread-resume-instruction-sources.jsonl"
    );

    /// The fixtures' checkout; the comparison is the same on every platform but for the case.
    fn workdir() -> Vec<PathBuf> {
        vec![PathBuf::from("C:\\work\\pr-1")]
    }

    /// The results of the answers in `lines`, in order.
    fn results(lines: &str) -> Vec<Value> {
        fixture_lines(lines).into_iter().map(|answer| answer["result"].clone()).collect()
    }

    fn checkout(file: &str) -> Result<(), AgentError> {
        Err(AgentError::CheckoutConfig { kind: AgentKind::Codex, file: file.to_owned() })
    }

    #[test]
    fn a_path_lies_in_the_checkout_by_its_components() {
        let workdir = Path::new("C:\\work\\pr-1");
        assert!(is_under("C:\\work\\pr-1\\AGENTS.md", workdir));
        assert!(is_under("C:/work/pr-1/sub/.codex", workdir), "either separator");
        assert!(is_under("C:\\work\\pr-1", workdir), "the checkout itself");
        assert!(is_under("\\\\?\\C:\\work\\pr-1\\AGENTS.md", workdir), "a verbatim prefix");
        assert!(is_under("AGENTS.md", workdir), "relative: in the working directory");
        assert!(!is_under("C:\\work\\pr-10\\AGENTS.md", workdir), "a sibling with the same start");
        assert!(!is_under("C:\\work\\pr-1\\..\\AGENTS.md", workdir), "up and out");
        assert!(!is_under("C:\\Users\\me\\.codex\\AGENTS.md", workdir));
        assert_eq!(is_under("c:\\WORK\\Pr-1\\AGENTS.md", workdir), cfg!(windows), "case");
    }

    #[test]
    fn a_live_project_layer_in_the_checkout_stops_the_session() {
        let answers = results(LAYERS);
        let [live, disabled, user, absent] = answers.as_slice() else { unreachable!() };
        for access in AccessMode::ALL {
            let live = config_layers(live, &workdir(), access);
            assert_eq!(live, checkout("C:\\work\\pr-1\\.codex"), "{access:?}");
            assert_eq!(config_layers(disabled, &workdir(), access), Ok(()), "disabled");
            assert_eq!(config_layers(user, &workdir(), access), Ok(()), "outside the checkout");
        }
        let elsewhere = json!({"layers": [{"name": {"type": "project", "dotCodexFolder": "C:\\work\\.codex"}}]});
        assert_eq!(config_layers(&elsewhere, &workdir(), AccessMode::Auto), Ok(()), "above it");
        assert_eq!(config_layers(absent, &workdir(), AccessMode::ReadOnly), Ok(()));
        let not_reported = Err(AgentError::ConfigNotReported { kind: AgentKind::Codex });
        assert_eq!(config_layers(absent, &workdir(), AccessMode::Auto), not_reported);
    }

    #[test]
    fn an_instruction_file_of_the_checkout_stops_the_session_on_start_and_resume() {
        // The file as Codex names it, the resume's with its verbatim prefix.
        let named =
            [(START, "C:\\work\\pr-1\\AGENTS.md"), (RESUME, "\\\\?\\C:\\work\\pr-1\\AGENTS.md")];
        for (lines, file) in named {
            let answers = results(lines);
            let [inside, outside, absent] = answers.as_slice() else { unreachable!() };
            for access in AccessMode::ALL {
                let inside = instruction_sources(inside, &workdir(), access);
                assert_eq!(inside, checkout(file), "{access:?}");
                assert_eq!(instruction_sources(outside, &workdir(), access), Ok(()));
            }
            assert_eq!(instruction_sources(absent, &workdir(), AccessMode::ReadOnly), Ok(()));
            let not_reported = Err(AgentError::ConfigNotReported { kind: AgentKind::Codex });
            assert_eq!(instruction_sources(absent, &workdir(), AccessMode::Auto), not_reported);
        }
    }

    #[test]
    fn a_checkout_file_behind_a_link_spelling_still_stops_the_session() {
        // The checkout as configured, and as Codex resolves the link to it.
        let configured = vec![PathBuf::from("/var/folders/x/pr-1")];
        let file = "/private/var/folders/x/pr-1/AGENTS.md";
        let response = json!({"cwd": "/private/var/folders/x/pr-1", "instructionSources": [file]});
        for access in AccessMode::ALL {
            let checked = instruction_sources(&response, &configured, access);
            assert_eq!(checked, checkout(file), "the response's own cwd: {access:?}");
        }
        let folder = "/private/var/folders/x/pr-1/.codex";
        let layers = json!({"layers": [{"name": {"type": "project", "dotCodexFolder": folder}}]});
        assert_eq!(config_layers(&layers, &configured, AccessMode::Auto), Ok(()));
        let canonical = [configured, vec![PathBuf::from("/private/var/folders/x/pr-1")]].concat();
        let checked = config_layers(&layers, &canonical, AccessMode::Auto);
        assert_eq!(checked, checkout(folder), "the canonical spelling");
    }

    #[test]
    fn the_checkout_is_spelled_as_configured_and_canonically() {
        let here = Path::new(".");
        let canonical = std::fs::canonicalize(here).unwrap();
        assert_eq!(roots(here), [here.to_path_buf(), canonical]);
        let missing = Path::new("C:\\no-such-folder\\pr-1");
        assert_eq!(roots(missing), [missing.to_path_buf()], "a folder that is not there");
    }
}
