# Feature refactor

A new requirement lands in code that fits it. When the code does not fit, it is refactored first, then the requirement is added. This holds when you add to existing code and when you review a diff.

## Goal
- The host of a change answers one question, nameable today. The product gets better from the refactor: the old callers and the new requirement both gain.
- No workaround exists because a workaround was possible. Technical possibility is not fit.

## Misfit signals
One signal is enough to stop the addition and design the refactor.
- A flag, mode, optional field or enum member that only the new case reads.
- A branch in the host that tests which caller or case runs.
- A copied pipeline, component or query with a few lines changed in the copy.
- A value passed through a layer that has no use for it.
- A new member that cannot be named in the words of the host, so it carries a comment.
- A second entry point next to the existing one.
- A broken host invariant: an order, a lifetime, a transaction boundary or a cache key.
- An adapter, wrapper or helper whose only job is the mismatch.
- An existing caller that gets longer or more complex because of the addition.

## The fit test
- The new requirement reads as an ordinary member of the host. It needs no comment.
- Every existing caller stays the same or gets shorter.
- The host still answers exactly one question. When it answers two, it is split.

No refactor when the host fits, when only its style bothers you, when it is outside the path of the requirement, or when its known debt is not touched (report the debt).

## The three outcomes
| The host | Action |
|---|---|
| Fits the requirement | Extend it. Name the pattern you follow. |
| Does not fit and answers the same question | Refactor it. Then add the requirement. |
| Does not fit and answers a different question | Build the correct home. Move the parts that belong there. |

A host is never stretched over a second question to save a new type.

## How to tell it is met
- The refactor is its own commit and keeps the behaviour of every existing caller identical; the requirement follows in the next commit, on the new shape.
- Every caller has moved, and every replaced member, flag, branch and test helper is gone in the same change. No old path, no `V2`, no shim.
- The commit body names the gain for the old callers and the proof that their behaviour survived.

## Bound
- A host refactor rides in the change when it stays in the task's files and is no larger than the change itself.
- A larger refactor runs first as its own task when the choice is yours to make, open to veto. When it changes a public contract or the scope, the owner gets numbered options.
- The workaround stays forbidden. The bound changes only where the refactor runs.

## Findings
Each new flag, parameter, branch, entry point and copied block is judged by two questions: does the host answer this question already, and do the old callers gain from the change or only carry it?

A finding names the misfit signal, the host file and line, one caller that gets worse and the avoided refactor. A workaround is SHOULD-FIX; it is a BLOCKER when it copies a pipeline, adds a second entry point or breaks a host invariant. When the owner picks the workaround, a decision entry records it, with the refactor as a queue row.
