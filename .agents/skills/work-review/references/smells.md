# Smell cards

Each card has the smell, why it hurts, how it shows and the state that clears it. Stack rules (`.agents/rules/<stack>.md`) give the exact analyzer or lint rule for a card when one exists.

## Duplicated paths

- **Smell:** a new block repeats logic that exists elsewhere, in the diff or in the tree. A helper is written again with other names.
- **Why it hurts:** a fix lands in one copy, and the copies drift apart.
- **How it shows:** a search for the job of an added block (input, output, verb) finds a second home. A search for the name does not, and token-based duplicate checks miss rewritten helpers.
- **Cleared when:** the job has one implementation, in the module that owns the concept, and every place calls it.

## Parallel old and new code

- **Smell:** the old version stays next to the new one: a `_old`, `V2` or `Legacy` name, a re-export, an adapter between old and new, a forwarder, a fallback for old data or an old format.
- **Why it hurts:** every reader must understand both paths. Nobody removes the old one later.
- **How it shows:** a repo search for a name the change replaces still finds it.
- **Cleared when:** every caller uses the new path and the old one is gone in the same change. Contracts change in place: producer and every consumer in one change.

## Try/catch that hides failures

- **Smell:** a catch that only logs and carries on, returns a default, or wraps code that cannot fail.
- **Why it hurts:** the broken path never shows. A bug turns into a silent default.
- **How it shows:** an added catch that is neither handle, translate nor rethrow.
- **Cleared when:** each catch handles the failure with a visible outcome, translates it into an explicit failure result, or rethrows; code that cannot fail has no catch.

## Special-case patches

- **Smell:** a branch for one exact input, caller, id or file name. A check like `if (name == "x")`.
- **Why it hurts:** it fixes the instance and hides the cause. The next similar case fails the same way.
- **How it shows:** literals in new conditions; branches that test which caller runs.
- **Cleared when:** the cause is fixed for the whole class of inputs and a regression test covers the class.

## Dead options

- **Smell:** a flag, parameter, setting or enum member that no caller sets, or that only one new case reads.
- **Why it hurts:** every reader must reason about a value that never changes. It hides a misfit ([refactor](refactor.md)).
- **How it shows:** a new option with no writer, or with one reader.
- **Cleared when:** the option is gone, or the host is refactored so the new case needs none.

## Over-abstraction

- **Smell:** an interface with one implementation and no test that substitutes it; a factory that always returns one type; a wrapper that only forwards calls; configuration for values that never change.
- **Why it hurts:** more files and indirection for no behaviour. Readers search for the real code.
- **How it shows:** a new interface, base class, factory or wrapper without a named second implementation or a test that uses it.
- **Cleared when:** it is inlined; the abstraction arrives with the second case.

## Defensive overkill

- **Smell:** null checks on values the type system says are present; validation repeated inside inner layers; branches for cases that cannot occur.
- **Why it hurts:** noise, and a wrong default can hide a real bug.
- **How it shows:** an added check far from the place where the data enters the system.
- **Cleared when:** data is validated once at the boundary where it enters, inner code trusts its types, and no branch remains that no caller or test reaches.

## Leftovers

- **Smell:** `TODO`, `FIXME`, `HACK`, commented-out code, debug logging, unused members.
- **Why it hurts:** a TODO is a promise nobody tracks. Commented code rots unchecked.
- **How it shows:** `git diff <range> -U0` and the unused-code warnings of the stack.
- **Cleared when:** the work is finished or its follow-up is a row in `docs/queue.md`, and commented code is gone. Unreferenced code can be missing wiring rather than dead; it leaves only when it is dead.

## Oversized files and folders

- **Smell:** a file or folder over the size budget of the stack rule; a type with many unrelated members; a folder that mixes several features.
- **Why it hurts:** a reader cannot hold the unit in view, and unrelated changes collide in one file.
- **How it shows:** line and file counts over the budgets in `.agents/rules/<stack>.md`; without a stack rule, a file the reader cannot read in one pass.
- **Cleared when:** it is split by responsibility or by feature, never by line count alone.

## Hallucinated members

- **Smell:** a call to a member, option or package version that does not exist, or that changed in a recent release.
- **Why it hurts:** typed calls fail at build time. String-keyed access fails only at run time.
- **How it shows:** the build with full diagnostics; for string keys, a search for the target.
- **Cleared when:** the call matches the docs of the pinned version.
