# Change loop: worktree, check, land

Every change lives in its own worktree. The main checkout stays clean on `main`: the owner runs the product there, and new worktrees start from it. `scripts/land.sh` is the only writer of `main`; the history guard denies commit, merge and push on `main`.

## Commands (`scripts/...`)
| Step | Command |
|---|---|
| Start | `worktree.sh new <task>`: fast-forwards `main`, switches a parked slot (`../<repo>-wt/w<n>`) to the task, prints the path last |
| Check | `check.sh` in the worktree: runs what changed since the last green check; `--all` runs everything, `--only <step>` one step |
| Land | `land.sh <task>`, as a background job: merges `main` in, checks, delivers (with a pipeline: a merge request that merges on its green pipeline), parks the slot, runs `sweep` |
| Tidy | `worktree.sh status`, `path <task>`, `list`, `drop <task>`, `sweep [--dry-run]` |

- `land` merges by itself: with a pipeline through a merge request on its green pipeline, else after the scoped gate.
- For a new or changed merge request, use `git-mr-description`. Pipe the title on line one and the Markdown body below it to `land.sh <task> --mr`. This replaces the title and body together. Use `--keep-mr` if both still fit a changed head. A retry of the same head needs neither.
- Exit 0 means landed (`--publish`: published only), 1 stopped before delivery, 3 lock wait, 4 landed with a leftover (fix it, then `sweep`), 5 held or waiting for review.
- `--hold` keeps a task from merging after its green pipeline, for a check in the review environment or when the owner asked to accept the feature first. `land.sh <task> --go` merges it then (after the owner's go, when they asked for one).
- Done means the owner's running copy (deploy or installed build) is the new build and the change was exercised live (worktree build, review environment of a held task, or the deployed build). A failure after the merge is fixed forward in a new task.
- Done is reported only after land's result arrived. Why: a land that dies with the session never merged.
- A release builds each artifact once: the tag reuses the green artifacts of `main`, and no check a green pipeline proved runs again.
- Each increment lands as soon as it is safe. Why: a long-lived branch collects conflicts with `main`.

## Outcomes
- A fix for a regression names the commit that caused it in its body: `Regression-of: <sha>`. A revert keeps git's `This reverts commit <sha>` line. Why: `git log --grep` then shows what landed wrong and where, so risk is judged from outcomes, not from opinion.
- That fix also brings the Risk lines of `AGENTS.md` up to date: the part that broke gets a line, or the check that would have caught it; a line whose reason is gone leaves.
- A part on the Risk list that ordinary changes keep touching is a design defect: it is narrowed to the least code that carries the risk.
- A red `main` is repaired once, in its own task. Other tasks wait for that land, which `land` then merges in, instead of repairing `main` in their branches.

## Facts the scripts rely on
- Agent shells return to the main checkout: a relative path writes there unless the call starts with `cd <worktree> &&`.
- `new` refuses while the main checkout has tracked changes and prints how to move them.
- A slot keeps its build folders between tasks, so the next build is incremental. Never copy or link build folders between slots: build output holds absolute paths.
- All worktrees share one stash; a bare `git stash` mixes tasks and is never used.
- For an intermediate push to an open request, add `--publish` to land. It syncs the request without waiting for CI or asking GitLab to merge.
- The check keeps its state in `tmp/check/`. An unchanged tree answers at once, and every step runs even after one failed. The step log holds the output; a rerun of an unchanged tree shows none.
- Without a pipeline, `land` runs the scoped gate (changed projects and their dependents) once.
- A slow check is a defect: its step is scoped to the changed files, keeps its cache, or runs in CI.

## Gotchas
- **Green, but nothing ran.** No file matched a step's `paths`. The `files changed` line shows it; `check.sh --only <step> --all` runs it anyway.
- **Land exits 4.** A running app, compiler server or scanner holds a file in the slot. The change is landed; the slot is free once that process is stopped by its id and `worktree.sh sweep` ran.
