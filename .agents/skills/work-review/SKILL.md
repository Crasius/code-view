---
name: work-review
description: "Review a diff for scope, correctness, AI code smells and host fit; findings with severity and a fix. Use for a second read of a risky change or someone's diff."
---

# Review a change

Code written by agents fails in ways a normal review misses: it calls members that do not exist, adds logic nobody asked for, keeps old code next to new code, and still passes its tests. Read the files at the current commit (`git diff <base>...HEAD`), not a summary of them. Smell cards: [references/smells.md](references/smells.md). Host fit: [references/refactor.md](references/refactor.md).

## What to look for
- **Scope.** Every hunk maps to a requirement of the request; a hunk without one is unrequested logic, a requirement without a hunk is missing.
- **Correctness.** Called members exist with that signature in the pinned version. String keys (config keys, JSON names, routes, reflection) match their target; the compiler does not check them. Corner cases: empty, missing, boundaries, cancellation, units, encodings, culture, time zones. No "rest unchanged" text or stub that throws "not implemented".
- **Smells and host fit.** The cards in [references/smells.md](references/smells.md); for each new flag, parameter, branch, entry point and copied block, the questions in [references/refactor.md](references/refactor.md).
- **Security.** No secret in code, config or tests. A file path built from outside input is resolved and checked against its root folder. Nothing security-relevant is self-built.
- **Leftovers.** No `TODO`, `FIXME`, commented-out code, or old name of a replaced member, type or route anywhere in the repo.
- **Docs and rules** that the change makes false are corrected in the change.

A topic a check already reports (size, format, names, placement) is not a review topic, and neither is an edge case nobody can reach or hardening nobody asked for. A red check ends the review: send the log back.

## Findings
- Severity: BLOCKER (a failing input, a broken caller, a second path, a broken invariant, a secret or a hidden failure), SHOULD-FIX (names the caller or the next change that gets harder), else NIT.
- Each finding has a file and line, why it hurts, the fix, and its origin: the change caused it, only showed it, or it is unrelated. The author judges what to fix now.
- End with the verdict `land` unless a BLOCKER exists.

## Gotchas
- **A plausible member that does not exist.** Reviewers read the call as intended, and string access escapes the compiler. Look each one up for the pinned version.
- **Unrequested logic looks careful.** An extra cache, retry, option or check looks diligent; then someone maintains it. Remove the hunk; if it is needed, it becomes its own queue row.
- **The root check accepts a sibling folder.** A plain prefix check on `/data/files` also accepts `/data/files-old`, and an unresolved `..` passes. Resolve both paths and add the separator to the root before comparing.
