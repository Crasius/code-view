---
name: work-review
description: "Review a diff for scope, correctness, AI code smells and host fit; findings with severity and a fix. Use for a second read of a risky change or someone's diff."
---

# Review a change

Code written by agents fails in ways a normal review misses: it calls members that do not exist, adds logic nobody asked for, keeps old code next to new code, and still passes its tests. A review judges the files at the current commit (`git diff <base>...HEAD`), never a summary of them. Smell cards: [references/smells.md](references/smells.md). Host fit: [references/refactor.md](references/refactor.md).

## A reviewed change holds
- **Scope.** Every hunk maps to a requirement of the request; a hunk without one is unrequested logic, a requirement without a hunk is missing.
- **Correctness.** Called members exist with that signature in the pinned version. String keys (config keys, JSON names, routes, reflection) match their target; the compiler does not check them. Corner cases hold: empty, missing, boundaries, cancellation, units, encodings, culture, time zones. No "rest unchanged" text or stub that throws "not implemented".
- **Smells and host fit.** None of the cards in [references/smells.md](references/smells.md) applies; each new flag, parameter, branch, entry point and copied block passes [references/refactor.md](references/refactor.md).
- **Security.** No secret in code, config or tests. A file path built from outside input is resolved and checked against its root folder. Nothing security-relevant is self-built.
- **Leftovers.** No `TODO`, `FIXME`, commented-out code, or old name of a replaced member, type or route anywhere in the repo.
- **Docs and rules** that the change makes false are corrected in the change.

A topic a check already reports (size, format, names, placement) is not a review topic, and neither is an edge case nobody can reach or hardening nobody asked for. A red check ends the review: the log goes back.

## Risk-tiered review depth
This section is the single home for review depth; match review independence and human gatekeeping to blast radius and reversibility (respecting the project's merge policy):
- **Low risk** (reversible, outside `AGENTS.md` Risk): green affected checks suffice; no fixed review step.
- **Medium risk** (shared hooks, core infrastructure, cross-cutting refactors, `AGENTS.md` Risk areas): run two independent reviewers from distinct model families/providers on the same commit diff so shared blind spots do not pass (when only one model family is available, run two independent fresh-context reviews); fix BLOCKERs and re-verify only the new commits before integrating.
- **High risk** (irreversible data/schema migrations, auth, money, data-loss paths, public contracts): pair independent cross-model review (or two fresh reviews + owner escalation when only one family exists) with a visual decision brief (a concise summary or interactive review page showing options, trade-offs and impact) for the owner; never auto-merge.

## Findings
- A finding names a pattern once, with every place it occurs. Why: one comment per place hides the pattern and costs a round per place.
- Severity: BLOCKER (a failing input, a broken caller, a second path, a broken invariant, a secret or a hidden failure) or SHOULD-FIX (names the caller or the next change that gets harder). Anything smaller is left out.
- Each finding has a file and line, why it hurts, the fix, and its origin: the change caused it, only showed it, or it is unrelated. A defect the change did not cause never blocks its land; it becomes a queue row. The author judges what to fix now.
- A later round reads only the commits since the last one (`git diff <reviewed sha>..HEAD`) and reopens no finding that was settled.
- The review ends with the verdict `land` unless a BLOCKER exists.

## Facts no agent could derive
- **A plausible member that does not exist.** Reviewers read the call as intended, and string access escapes the compiler. Only a lookup in the pinned version settles it.
- **Unrequested logic looks careful.** An extra cache, retry, option or check looks diligent; then someone maintains it. It leaves the change; if it is needed, it becomes its own queue row.
- **The root check accepts a sibling folder.** A plain prefix check on `/data/files` also accepts `/data/files-old`, and an unresolved `..` passes. Only resolved paths compared against the root plus its separator hold.
