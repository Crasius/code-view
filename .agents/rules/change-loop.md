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
- Land exits 0 landed, 1 stopped before delivery (fix, run again), 3 lock wait, 4 landed with a leftover (the line names it and its fix, then `sweep`), 5 held or waiting for a human review.
- `--hold` keeps a task from merging after its green pipeline: use it to check the review environment first, or when the owner asked to accept the feature first. `land.sh <task> --go` merges it then (after the owner's go, when they asked for one).
- Exercise the change live where it helps most: the running worktree build before land, the review environment of a held task, or the deployed build after the merge. A failure after the merge is fixed forward in a new task.
- Done means the owner's running copy (deploy or installed build) is the new build. Wait for land's result before you report done; a land that dies with the session never merged.
- A release builds each artifact once: the tag reuses the green artifacts of `main`, and no check a green pipeline proved runs again.
- Land increments as soon as each one is safe; a long-lived branch collects conflicts with `main`.

## Facts the scripts rely on
- Agent shells return to the main checkout. Use absolute paths, or start shell calls with `cd <worktree> &&`; a relative path otherwise writes into the main checkout.
- `new` refuses while the main checkout has tracked changes and prints how to move them.
- A slot keeps its build folders between tasks, so the next build is incremental. Never copy or link build folders between slots: build output holds absolute paths.
- All worktrees share one stash; never use a bare `git stash`.
- With an open merge request, push each commit (`git push origin HEAD:<task>`) so the review environment shows it.
- The check keeps its state in `tmp/check/`. An unchanged tree answers at once, and every step runs even after one failed. Read the step log instead of rerunning to see output.
- Without a pipeline, `land` runs the scoped gate (changed projects and their dependents) once.
- A slow check is a defect: scope the step to the changed files, keep its cache or move it to CI.

## Gotchas
- **Green, but nothing ran.** No file matched a step's `paths`. Read the `files changed` line; `check.sh --only <step> --all` runs it anyway.
- **Land exits 4.** A running app, compiler server or scanner holds a file in the slot. The change is landed; stop that process by its id, then `worktree.sh sweep`.
