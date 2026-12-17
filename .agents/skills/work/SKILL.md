---
name: work
description: >-
  How work runs in this repo: isolate a change, verify it and choose a delivery path, when a second review pays,
  and where the report, tests and skill upkeep live. Use at the start of a task, after a context reset, or
  when unsure what comes next. Routes to work-review, work-writing and work-skills. Trigger: "mach weiter",
  "wie arbeiten wir hier", "how do we work here".
---

# How we work in this repo

The owner rules, the done criteria and delegation are in `AGENTS.md`; verification and integration are in `.agents/rules/change-loop.md`. This skill adds what they leave out.

## Ship a change
The goal is the owner's request working in the product, landed on `main`. How you get there is your call.
- Check who owns overlapping work and which branch already covers it. [Workspace choices](../../guides/workspace.md)
- A change fits the code it lands in. When the host does not fit the requirement, the host is refactored first ([refactor](../work-review/references/refactor.md)), not the change bent around it.
- A behaviour that [references/tests.md](references/tests.md) rates worth a test has one that fails on the old code.
- What would prove the changed behavior works? Choose [checks](../../guides/checks.md) for the risks. For a hook, a real tool payload is usually more informative than a product build.
- Confirm what was [delivered](../../guides/delivery.md). Distinguish an open request, a merged commit and a running release. Group any outstanding owner decisions.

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
