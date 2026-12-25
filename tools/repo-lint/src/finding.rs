//! Rule ids and findings. Ids are stable: a rule keeps its id forever, a retired id is never
//! reused, and the README documents each one (Rule, Why, Enforced by).

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Rule {
    FileLength,
    LengthAllowlist,
    RoleSuffix,
    VagueModule,
    CrateDirection,
    UiDependency,
    UnsafeOutsidePlatform,
    FolderBudget,
    DenyWarnings,
    MemberProfile,
    WorkspaceDependency,
    TodoComment,
    BlockOn,
    Expectation,
    TestSupportFeature,
    MotionInstall,
    TestClock,
}

impl Rule {
    pub(crate) const ALL: [Rule; 17] = [
        Rule::FileLength,
        Rule::LengthAllowlist,
        Rule::RoleSuffix,
        Rule::VagueModule,
        Rule::CrateDirection,
        Rule::UiDependency,
        Rule::UnsafeOutsidePlatform,
        Rule::FolderBudget,
        Rule::DenyWarnings,
        Rule::MemberProfile,
        Rule::WorkspaceDependency,
        Rule::TodoComment,
        Rule::BlockOn,
        Rule::Expectation,
        Rule::TestSupportFeature,
        Rule::MotionInstall,
        Rule::TestClock,
    ];

    pub(crate) fn id(self) -> &'static str {
        match self {
            Rule::FileLength => "RL001",
            Rule::LengthAllowlist => "RL002",
            Rule::RoleSuffix => "RL003",
            Rule::VagueModule => "RL004",
            Rule::CrateDirection => "RL005",
            Rule::UiDependency => "RL006",
            Rule::UnsafeOutsidePlatform => "RL007",
            Rule::FolderBudget => "RL008",
            Rule::DenyWarnings => "RL009",
            Rule::MemberProfile => "RL010",
            Rule::WorkspaceDependency => "RL011",
            Rule::TodoComment => "RL012",
            Rule::BlockOn => "RL013",
            Rule::Expectation => "RL014",
            Rule::TestSupportFeature => "RL015",
            Rule::MotionInstall => "RL016",
            Rule::TestClock => "RL017",
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Rule::FileLength => "file-length",
            Rule::LengthAllowlist => "length-allowlist",
            Rule::RoleSuffix => "role-suffix",
            Rule::VagueModule => "vague-module",
            Rule::CrateDirection => "crate-direction",
            Rule::UiDependency => "ui-dependency",
            Rule::UnsafeOutsidePlatform => "unsafe-outside-platform",
            Rule::FolderBudget => "folder-budget",
            Rule::DenyWarnings => "deny-warnings",
            Rule::MemberProfile => "member-profile",
            Rule::WorkspaceDependency => "workspace-dependency",
            Rule::TodoComment => "todo-comment",
            Rule::BlockOn => "block-on",
            Rule::Expectation => "expectation",
            Rule::TestSupportFeature => "test-support-feature",
            Rule::MotionInstall => "motion-install",
            Rule::TestClock => "test-clock",
        }
    }

    /// Rules that a `// repo-lint: expect(RLxxx) <reason>` comment may waive at one line.
    /// The others have their own registry (allowlist, `.folder-budget`, the direction table).
    pub(crate) fn is_waivable(self) -> bool {
        matches!(
            self,
            Rule::RoleSuffix
                | Rule::VagueModule
                | Rule::UnsafeOutsidePlatform
                | Rule::DenyWarnings
                | Rule::TodoComment
                | Rule::BlockOn
        )
    }

    pub(crate) fn from_id(id: &str) -> Option<Rule> {
        Rule::ALL.into_iter().find(|rule| rule.id() == id)
    }
}

/// One finding: where and what, with the fix in the message.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Finding {
    pub path: String,
    pub line: Option<usize>,
    pub rule: Rule,
    pub message: String,
}

impl Finding {
    pub(crate) fn file(rule: Rule, path: &str, message: String) -> Finding {
        Finding { path: path.to_owned(), line: None, rule, message }
    }

    pub(crate) fn at(rule: Rule, path: &str, line: usize, message: String) -> Finding {
        Finding { path: path.to_owned(), line: Some(line), rule, message }
    }
}

impl fmt::Display for Finding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.line {
            Some(line) => write!(f, "{}:{line}: ", self.path)?,
            None => write!(f, "{}: ", self.path)?,
        }
        write!(f, "{} {}: {}", self.rule.id(), self.rule.name(), self.message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `id` and `name` are exhaustive matches; `ALL` is not, so a rule the README documents but
    /// `ALL` leaves out would make its waiver unknown to `from_id`.
    #[test]
    fn every_documented_rule_is_listed() {
        let documented: Vec<(&str, &str)> = include_str!("../README.md")
            .lines()
            .filter_map(|line| line.strip_prefix("### "))
            .filter(|heading| heading.starts_with("RL"))
            .filter_map(|heading| heading.split_once(' '))
            .map(|(id, name)| (id, name.trim()))
            .collect();
        let listed: Vec<(&str, &str)> = Rule::ALL.map(|rule| (rule.id(), rule.name())).into();
        assert_eq!(documented, listed);
    }
}
