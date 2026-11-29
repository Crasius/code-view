//! The review presets: the questions a reviewer asks first, one click each. A preset shows its
//! short question in the conversation and sends its own longer prompt, which asks for every claim
//! with its line, so the answer's citations link into the Files tab. The prompts are the app's
//! own text: nothing of the pull request is in them (its text reaches the agent only through the
//! brief, framed as data). "Explain these lines" needs attached lines and is offered only then;
//! every other preset takes attached lines along too.

use cv_base::theme::icons;

/// One preset: its button, the question the conversation shows and the prompt that is sent.
pub(crate) struct Preset {
    pub label: &'static str,
    pub icon: &'static str,
    pub question: &'static str,
    pub prompt: &'static str,
    /// Offered only while lines are attached.
    pub needs_quote: bool,
}

/// What every prompt ends with: the citations the answer's links need, and no guesses.
macro_rules! cite {
    ($text:literal) => {
        concat!(
            $text,
            " Cite every claim as `path:line` or `path:start-end`. Say what you could not \
             determine instead of guessing."
        )
    };
}

pub(crate) const PRESETS: [Preset; 6] = [
    Preset {
        label: "Summarize",
        icon: icons::FILE_TEXT,
        question: "Summarize this pull request",
        prompt: cite!(
            "Summarize what this pull request changes and why. Go through the changes in the \
             order a reader should take them in, starting with the one the rest builds on."
        ),
        needs_quote: false,
    },
    Preset {
        label: "Reading order",
        icon: icons::LIST_NUMBERS,
        question: "Suggest a reading order",
        prompt: cite!(
            "List the changed files and hunks of this pull request in the order to review them. \
             Give each one sentence on why it comes at that place."
        ),
        needs_quote: false,
    },
    Preset {
        label: "Risk review",
        icon: icons::WARNING,
        question: "Review the risks",
        prompt: cite!(
            "Review what this pull request can break: changed behaviour, edge cases, \
             concurrency, and data and API compatibility. Put the most severe risk first and \
             say for each what would go wrong."
        ),
        needs_quote: false,
    },
    Preset {
        label: "Security pass",
        icon: icons::SHIELD_CHECK,
        question: "Check security",
        prompt: cite!(
            "Check the changes of this pull request for security problems: input handling, \
             authentication and authorization, secrets, injection and unsafe defaults. Report \
             only findings you can point to a changed line for."
        ),
        needs_quote: false,
    },
    Preset {
        label: "Test gaps",
        icon: icons::FLASK,
        question: "Find test gaps",
        prompt: cite!(
            "Find the behaviour this pull request changes that no test covers. For each gap, \
             describe the test that would cover it and where it would go."
        ),
        needs_quote: false,
    },
    Preset {
        label: "Explain these lines",
        icon: icons::QUOTES,
        question: "Explain these lines",
        prompt: cite!(
            "Explain what the attached lines do and why this pull request changed them. Name \
             the code they call and the code that calls them where it matters."
        ),
        needs_quote: true,
    },
];

/// The presets offered now: all but those that need attached lines while none are.
pub(crate) fn offered(has_quote: bool) -> impl Iterator<Item = (usize, &'static Preset)> {
    PRESETS.iter().enumerate().filter(move |(_, preset)| has_quote || !preset.needs_quote)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::{PRESETS, offered};

    #[test]
    fn every_preset_asks_with_citations_and_one_needs_attached_lines() {
        for preset in &PRESETS {
            assert!(!preset.label.is_empty() && !preset.question.is_empty(), "{}", preset.label);
            assert!(preset.prompt.contains("`path:line`"), "{}", preset.label);
            assert!(preset.prompt.ends_with("instead of guessing."), "{}", preset.label);
        }
        assert_eq!(PRESETS.iter().filter(|preset| preset.needs_quote).count(), 1);
        let labels: BTreeSet<&str> = PRESETS.iter().map(|preset| preset.label).collect();
        assert_eq!(labels.len(), PRESETS.len(), "unique labels");
    }

    #[test]
    fn explain_these_lines_is_offered_only_with_attached_lines() {
        let without: Vec<&str> = offered(false).map(|(_, preset)| preset.label).collect();
        assert_eq!(
            without,
            ["Summarize", "Reading order", "Risk review", "Security pass", "Test gaps"]
        );
        assert_eq!(offered(true).count(), PRESETS.len());
    }
}
