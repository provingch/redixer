# Editable links, before and after, 2026-12-21

Seven interleaved rounds of `43d6078` (before B2) against `01ebdd9` (editable
links), run with `benchmarks/compare.sh`. **No regression** by the agreed rule: a
median more than 10% worse, with at least 6 of 7 rounds worse, in `steady` p50 or
`max` throughput.

"After" also includes everything merged in between: the 404/410 pages, the
tolerant migrator and the cross-origin check. The rule reads "worse" in each round
as any loss, however small, which makes it easier to flag a regression.

| Scenario | Metric | Before | After | Median difference | Range | Rounds worse | Regression |
| --- | --- | --- | --- | --- | --- | --- | --- |
| hot-cache | `steady` p50_ms | 0.33 | 0.33 | +0.8% | -8.3% to +15.2% | 5 of 7 | no |
| hot-cache | `steady` p95_ms | 0.60 | 0.61 | -3.7% | -35.1% to +25.4% | 1 of 7 | — |
| hot-cache | `steady` p99_ms | 0.99 | 0.99 | -1.5% | -62.4% to +25.9% | 2 of 7 | — |
| hot-cache | `max` rps | 19,723 | 19,514 | -2.7% | -3.7% to +13.4% | 5 of 7 | no |
| cold-cache | `steady` p50_ms | 0.60 | 0.60 | +4.2% | -9.2% to +45.7% | 6 of 7 | no |
| cold-cache | `steady` p95_ms | 1.39 | 1.26 | +2.7% | -45.8% to +386.2% | 4 of 7 | — |
| cold-cache | `steady` p99_ms | 3.19 | 2.93 | -5.7% | -44.6% to +375.0% | 3 of 7 | — |
| cold-cache | `max` rps | 8,526 | 8,486 | -5.0% | -38.5% to +9.6% | 6 of 7 | no |
| link-creation | `steady` p50_ms | 0.99 | 1.02 | +3.1% | -49.1% to +3.8% | 6 of 7 | no |
| link-creation | `steady` p95_ms | 1.89 | 1.57 | +1.6% | -50.5% to +5.0% | 4 of 7 | — |
| link-creation | `steady` p99_ms | 3.53 | 2.20 | -2.4% | -78.0% to +3.3% | 2 of 7 | — |
| link-creation | `max` rps | 3,835 | 3,666 | -5.4% | -24.7% to +13.3% | 4 of 7 | no |

Failed or dropped requests: 0

Before and after are medians of each side; the difference is the median of the
per-round differences, so the two do not have to match.

## A small cost is likely

In rounds 6 and 7 the host was almost idle (under 2% CPU) and the results barely
moved between them:

| Scenario | `steady` p50, rounds 6 and 7 | `max` throughput, rounds 6 and 7 |
| --- | --- | --- |
| hot-cache | +0.4%, +0.8% | -2.8%, -3.7% |
| cold-cache | +3.7%, +4.5% | -5.0%, -5.4% |
| link-creation | +3.8%, +3.7% | -5.4%, -5.4% |

That is about 0.02 ms per cold redirect and 0.03 ms per creation. The cause was
not isolated. Likely ones are the script that writes the cache on a miss, and the
extra columns and the origin check on creation.

## Noise

Rounds 1 to 5 ran while the machine was in use by another account: between 1% and
57% of the CPU was busy before each run. The widest differences come from there,
such as +45.7% in the first cold cache round. No round was discarded.

## Limitations

- Same machine, settings and limitations as the
  [baseline](../2026-12-21-baseline/README.md). k6 shares the machine with the
  service.
- `PATCH` itself was not measured.
- Links with a scan limit do not exist yet; that scenario comes with them.
