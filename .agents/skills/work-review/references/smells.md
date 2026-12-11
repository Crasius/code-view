# Smell cards

Read this in step 4 of the review. Each card has the smell, why it hurts, how to find it and the fix. Stack rules (`.agents/rules/<stack>.md`) give the exact analyzer or lint rule for a card when one exists.

## Duplicated paths

- **Smell:** a new block repeats logic that exists elsewhere, in the diff or in the tree. A helper is written again with other names.
- **Why it hurts:** a fix lands in one copy, and the copies drift apart.
- **Find it:** for each added block of 5 or more lines, describe the job (input, output, verb) and search for that job, not for the name. Token-based duplicate checks miss rewritten helpers.
- **Fix:** reuse the existing code. If two places need it, move it to the module that owns the concept and call it from both.

## Parallel old and new code

- **Smell:** the old version stays next to the new one: a `_old`, `V2` or `Legacy` name, a re-export, an adapter between old and new, a forwarder, a fallback for old data or an old format.
- **Why it hurts:** every reader must understand both paths. Nobody removes the old one later.
- **Find it:** list what the change replaces. Search the repo for each old name.
- **Fix:** move every caller to the new path and delete the old one in the same change. Contracts change in place: producer and every consumer in one change.

## Try/catch that hides failures

- **Smell:** a catch that only logs and carries on, returns a default, or wraps code that cannot fail.
- **Why it hurts:** the broken path never shows. A bug turns into a silent default.
- **Find it:** list every added catch. Classify it as handle, translate or rethrow.
- **Fix:** handle it with a visible outcome, translate it into an explicit failure result, or rethrow. Delete a catch around code that cannot fail.

## Special-case patches

- **Smell:** a branch for one exact input, caller, id or file name. A check like `if (name == "x")`.
- **Why it hurts:** it fixes the instance and hides the cause. The next similar case fails the same way.
- **Find it:** look for literals in new conditions and for branches that test which caller runs.
- **Fix:** find the cause and fix it for the whole class of inputs. Add a regression test for the class.

## Dead options

- **Smell:** a flag, parameter, setting or enum member that no caller sets, or that only one new case reads.
- **Why it hurts:** every reader must reason about a value that never changes. It hides a misfit (see the feature-refactor pass).
- **Find it:** search for every new option and list its readers and writers.
- **Fix:** delete it, or refactor the host so the new case needs no option.

## Over-abstraction

- **Smell:** an interface with one implementation and no test that substitutes it; a factory that always returns one type; a wrapper that only forwards calls; configuration for values that never change.
- **Why it hurts:** more files and indirection for no behaviour. Readers search for the real code.
- **Find it:** list every new interface, base class, factory and wrapper. Name the second implementation or the test that uses it.
- **Fix:** inline it. Add the abstraction when the second case exists.

## Defensive overkill

- **Smell:** null checks on values the type system says are present; validation repeated inside inner layers; branches for cases that cannot occur.
- **Why it hurts:** noise, and a wrong default can hide a real bug.
- **Find it:** for each added check, name where the data enters the system.
- **Fix:** validate once at the boundary where data enters. Inner code trusts its types. Delete each branch that no caller or test reaches.

## Leftovers

- **Smell:** `TODO`, `FIXME`, `HACK`, commented-out code, debug logging, unused members.
- **Why it hurts:** a TODO is a promise nobody tracks. Commented code rots unchecked.
- **Find it:** `git diff <range> -U0` and the unused-code warnings of the stack.
- **Fix:** finish the work now, or record the follow-up as a row in `docs/queue.md`. Delete commented code. Before you delete unreferenced code, check that it is not missing wiring.

## Oversized files and folders

- **Smell:** a file or folder over the size budget of the stack rule; a type with many unrelated members; a folder that mixes several features.
- **Why it hurts:** a reader cannot hold the unit in view, and unrelated changes collide in one file.
- **Find it:** compare line counts and file counts with the budgets in `.agents/rules/<stack>.md`. Without a stack rule, flag a file the reader cannot read in one pass.
- **Fix:** split by responsibility or by feature. Never split by line count alone.

## Hallucinated members

- **Smell:** a call to a member, option or package version that does not exist, or that changed in a recent release.
- **Why it hurts:** typed calls fail at build time. String-keyed access fails only at run time.
- **Find it:** the build with full diagnostics after every edit; for string keys, a search for the target.
- **Fix:** look the member up in the docs of the pinned version and correct the call.
