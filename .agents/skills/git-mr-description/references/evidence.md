# How much do we know?

## A number with a boundary

A single observation can establish feasibility. Include the input, conditions and useful result. A comparison needs a comparable baseline.

> **1,200 PDFs in 11 s** · local export, delivery excluded.

When several fixes move one outcome, report the combined effect. Per-fix timings belong with the measurement. Two related numbers can fit on one line.

> **Timeouts 18 → 2** · batch **42 → 35 s** · 500 requests, 8 workers

## When the average hides the cost

Choose the axis where the decision changes. Here the common case improves at the expense of the slowest requests.

| Search latency | Previous | Proposed |
|---|---:|---:|
| Median | 240 ms | **85 ms** |
| 99th percentile | 1.2 s | **1.8 s** |

> Same 10,000 queries, warm local index.

## A threshold worth seeing

When the question is whether a limit is crossed, make the limit visible. Label values directly. A small chart can work in plain text.

```text
Local archive size · GiB
                         ↓ 1 GiB cap
With packages  ████████████  1.2
Without        ██████        0.6
```

> CI time saved remains unmeasured.

Keep measured values and forecasts visually distinct. A generated chart can show a distribution or a trend when the data supports it. Keep the units, conditions and takeaway legible without color or hover.

## Let a reader inspect the proof

Use a disclosure only when the method matters and there is no better place to link. Keep a material limitation visible.

> **New directories can bypass the deployment filter.**

<details>
<summary>Replay · 28 paths included, 15 excluded</summary>

The filter and classifier agreed on every file changed in the last release.

</details>
