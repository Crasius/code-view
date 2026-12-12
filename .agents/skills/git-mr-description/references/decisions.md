# Which engineering choice matters here?

## What makes the choice safe, and what does it cost?

Give a reviewer the assumption they could challenge. When a sentence explains the decision, an architecture diagram adds little.

> **One archive per published version.** Published files are immutable, so visitors can share the first build. We pay for one stored archive per downloaded version. Drafts still build on demand.

## A contract at the boundary

Show the smallest exchange that lets a reader judge a client change. Here the difference is what a retry means.

| Request | Response | Client consequence |
|---|---|---|
| First submission | `202` and a job URL | Follow that job |
| Same key and payload | Same job URL | Safe to retry a lost response |
| Same key, changed payload | `409` | A new submission needs a new key |

## Two clocks, one failure

When order or ownership is the hard part, lead with its visible effect. Give the diagram one job. This one explains the gap after a worker crash.

> **A retry can time out again.** The client stops waiting eight minutes before another worker can take over.

```mermaid
sequenceDiagram
    participant C as Client
    participant S as Service
    C->>S: 0 min · request archive
    Note over S: Worker takes lease and crashes
    Note over C: 2 min · client times out
    C->>S: 3 min · retry
    Note over S: Lease still held
    Note over C: 5 min · second timeout
    Note over S: 10 min · another worker can take over
```

The timeout is local, so the client gets a note. A response arrow would imply the service sent an error. Where the host cannot render the diagram, a short timeline often fits.

## What happens during rollout?

The architectural risk may be a temporary mix of versions. Describe the point at which a rollback changes character.

> **Old readers can coexist with new writers until dual writes stop.** After that, a rollback needs a backfill for records written only in the new format.

A boundary that changes the release decision stays visible. Recovery commands and secondary paths can sit behind a disclosure.
