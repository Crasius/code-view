# Where can I work safely?

Check the actual branch, checkout path, changed files and target. `git worktree list --porcelain` also locates work after a restart. A branch can have another writer and a detached checkout can be in use. Compare overlapping diffs before joining an existing task.

## Starting or resuming

- Use an isolated branch already provided by the client when it fits. For parallel changes, a sibling worktree keeps the owner's running copy stable. One example after fetching the target is `git worktree add --no-track -b <topic> ../<repo>-wt/<topic> origin/<base>`. Use a local base in a local repository.
- Select an exclusive path. Keep Git's refusal if another task claimed the path or branch. Never share an index or take another task's lock. In a shared session use explicit paths for both staging and committing. Stashes span all worktrees.
- Agent shells can reset their current directory between calls. Check the working directory before relative writes. An unexpected dirty checkout deserves investigation, never a blanket reset.

## Reusing build output

Prefer a released copy near the intended base. Switching there writes just the differences and preserves local build paths. A clean status or detached HEAD alone says nothing about ownership.

For a handoff between sessions, Git can mark one linked checkout available. The marker is local to that worktree. No shared registry or background process is needed.

1. **Find** an unlocked, detached candidate with `git worktree list --porcelain`. In that checkout, `git rev-parse --verify --quiet refs/worktree/available` gives the offered commit. Skip unmarked copies unless you already own them.
2. **Claim** with `git update-ref -d refs/worktree/available <offered-commit>`. The expected commit is essential. If another session took it first, this fails. Leave the copy alone and choose another path.
3. **Verify** it is still detached at that commit, clean (`git status --porcelain`) and idle, including ignored files and processes. If anything is unexpected, leave it unmarked and investigate. Otherwise `git switch --no-track -c <topic> <base-ref>` starts work. Refresh dependencies when inputs changed or packages are missing.

The claim coordinates participants only. For an unknown checkout or a client that manages its own assignments, use its ownership rules or a fresh path. Keep outputs local because they can embed absolute paths.

## Releasing space

[Confirm the merge](delivery.md) before retiring a branch. Check tracked, untracked **and ignored** work, other sessions, mounted paths and running processes first. A clean checkout can stay warm with `git switch --detach <verified-base>` or be removed from another checkout with `git worktree remove <path>`. A merged branch can go with `git branch -d <topic>`. A refusal after squash calls for checking the exact merged request, never a blind force delete.

To **offer** your own idle, detached copy after those checks, run `git update-ref refs/worktree/available HEAD ""` there as the final action. The empty old value requires an absent marker. Leave client-managed and owner checkouts alone.

Count build folders across all copies, including the owner's. A useful starting budget is 60 GB per repository, with one warm copy. Under pressure reclaim stale artifacts from idle copies first. Keep active checkouts, local data and linked stores safe. A lock or held file calls for identifying its owner. Only stop a process you started. Report cleanup separately from a successful merge.
