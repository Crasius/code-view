//! The CLI's version, read from its `--version` line, and the oldest version the assistant works
//! with. A line this app cannot read never counts as too old: the CLI then gets its chance and a
//! real failure names itself.

use crate::AgentKind;

/// The first `major.minor.patch` of digits in `line`: `2.1.332 (Claude Code)`,
/// `codex-cli 0.45.0`, `9.9.9 (fake)`.
pub(crate) fn parse(line: &str) -> Option<[u32; 3]> {
    line.split(|character: char| !character.is_ascii_digit() && character != '.').find_map(|word| {
        let mut parts = word.split('.');
        let version = [parts.next()?, parts.next()?, parts.next()?];
        let mut numbers = [0; 3];
        for (number, part) in numbers.iter_mut().zip(version) {
            *number = part.parse().ok()?;
        }
        Some(numbers)
    })
}

/// The oldest version of `kind`'s CLI the assistant works with; `None` when any version does.
///
/// Our own floor. 2.1.248 is the Claude Code release whose changelog entry adds `--restricted`,
/// the newest flag the session's arguments need. When the permission mode `dontAsk` arrived is
/// NOT-VERIFIED (no changelog entry names it). Codex has no floor: nothing observed needs one.
pub(crate) fn minimum(kind: AgentKind) -> Option<[u32; 3]> {
    match kind {
        AgentKind::Claude => Some([2, 1, 248]),
        AgentKind::Codex => None,
    }
}

/// `version` as the CLI writes it: `2.1.248`.
pub(crate) fn text(version: [u32; 3]) -> String {
    let [major, minor, patch] = version;
    format!("{major}.{minor}.{patch}")
}

/// Why the CLI of `kind` whose version line is `line` is too old: the version found and the one
/// needed. `None` when it is new enough, has no floor, or the line names no version.
pub(crate) fn too_old(kind: AgentKind, line: &str) -> Option<(String, String)> {
    let needed = minimum(kind)?;
    let found = parse(line)?;
    (found < needed).then(|| (text(found), text(needed)))
}

#[cfg(test)]
mod tests {
    use super::{parse, too_old};
    use crate::AgentKind;

    #[test]
    fn the_first_three_part_version_of_the_line_is_read() {
        assert_eq!(parse("2.1.332 (Claude Code)"), Some([2, 1, 332]));
        assert_eq!(parse("codex-cli 0.45.0"), Some([0, 45, 0]));
        assert_eq!(parse("9.9.9 (fake)"), Some([9, 9, 9]));
        assert_eq!(parse("Claude Code"), None, "no version");
        assert_eq!(parse("codex 1.2"), None, "two parts");
        assert!([2, 1, 99] < [2, 1, 248], "versions order part by part");
    }

    #[test]
    fn only_a_readable_claude_version_below_the_floor_is_too_old() {
        let old = Some(("2.1.100".to_owned(), "2.1.248".to_owned()));
        assert_eq!(too_old(AgentKind::Claude, "2.1.100 (Claude Code)"), old);
        assert_eq!(too_old(AgentKind::Claude, "2.1.248 (Claude Code)"), None, "at the floor");
        assert_eq!(too_old(AgentKind::Claude, "Claude Code (beta)"), None, "unreadable");
        assert_eq!(too_old(AgentKind::Codex, "codex-cli 0.1.0"), None, "Codex has no floor");
    }
}
