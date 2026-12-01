# Changelog

This file lists what changed in Code View for the people who use it. Each release on [GitHub Releases](https://github.com/Crasius/code-view/releases) and [Creative Downloads](https://creative-downloads.com/s/SSknYmWQ) carries its section as release notes.

## 0.1.11 (2026-12-01)

### Improved

- In a GitHub repository, "Reviewed by" also finds the people who have already submitted their review. The reviewers of a GitHub pull request in the list show whether they approved or asked for changes.

## 0.1.10 (2026-12-01)

### New

- You can filter the pull requests of a repository by author or by reviewer. The person picker offers "Anyone", "Me" and the people the list shows, and you can type a name to search it.

### Improved

- Each account card shows a progress bar while its list refreshes.

## 0.1.9 (2026-11-30)

This release has no changes in the app.

## 0.1.8 (2026-11-30)

### Improved

- Every download comes with a build provenance attestation from GitHub, which records the commit the file was built from.

## 0.1.7 (2026-11-30)

### Improved

- Inline code in rendered Markdown sits on the same baseline as the text around it, and every line of rendered text has the same height. The rich text editor for comments shows inline code the same way.
- A code block inside a list or a quote keeps one font.

### Fixed

- The buttons of the Reviewers card move below each other when the card is too narrow for both.
- A button in an empty list stays centred when its text has to be shortened.

## 0.1.6 (2026-11-29)

### New

- You choose what the assistant may do. In Read only, the agent reads the pull request's checkout and runs only commands that change nothing. In Auto, it runs in its CLI's own auto mode with your settings and can edit files and run commands. You set the mode in Settings and can switch it in every conversation.
- Settings has a field "Instructions for the agent" where you edit the instructions a new conversation starts with. A conversation's menu shows the prompt it started with.
- When Claude Code or Codex asks you something in Auto, the question shows as a card in the conversation and you answer it there.
- The conversation shows every call the agent makes, with its input, its output, the steps of its sub-agents and the calls it was refused.
- The composer has review presets for common questions, keeps a follow-up you type while an answer runs, and lets you choose the model's effort.
- When the agent changed files in its checkout, you can view the changes, copy them as a patch, discard them or remove the checkout. Code View asks before it moves a checkout with changes.
- Settings shows whether Claude Code and Codex are ready to use and how to fix them when they are not.

### Improved

- When an answer stalls or fails, the conversation says so and offers the next step, for example a retry. Stop ends an answer that hangs.
- Conversations stay readable after an update, and old conversations are removed after a while.

### Fixed

- Long pull request labels and a long button in an empty list stay inside their column.

## 0.1.5 (2026-11-28)

### Improved

- A drop-down list is as wide as its longest choice.
- A row of the connection picker is highlighted across the full width of the list when you hover it.

## 0.1.4 (2026-11-28)

This release has no changes in the app.

## 0.1.3 (2026-11-27)

This is the first public release of Code View. The [README](https://github.com/Crasius/code-view#features) lists what it can do.
