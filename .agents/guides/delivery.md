# Is this change ready to integrate?

[Project merge policy](../rules/change-loop.md) decides who may merge. Pick the client that fits. Publishing, accepting a change and deploying have distinct permissions.

## A branch with a review request

Find the request by repository, source and target. Reuse the open request and the pipeline for its current head. After a successful push, compare the remote head with your commit and [review the live title, description and visuals](../skills/git-mr-description/SKILL.md). Preserve edits by other authors. A retry or a slow host is a reason to read back state before writing again.

| Situation | What matters |
|---|---|
| Draft, preview, requested acceptance or human review | Keep the request open without auto-merge. Record a pending decision where the next session can find it. A green build cannot release a hold. |
| Target advanced | Verify the proposed result with the current target. If needed, merge the base into the topic, resolve conflicts and refresh affected checks and review evidence. |
| Pipeline failed or missing | Inspect failed jobs and child pipelines, including logs. Fix the cause or retry a transient failure. Find the current pipeline before starting another. Use completion notifications when available. |
| Ready to merge | Confirm approvals, resolved objections and green checks on the reviewed SHA. Bind the operation to that SHA and follow project merge settings. A new head needs a new assessment. |

On GitLab, auto-merge can merge immediately before a pipeline exists. Use it only when the server requires successful pipelines, the current head has one and the approved scope cannot change unnoticed. When in doubt, merge the verified green SHA explicitly.

## Risk tiers, protection and mirrors

- **Match review independence to blast radius and reversibility.** Follow the three risk tiers in skill `work-review` (`SKILL.md`, single home) together with the project's `merge_policy`: low-risk reversible changes merge on green checks; medium-risk shared/core changes require two independent reviews (distinct model families where available, else two fresh reviews) before merging; high-risk irreversible changes require review plus a decision brief and human merge.
- **Enforce branch invariants on the server.** Local hooks are only the first line; verify hosted repositories protect their default branch server-side (no direct force push, green pipeline required).
- **Keep public mirrors leak-free.** Before publishing to a public mirror, ensure no private paths, internal endpoints, internal MR templates or secrets exist in the mirrored tree or history.
- **Coordinate concurrent work and use checkout-safe Git primitives.** On semi-linear targets with concurrent threads, integrate by merging the updated base into the topic branch rather than rewriting shared history, and avoid saturating shared runners with speculative pushes. Prefer checkout-safe modern Git primitives (such as `git merge-tree --write-tree <base> <topic>` to probe merge conflicts without mutating a working tree) and keep scripts free of deprecated aliases ahead of major Git releases.

## Without CI

Respect the same review policy. For agent-managed integration, verify the proposed tree locally including affected dependents, repository checks and secrets. With a clean, current base, `git merge --ff-only <topic>` can install the verified result. A normal push can publish it to an authorized remote. If the target advanced, reconcile on the topic and reassess. Local-only work needs no remote.

## What actually shipped?

A queued merge or successful push says nothing about completion. Confirm the merged head and target commit with the host, especially after squash. [Refresh the owner checkout](workspace.md#after-merge) and keep its uncommitted edits. Verify the resulting deployment or installed build and exercise the change. Reuse proven release artifacts. [Clean up the completed task](workspace.md#after-merge) once its resources are no longer in use. Fix a regression forward or revert it in a new change.
