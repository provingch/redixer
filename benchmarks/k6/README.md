# k6 benchmarks

Three scenarios run against a disposable local Compose stack:

| Script | Measures |
| --- | --- |
| `redixer-hot-cache.js` | `GET /{code}` served from Redis (1,000 links, all cached). |
| `redixer-cold-cache.js` | `GET /{code}` that misses Redis, reads PostgreSQL and fills the cache. No link is requested twice. |
| `redixer-link-creation.js` | Authenticated `POST /api/links` with a generated code. |

Each run has a discarded warm-up, a `steady` phase at a fixed request rate and a
`max` phase with 50 clients and no pauses. Use `steady` to compare latency
between versions, and `max` to compare throughput.

```bash
docker build -t redixer:bench .
benchmarks/run.sh benchmarks/results/<name> 3
```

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

## Not working yet

`redixer-benchmarks.js`, `redixer-click-publish.js` and `redixer-rate-limit.js`
do not load in k6: they start with text outside a comment. They also lack
authentication, which was added later.

Results: [2026-12-21 baseline](../results/2026-12-21-baseline/README.md).
