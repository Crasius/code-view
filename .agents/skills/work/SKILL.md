---
name: work
description: >-
  How work runs in this repo: ship a change through worktree, check and land, when a second review pays,
  and where the report, tests and skill upkeep live. Use at the start of a task, after a context reset, or
  when unsure what comes next. Routes to work-review, work-writing and work-skills. Trigger: "mach weiter",
  "wie arbeiten wir hier", "how do we work here".
---

# How we work in this repo

The owner rules, the done criteria and delegation are in `AGENTS.md`; the commands and landing are in `.agents/rules/change-loop.md`. This skill adds what they leave out.

## Ship a change
The goal is the owner's request working in the product, landed on `main`. How you get there is your call.
- Start with `scripts/worktree.sh new <task>`; it prints `open: <task>` lines for open work on the same files, so fold related work into one task. Each task pays one check and one land.
- Read the code the change lands in. When the host does not fit the requirement, refactor it first ([refactor](../work-review/references/refactor.md)) instead of bending the change around it.
- Test while you work as often as it helps. A behaviour that [references/tests.md](references/tests.md) rates worth a test gets one that fails on the old code.
- Before land, `scripts/check.sh` is green and the changed behaviour was exercised live. A docs or harness-only change has no behaviour to exercise.
- Land as a background job, go on with other work, and report done only after its result. At exit 5, collect every request that waits for the owner in one message, so one go covers the list. After a session restart, `worktree.sh status` lists the open tasks.

## A second read
Ask for an independent review (skill `work-review`, by a fresh agent that gets the diff and the risk, not your conclusion) when a miss would be expensive and your own check cannot see it: auth, money, data loss, migrations, concurrency, a public contract. It runs once and reports; you judge the findings. A reviewer always finds something, so rounds never converge: fix what matters, then land. Never re-run checks a builder or the pipeline already proved.

## Memory
Files outlive the session. Open work lives in `docs/queue.md`, rulings in `docs/decisions.md`, evidence in the commit bodies. When the context is about to run out, commit and write each open requirement as a queue row.

## Route
| Need | Skill |
|---|---|
| Review a diff | `work-review` |
| Report, decision entry, queue row, English text | `work-writing` |
| Write or change a rule or skill | `work-skills` |
| Add, change or delete a test | [references/tests.md](references/tests.md) |

## When to stop and ask
- A step needs a permission, a destructive action or a change of scope: ask, and go on with other work meanwhile.
- The same permission is denied twice: report the blocker and the exact state instead of retrying.
- The same defect survives a second fix: stop patching, restate the problem in the reporter's words and look for the structural cause.
