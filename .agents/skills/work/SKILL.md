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
- Every task runs in a worktree from `scripts/worktree.sh new <task>`. Open work on the same files, which it prints as `open: <task>` lines, joins that task. Why: each task pays one check and one land.
- A change fits the code it lands in. When the host does not fit the requirement, the host is refactored first ([refactor](../work-review/references/refactor.md)), not the change bent around it.
- A behaviour that [references/tests.md](references/tests.md) rates worth a test has one that fails on the old code.
- Before land, `scripts/check.sh` is green and the changed behaviour was exercised live. A docs or harness-only change has no behaviour to exercise.
- Land runs as a background job while other work goes on; done is reported only after its result. At exit 5, every request that waits for the owner goes into one message, so one go covers the list. After a session restart, `worktree.sh status` lists the open tasks.

## A second read
An independent review (skill `work-review`, by a fresh agent that gets the diff and the risk, not your conclusion) pays when the change touches a part the Risk lines of `AGENTS.md` name, or when a miss would be expensive and your own check cannot see it (auth, money, data loss, a migration, a public contract). It runs once and reports; you judge the findings. A reviewer always finds something, so rounds never converge: what matters is fixed, then the change lands; a later round reads only the new commits. Checks a builder or the pipeline already proved are not run again.

## Memory
Files outlive the session. Open work lives in `docs/queue.md`, rulings in `docs/decisions.md`, evidence in the commit bodies. No open requirement exists only in the context: before the context runs out, the work is committed and each open requirement is a queue row.

## Route
| Need | Skill |
|---|---|
| Review a diff | `work-review` |
| Report, decision entry, queue row, English text | `work-writing` |
| Write or change a rule or skill | `work-skills` |
| Add, change or delete a test | [references/tests.md](references/tests.md) |

## When to stop and ask
- A step needs a permission, a destructive action or a change of scope: ask, and go on with other work meanwhile.
- The same permission is denied twice: the report names the blocker and the exact state; no further retry.
- The same defect survives a second fix: no third patch. The problem is restated in the reporter's words and the structural cause found.
