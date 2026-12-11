@AGENTS.md

# Claude Code

`AGENTS.md` above is the project contract. This file adds only Claude Code specifics.

## Generated files
- `.claude/skills` and `.claude/rules` are pointer stubs to `.agents/`. Edit the source in `.agents/`, never a stub. The toolkit update („Baukasten aktualisieren“) regenerates them; `sh .agents/hooks/check-claude.sh` finds stale ones.
- `.claude/settings.json` runs `.agents/hooks/pre-shell.sh` (the history guard) before every Bash and PowerShell call.
- Tier to model and effort: `{"small":{"model":"haiku","effort":"medium"},"mid":{"model":"sonnet","effort":"medium"},"large":{"model":"opus","effort":"medium"},"advisor":{"model":"fable","effort":"high"}}`. Set `model` and `effort` from it when you spawn an agent or a workflow `agent()` call.
- Builders that build or test get a worktree from `scripts/worktree.sh`, not the harness option `isolation: "worktree"`. Why: harness worktrees land in `.claude/worktrees/`, inside the repo, and nothing removes them after the merge.

## Tools
- The app is native egui, so browser tools do not apply to it: kittest walkthroughs prove behaviour, an offscreen render of the harness shows the look (rule `egui`).
- Web fetching tier 1 is `WebFetch` and `WebSearch`.
- Nothing wakes a session after its last message. Start a long job (land, pipeline, release) with `run_in_background` and end the turn only while it runs: its notification re-invokes you. A child agent waits for its own jobs before its final reply.
- A new screen or a redesign: the design skills `ui-ux-pro-max` (direction), `frontend-design` (build) and `web-design-guidelines` (review), in this order. Missing plugins: name them in the report.
