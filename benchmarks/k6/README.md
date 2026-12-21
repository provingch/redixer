# k6 benchmarks

Four scenarios run against a disposable local Compose stack:

| Script | Measures |
| --- | --- |
| `redixer-hot-cache.js` | `GET /{code}` served from Redis (1,000 links, all cached). |
| `redixer-hot-cache-limited.js` | The same, on links with a scan limit that is never reached. |
| `redixer-cold-cache.js` | `GET /{code}` that misses Redis, reads PostgreSQL and fills the cache. No link is requested twice. |
| `redixer-link-creation.js` | Authenticated `POST /api/links` with a generated code. |

Each run has a discarded warm-up, a `steady` phase at a fixed request rate and a
`max` phase with 50 clients and no pauses. Use `steady` to compare latency
between versions, and `max` to compare throughput.

```bash
docker build -t redixer:bench .
benchmarks/run.sh benchmarks/results/<name> 3
```

To compare versions, build an image of each and run them together, oldest first:

```bash
benchmarks/compare.sh benchmarks/results/<name> 7 before=<image> after=<image>
```

Every round runs the images back to back and changes which one goes first. The
last image also runs the scenario with a scan limit. `compare.py` prints the median of the per-round differences. A **regression** is
a median more than 10% worse, with at least 6 of 7 rounds worse, in `steady` p50
or in `max` throughput.

`run.sh` recreates the stack with empty volumes before every run and removes it
at the end. The scripts only target the `api` service of that private network:
**never point them at the public demo or at production.** Redirects are not
followed, so the destination sites receive no traffic.

## Configuration

The stack is `docker-compose.prod.yml` plus `benchmarks/docker-compose.bench.yml`,
which publishes no ports and raises the rate limit. Every k6 request comes from
one address, so with the normal limit (30 requests, then one every two seconds)
link creation would only measure `429` responses. The limiter still runs and its
Redis round trip is still part of the result. Redirects are never rate limited.

## Before quoting a number

- **Analytics events are lost at full load.** In one hot cache run at about
  24,000 redirects per second, 34% of the clicks (220,227 of 651,936) were never
  counted: the stream is trimmed before the worker reads them. Redirects are not
  affected. The rate at which losses start has not been measured.
- **k6 and the service share one machine** and compete for CPU, so the results
  compare versions; they do not size production.

## Removed scripts

`redixer-benchmarks.js`, `redixer-click-publish.js` and `redixer-rate-limit.js`
never loaded in k6 and were removed; they remain in the Git history. The first
two repeated the scenarios above. The rate limiter is covered by the integration
tests in `crates/api/tests/links.rs`.

Results: [2026-12-21 baseline](../results/2026-12-21-baseline/README.md).
Comparisons: [editable links](../results/2026-12-21-b2-editable-links/README.md),
[scan limit](../results/2026-12-21-b2-scan-limit/README.md).
