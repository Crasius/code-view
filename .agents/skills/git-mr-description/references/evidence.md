# How much do we know?

## A number with a boundary

A single observation can establish feasibility. Include the input, conditions and useful result. A comparison needs a comparable baseline.

> **1,200 invoices in 11 seconds** in one local export. The archive contained a PDF for every invoice. Delivery to customers was outside the measurement.

## When the average hides the cost

Choose the axis where the decision changes. Here the common case improves at the expense of the slowest requests.

| Search latency | Previous | Proposed |
|---|---:|---:|
| Median | 240 ms | **85 ms** |
| 99th percentile | 1.2 s | **1.8 s** |

> Same 10,000 recorded queries against a warm local index. Production load could change both results.

## A threshold worth seeing

When the question is whether a limit is crossed, make the limit visible. Label values directly. A small chart can work in plain text.

```text
Local archive size · GiB
                         ↓ 1 GiB cap
With packages  ████████████  1.2
Without        ██████        0.6
```

> CI previously spent 57–85 seconds packing a cache the runner discarded. The smaller archive fits locally. CI time saved is still unknown.

Keep measured values and forecasts visually distinct. A generated chart can show a distribution or a trend when the data supports it. Keep the units, conditions and takeaway legible without color or hover.

## Let a reader inspect the proof

An informative summary can carry the result while the expanded text explains the method. Keep the limitation visible if it changes the verdict.

> **Only the sampled paths are covered.** A new directory can bypass the deployment filter.

<details>
<summary>Path filter replay · 28 relevant paths included, 15 unrelated paths excluded</summary>

The replay used the last release's changed files. Each path ran through both the pipeline filter and the project classifier. All 43 decisions agreed.

</details>
