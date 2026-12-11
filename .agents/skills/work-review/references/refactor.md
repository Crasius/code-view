# Feature refactor

Read this before you add a requirement to existing code, and in step 4 of the review. A new requirement lands in code that fits it. When the code does not fit, refactor it first, then add the requirement.

## The rule
- Read the host before you add to it. Name the one question it answers today.
- Ask: does the product get better when I refactor this host with the new requirement in mind? When yes, refactor it. The old callers and the new requirement must both gain.
- Never pick a workaround because a workaround is possible. Technical possibility is not fit.

## Misfit signals
One signal is enough. Stop the addition and design the refactor.
- You add a flag, mode, optional field or enum member that only the new case reads.
- You add a branch in the host that tests which caller or case runs.
- You copy a pipeline, component or query and change a few lines in the copy.
- You pass a value through a layer that has no use for it.
- You cannot name the new member in the words of the host, so you add a comment.
- You add a second entry point next to the existing one.
- You break a host invariant: an order, a lifetime, a transaction boundary or a cache key.
- You write an adapter, wrapper or helper whose only job is the mismatch.
- An existing caller gets longer or more complex because of the addition.

## The fit test
1. The new requirement reads as an ordinary member of the host. It needs no comment.
2. Every existing caller stays the same or gets shorter.
3. The host still answers exactly one question. When it answers two, split it.

No refactor when the host fits, when only its style bothers you, when it is outside the path of the requirement, or when its known debt is not touched (report the debt).

## The three outcomes
| The host | Action |
|---|---|
| Fits the requirement | Extend it. Name the pattern you follow. |
| Does not fit and answers the same question | Refactor it. Then add the requirement. |
| Does not fit and answers a different question | Build the correct home. Move the parts that belong there. |

Never stretch a host over a second question to avoid a new type.

## How to refactor
1. Refactor first and keep the behaviour of every existing caller identical. Commit the refactor alone.
2. Add the requirement in the next commit, on the new shape.
3. Move every caller and delete every replaced member, flag, branch and test helper in the same change. No old path, no `V2`, no shim.
4. Name the gain for the old callers and the proof that their behaviour survived in the commit body.

## Bound
- A host refactor rides in the change when it stays in the task's files and is no larger than the change itself.
- A larger refactor runs first as its own task when the choice is yours to make, open to veto. When it changes a public contract or the scope, give the owner numbered options.
- The workaround stays forbidden. The bound changes only where the refactor runs.

## Finding questions
For every new flag, parameter, branch, entry point and copied block:
1. Does the host answer this question already?
2. Do the old callers gain from the change, or do they only carry it?

A finding names the misfit signal, the host file and line, one caller that gets worse and the avoided refactor. A workaround is SHOULD-FIX; it is a BLOCKER when it copies a pipeline, adds a second entry point or breaks a host invariant. When the owner picks the workaround, record a decision entry with the refactor as a queue row.
