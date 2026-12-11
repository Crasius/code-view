# Queue

The complete list of open work. One row per item; the row is removed in the last commit of the change that closes it.
A long run may keep a short head here, above the table: what runs, since when, where it stops. It removes the head at its stop.

| Id | Item | Where | Notes |
|---|---|---|---|
| Q-003 | Decide who may fix a commit the publish check flags: `.agents/rules/git-flow.md` (Public history) sends every finding to the owner, while `AGENTS.md` (Git) and the hook's message let a sole writer amend its own HEAD. | `.agents/rules/git-flow.md`, `.agents/hooks/check-publish.sh` | Recommended: write the sole-writer exception into git-flow.md, since `history-guard.sh` already enforces it and the commit is not yet public. |
| Q-004 | Decide how unedited toolkit text that contradicts this pipeline is settled: `.agents/rules/change-loop.md` (a tag reuses main's artifacts), `.agents/rules/ci.md` (main repeats no check; cache no build output) and `.agents/rules/rust-build.md` (never cache `target/`) say the opposite of `docs/release.md` (Pipelines, Build cache; D-0002). | `.agents/rules/change-loop.md`, `.agents/rules/ci.md`, `.agents/rules/rust-build.md` | Recommended: a toolkit change that lets a project override these goals with a recorded decision; until then one line in each project copy that points to `docs/release.md` and D-0002. |
| Q-005 | Decide whether `scripts/land-pr.sh` lists `.codex/` among the files to read first, as `.agents/rules/git-flow.md` (Pull requests from GitHub) says it does. | `scripts/land-pr.sh`, `.agents/rules/git-flow.md` | Recommended: add `^\.codex/` to the script's pattern; `.codex/hooks.json` runs commands like `.claude/`, which the list already has. |
| Q-006 | Decide on the clippy bans that `.agents/rules/egui.md` (lines 17-18) claims `clippy.toml` has (`Ui::put`, `Ui::scope_builder`, `Instant::now`, `SystemTime::now`) and it does not. | `.agents/rules/egui.md`, `clippy.toml` | Recommended: drop the claim from the project copy and from the toolkit text; the code calls `Instant::now` directly in many crates, so the bans would be a refactor of their own. |
| Q-007 | Decide how `.agents/rules/git-flow.md` gets under the always-on budget (6,092 of 4,600 bytes): shorten the D-0001 line, keep only the prohibitions of the mirror line (Remotes), move the transplant steps to `docs/release.md`. | `.agents/rules/git-flow.md`, `docs/release.md` | Recommended: move the transplant steps and the repeated mirror text to `docs/release.md` and keep the prohibitions (no old tags or branches, no `--allow-unrelated-histories`, transplant with `git cherry-pick`) in the rule. |
| Q-008 | Decide whether to split `.agents/rules/rust.md` (32 KB) and `.agents/rules/testing.md` (17 KB), both far over the 6,000-byte rule budget; cutting their duplicates of `rust-build.md`, `egui.md` and `rust-tests.md` does not get them under it. | `.agents/rules/rust.md`, `.agents/rules/testing.md` | Recommended: drop the duplicates, move "Writing a walkthrough" into the module doc of `crates/review-app/src/app/walkthrough.rs`, split `rust.md` into code rules and a Workspace and Ship rule; the rest is author context that stays. |

- Ids run Q-001, Q-002 and so on; a new row takes the next free one, and no id is reused.
- Where: the files, projects or pages the item touches. Notes: the next step.
- An owner action (a setting, a login, an approval) is a row too.
- Done work leaves the list; its evidence is in the commit body.
