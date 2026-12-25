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

## After merge

[Confirm the merged head and target](delivery.md) first. A green check, queued merge or updated topic branch is too early. If the branch has moved, protect the newer work.

- **Refresh the owner checkout.** A stale default checkout misleads the owner and the next session. When it is on the target branch, fetch and run `git merge --ff-only --autostash <remote>/<target>` there, also with uncommitted edits. The exit code is 0 even when restoring the edits conflicts, so read `git status` and `git stash list` afterwards. Resolve each conflict so the merged change and the owner's edit both survive. Run `git reset` to unstage, then drop your verified autostash entry (`git stash drop <stash> # discard-ok: own autostash`) once the files hold the owner's edits. The result is the merged target plus the owner's work as uncommitted edits, nothing committed. If Git refuses the fast-forward, an operation is in progress or another branch is checked out, leave it and report why.
- **Release task resources.** Stop your own finished jobs and release this request's preview. Remove disposable fixtures, temporary exports, test databases and logs you created once evidence is saved. Include scratch paths outside the checkout. Preserve user data, deliverables and anything needed for a running job or diagnosis.
- **Check before removing.** Inspect tracked, untracked **and ignored** files, locks, processes and other sessions. Check mounts, junctions and shared stores. Git can remove ignored files with a worktree. Avoid blanket cleans. Claim an offered copy before touching it.
- **Keep the useful cache.** Look for an existing idle copy first. Usually one reusable path per repo is enough. Prefer the one with useful build output. Remove your redundant checkout from elsewhere with `git worktree remove <path>`. To keep your copy, run `git switch --detach <verified-base>` there after cleanup.
- **Retire the topic.** Verify its tip is included in the target before `git branch -d <topic>`. For a squash, compare the exact merged request and preserve any extra commits. Respect remote branch ownership and the host's source-branch policy.
- **Verify the result.** Check remaining worktrees, task paths and any shared resources you released. Report leftovers with a reason separately from merge success.

To **offer** your own idle, detached copy after those checks, run `git update-ref refs/worktree/available HEAD ""` there as the final action. The empty old value requires an absent marker. Leave client-managed and owner checkouts alone.

Count build folders across all copies, including the owner's. A useful starting budget is 60 GB per repository. Reclaim stale artifacts from owned idle copies first. Never stop someone else's process to meet a budget.
