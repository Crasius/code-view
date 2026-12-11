# Decisions

Only an owner ruling or a choice the owner may veto gets an entry; at most one per task. Everything else lives in the commit body.

- Heading `## D-0001 <title>`, then the lines Decision, Why and Status.
- A new decision goes at the bottom with the next free id. Never renumber and never reuse an id.
- Decision: one or two sentences. Why: the reason and its evidence.
- Status: open to veto, owner-approved or vetoed.
- A changed decision is rewritten in place under its id. The commit body names the old statement. Why: one entry per topic shows the rule in force; a chain of superseded entries makes the reader resolve it.
- A dropped decision leaves the file in the commit that drops it.

## D-0001 Pushing, landing and releasing need no go
Decision: An agent pushes, lands (`scripts/land.sh`) and cuts a release (`docs/release.md`) without asking; the order stands until the owner revokes it. Writes from the app or a test to the owner's real accounts still need the owner's yes per pull request and action (AGENTS.md, Live hosts).
Why: Owner decisions of 2026-12-01 (stop asking whether to push) and 2026-12-11 (merges and releases are not permission questions); many owner turns before that only said "push", "release" or "tag".
Status: owner-approved
