//! The Assistant section's rows, in the order the section shows them. `super::super::rows` chains
//! them into the table of every row, so the section and the search draw them like any other.

use cv_base::platform::shortcut;

use super::super::category::Category;
use super::super::rows::{Placement, Row, RowId, row};

/// The rows of Settings → Assistant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AssistantRow {
    Shown,
    Agent,
    ClaudeModel,
    CodexModel,
    MiniChat,
    Access,
    Instructions,
}

/// The row's label, which also names the instructions field for assistive technology.
pub(super) const INSTRUCTIONS_LABEL: &str = "Instructions for the agent";

const ROWS: &[Row] = &[
    row(
        RowId::Assistant(AssistantRow::Shown),
        Category::Assistant,
        "Show the assistant",
        concat!(
            "The Ask about this PR card on the Overview, ",
            shortcut!(alt "A"),
            " and Ask about these lines in the diff. Off, no agent CLI runs; conversations are kept."
        ),
        "ai enable disable turn off hide chat claude codex",
        Placement::Trailing,
    ),
    row(
        RowId::Assistant(AssistantRow::Agent),
        Category::Assistant,
        "Default agent",
        "New conversations start with it; the chip in a conversation switches.",
        "ai claude codex cli llm chat ask install",
        Placement::Below,
    ),
    row(
        RowId::Assistant(AssistantRow::ClaudeModel),
        Category::Assistant,
        "Claude Code model",
        "Fastest takes the quickest model the CLI lists; CLI default leaves the choice to its own settings.",
        "ai model haiku sonnet opus llm",
        Placement::Below,
    ),
    row(
        RowId::Assistant(AssistantRow::CodexModel),
        Category::Assistant,
        "Codex model",
        "Fastest takes the quickest model the CLI lists; CLI default leaves the choice to its own settings.",
        "ai model gpt llm",
        Placement::Below,
    ),
    row(
        RowId::Assistant(AssistantRow::MiniChat),
        Category::Assistant,
        "Keep the answer beside the code",
        "A citation opens the Files tab with a small chat in its corner: the answer, its references and a follow-up. Off, a citation only opens the file.",
        "ai mini chat floating card citation reference follow up files",
        Placement::Trailing,
    ),
    row(
        RowId::Assistant(AssistantRow::Access),
        Category::Assistant,
        "Access",
        "What the agent may do on this computer while it answers.",
        "access auto read only permissions write",
        Placement::Below,
    ),
    row(
        RowId::Assistant(AssistantRow::Instructions),
        Category::Assistant,
        INSTRUCTIONS_LABEL,
        "Added to the agent's own system prompt at the start of a conversation. Code View adds below them the checkout, the access mode with what it allows and refuses, the citation format and the pull request's data.",
        "system prompt instructions brief",
        Placement::Below,
    ),
];

/// The section's rows, in order.
pub(crate) fn rows() -> impl Iterator<Item = Row> {
    ROWS.iter().copied()
}
