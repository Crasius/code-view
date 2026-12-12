# Which engineering choice matters here?

## What makes the choice safe, and what does it cost?

Give a reviewer the assumption they could challenge. When a sentence explains the decision, an architecture diagram adds little.

Published files never change, so downloads can share one build.

**Storage cost** · One archive per downloaded version.

## A contract at the boundary

Show the smallest exchange that lets a reader judge a client change. Here the difference is what a retry means.

Reusing a key is safe only for an identical request.

| Payload | Result |
|---|---|
| Same | Original job URL |
| Changed | `409` · use a new key |

## Two clocks, one failure

When order or ownership is the hard part, lead with its visible effect. Give the diagram one job. This one explains the gap after a worker crash.

> **Retries can time out again** until the lease expires.

```mermaid
sequenceDiagram
    participant C as Client
    participant S as Service
    C->>S: Request archive
    Note over S: Worker crashes with lease
    Note over C: 2 min · timeout
    C->>S: Retry
    Note over S: 10 min · takeover possible
```

The timeout is local, so the client gets a note. A response arrow would imply the service sent an error. Where the host cannot render the diagram, a short timeline often fits.

## What happens during rollout?

The architectural risk may be a temporary mix of versions. Describe the point at which a rollback changes character.

> **Rollback requires a backfill** once dual writes stop.

Link the recovery procedure if operators need it.
