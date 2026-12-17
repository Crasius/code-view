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

## Without CI

Respect the same review policy. For agent-managed integration, verify the proposed tree locally including affected dependents, repository checks and secrets. With a clean, current base, `git merge --ff-only <topic>` can install the verified result. A normal push can publish it to an authorized remote. If the target advanced, reconcile on the topic and reassess. Local-only work needs no remote.

## What actually shipped?

A queued merge or successful push says nothing about completion. Confirm the merged head and target commit with the host, especially after squash. Fetch and fast-forward a clean owner checkout where needed. Leave divergent or busy copies intact. Verify the resulting deployment or installed build and exercise the change. Reuse proven release artifacts. Release this request's preview when no longer needed, then [retire only your workspace](workspace.md). Fix a regression forward or revert it in a new change.
