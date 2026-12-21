# Scan limit, 2026-12-21

Seven interleaved rounds of three images, run with `benchmarks/compare.sh`:
`43d6078` (before B2), `01ebdd9` (editable links) and `scan-limit` (`5b0ff97`).
70 runs, no failed or dropped requests.

The rule for a regression is a median more than 10% worse, with at least 6 of 7
rounds worse, in `steady` p50 or `max` throughput.

- **Links without a limit: no regression**, neither against the previous pull
  request nor accumulated since before B2.
- **Links with a limit are slower than links without one**, and that difference
  does cross the threshold.

## Accumulated since before B2

| Scenario | Metric | Before | After | Median difference | Range | Rounds worse | Regression |
| --- | --- | --- | --- | --- | --- | --- | --- |
| hot-cache | `steady` p50_ms | 0.27 | 0.30 | +7.6% | -4.9% to +22.5% | 4 of 7 | no |
| hot-cache | `steady` p95_ms | 0.50 | 0.55 | +6.8% | -12.3% to +45.9% | 4 of 7 | — |
| hot-cache | `steady` p99_ms | 0.85 | 0.95 | +34.8% | -50.7% to +77.3% | 5 of 7 | — |
| hot-cache | `max` rps | 22,804 | 22,445 | -3.8% | -10.4% to +25.4% | 4 of 7 | no |
| cold-cache | `steady` p50_ms | 0.55 | 0.56 | +3.6% | -34.0% to +18.2% | 5 of 7 | no |
| cold-cache | `steady` p95_ms | 1.32 | 1.33 | +14.4% | -73.6% to +65.2% | 4 of 7 | — |
| cold-cache | `steady` p99_ms | 2.84 | 2.68 | +25.1% | -80.2% to +82.7% | 4 of 7 | — |
| cold-cache | `max` rps | 9,466 | 9,024 | -6.5% | -16.9% to +26.4% | 5 of 7 | no |
| link-creation | `steady` p50_ms | 0.98 | 0.96 | +5.6% | -6.0% to +21.1% | 5 of 7 | no |
| link-creation | `steady` p95_ms | 1.58 | 1.53 | +2.4% | -20.4% to +29.5% | 4 of 7 | — |
| link-creation | `steady` p99_ms | 3.23 | 2.04 | +8.8% | -54.2% to +47.6% | 4 of 7 | — |
| link-creation | `max` rps | 4,054 | 3,969 | -5.2% | -10.5% to +20.6% | 6 of 7 | no |

## Against the previous pull request

| Scenario | Metric | Before | After | Median difference | Range | Rounds worse | Regression |
| --- | --- | --- | --- | --- | --- | --- | --- |
| hot-cache | `steady` p50_ms | 0.29 | 0.30 | +0.8% | -11.5% to +12.9% | 5 of 7 | no |
| hot-cache | `steady` p95_ms | 0.57 | 0.55 | -4.4% | -30.1% to +34.7% | 2 of 7 | — |
| hot-cache | `steady` p99_ms | 0.98 | 0.95 | -4.7% | -52.4% to +144.2% | 2 of 7 | — |
| hot-cache | `max` rps | 23,338 | 22,445 | +1.5% | -9.3% to +11.4% | 2 of 7 | no |
| cold-cache | `steady` p50_ms | 0.51 | 0.56 | +5.1% | -8.0% to +21.5% | 5 of 7 | no |
| cold-cache | `steady` p95_ms | 0.89 | 1.33 | +17.0% | -17.7% to +164.2% | 5 of 7 | — |
| cold-cache | `steady` p99_ms | 1.58 | 2.68 | +6.0% | -20.4% to +264.3% | 4 of 7 | — |
| cold-cache | `max` rps | 9,677 | 9,024 | -7.8% | -16.8% to +8.2% | 5 of 7 | no |
| link-creation | `steady` p50_ms | 1.06 | 0.96 | -4.7% | -14.0% to +3.6% | 2 of 7 | no |
| link-creation | `steady` p95_ms | 1.86 | 1.53 | -16.0% | -21.5% to +13.8% | 2 of 7 | — |
| link-creation | `steady` p99_ms | 3.29 | 2.04 | -19.5% | -70.8% to +28.6% | 2 of 7 | — |
| link-creation | `max` rps | 3,736 | 3,969 | +4.0% | -13.6% to +22.5% | 1 of 7 | no |

## Links with a limit against links without one, same image

| Scenario | Metric | Before | After | Median difference | Range | Rounds worse | Regression |
| --- | --- | --- | --- | --- | --- | --- | --- |
| scan limit, same image | `steady` p50_ms | 0.30 | 0.33 | +21.5% | +7.9% to +36.7% | 7 of 7 | **yes** |
| scan limit, same image | `steady` p95_ms | 0.55 | 0.56 | +22.7% | -12.4% to +37.8% | 6 of 7 | — |
| scan limit, same image | `steady` p99_ms | 0.95 | 0.96 | +3.8% | -27.7% to +73.2% | 4 of 7 | — |
| scan limit, same image | `max` rps | 22,445 | 18,573 | -18.4% | -28.5% to -15.3% | 7 of 7 | **yes** |

Every scan of a limited link makes one more call to Redis before the redirect. The
median goes from 0.30 to 0.33 ms, and the slowdown appears in all seven rounds.

## Reading the numbers

- Before and after are medians of each side; the difference is the median of the
  per-round differences, so the two do not have to match.
- Single rounds vary a lot, so differences of a few percent are not conclusive.
  Accumulated creation throughput was worse in 6 of 7 rounds, but by 5.2%.
- The host was in use by other processes: between 2.1% and 37.4% of the CPU was
  busy before each run, 5.8% in the median. No round was discarded.
- The table printed when the runs finished mixed the limited runs into
  `hot-cache`. `compare.py` was fixed and these tables come from the same data.
- The limit was set too high to be reached, so rejected scans were not measured.
- Same machine and limitations as the [baseline](../2026-12-21-baseline/README.md).
