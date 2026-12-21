# Baseline, 2026-12-21

Local baseline taken before phase B2. Values are the **median** of five runs,
with the lowest and highest run in parentheses. Raw data is in the JSON files;
`benchmarks/summary.py` prints these tables.

These numbers describe one laptop. They are meant for comparing versions, not
for sizing production.

## Results

### `steady`

| Scenario | Runs | RPS | p50 ms | p95 ms | p99 ms | Errors | Dropped |
| --- | --- | --- | --- | --- | --- | --- | --- |
| hot-cache | 5 | **1,500** (1,500–1,500) | **0.28** (0.26–0.30) | **0.55** (0.43–0.74) | **1.29** (0.67–2.05) | 0.00% of 150,005 | 0 |
| cold-cache | 5 | **1,500** (1,500–1,500) | **0.50** (0.46–0.53) | **1.00** (0.86–1.59) | **2.31** (1.56–5.30) | 0.00% of 150,003 | 0 |
| link-creation | 5 | **500** (500–500) | **0.96** (0.95–1.14) | **1.59** (1.48–2.18) | **2.13** (1.92–4.67) | 0.00% of 50,005 | 0 |

### `max`

| Scenario | Runs | RPS | p50 ms | p95 ms | p99 ms | Errors | Dropped |
| --- | --- | --- | --- | --- | --- | --- | --- |
| hot-cache | 5 | **23,581** (22,066–25,990) | **1.90** (1.75–1.96) | **3.49** (3.05–4.14) | **5.10** (4.56–6.13) | 0.00% of 2,375,718 | 0 |
| cold-cache | 5 | **9,604** (9,259–10,458) | **4.68** (4.38–4.79) | **8.79** (7.54–9.34) | **12.47** (10.37–12.62) | 0.00% of 970,253 | 0 |
| link-creation | 5 | **3,858** (3,593–4,345) | **11.73** (10.92–13.18) | **19.92** (14.66–21.75) | **26.39** (17.28–29.39) | 0.00% of 394,279 | 0 |

`steady` sends a fixed rate (1,500 redirects or 500 creations per second).
`max` uses 50 clients without pauses, so its latency includes queueing.

The service counters confirm the scenarios: after warming the 1,000 links, every
hot cache redirect was a hit, and every cold cache redirect was a miss.

## Noise

- In `steady`, p50 is the most repeatable value: it moves up to 20% between runs.
  p99 moves up to 3.4 times, so a p99 change of that size proves nothing.
- In `max`, throughput moves 12% to 19% between runs.
- Before each run the host was already using 4% to 12% of its CPU.
- A change smaller than these ranges cannot be told apart from noise. To compare
  versions, run both images interleaved in the same session instead of comparing
  new runs against this file.

## Clicks are lost at full load

One separate hot cache run compared published and counted clicks. The API
published 651,936 events and the worker counted 431,709: **34% were lost**. The
API publishes faster than the worker reads, and the stream is trimmed to about
100,000 events (`REDIXER_CLICK_STREAM_MAX_LEN`), which drops unread ones.

Redirects are not affected, and this trade-off is documented in the click
publisher. It was one run at about 24,000 redirects per second; the rate at which
losses start was not measured.

## Environment

| | |
| --- | --- |
| Code | `43d6078` (`main`); the branch only adds benchmark files |
| CPU | Intel Core i3-1215U, 2 performance and 4 efficiency cores, 8 threads |
| Memory | 7.6 GB, about 3.3 GB available; 4 GB of swap in use |
| Disk | NVMe, WD PC SN740 |
| System | Linux 7.3.8-1-cachyos, AC power, governor `powersave`, preference `performance` |
| Docker | 29.10.2, Compose 5.8.1 |
| Rust | 1.100.1, `cargo build --release --locked` in the `Dockerfile` |
| PostgreSQL | 17.12, `postgres:17-alpine` (`sha256:84962f84a57f…`) |
| Redis | 7.4.12, `redis:7-alpine` (`sha256:7f7d30b7fdd0…`) |
| k6 | 2.4.0, `grafana/k6:2.4.0` (`sha256:d41bb79cd8de…`) |

Background load: a desktop session with a browser belonging to another user of
the machine stayed open. The largest consumers before the test were the browser
(about 12% of one core), the desktop shell (12%) and the compositor (7%).

## How it was run

```bash
docker build -t redixer:bench .
benchmarks/run.sh benchmarks/results/2026-12-21-baseline 5
```

For every run the script starts the release image with empty volumes:

```bash
POSTGRES_PASSWORD=<throwaway> PUBLIC_BASE_URL=http://api:8080 \
docker compose -p redixer-bench --env-file /dev/null \
  -f docker-compose.prod.yml -f benchmarks/docker-compose.bench.yml \
  up -d --wait --no-build
```

| Variable | Value | |
| --- | --- | --- |
| `REDIXER_DATABASE_MAX_CONNECTIONS` | `10` | production value |
| `REDIXER_CACHE_TTL_SECONDS` | `3600` | production value |
| `REDIXER_CLICK_STREAM_MAX_LEN` | `100000` | production value |
| `RUST_LOG` | `info,redixer_api=debug` | production value; logs every request |
| `REDIXER_RATE_LIMIT_CAPACITY` | `100000000` | **test only**; production uses `30` |
| `REDIXER_RATE_LIMIT_REFILL_PER_SECOND` | `1000000` | **test only**; production uses `0.5` |

The limiter only covers `/api/*`. It still runs during link creation, so its
Redis round trip is included, but it never rejects.

Each run has 5 s of discarded warm-up, 20 s of `steady` and 20 s of `max`.
Scenarios are interleaved across rounds.

## Limitations

- **k6, the API, the worker, PostgreSQL and Redis share one machine.** In the hot
  cache `max` phase k6 used more CPU than the API, so that figure is a floor for
  the service, not its ceiling.
- There is no TLS, reverse proxy or real network.
- "Cold" means missing in Redis. PostgreSQL already had the rows in memory.
- The hot scenario spreads evenly over 1,000 links; real traffic is uneven.
- 20-second phases do not show slow effects such as memory growth.
- A first attempt was discarded entirely: in its third round the cold cache
  scenario ran out of unvisited links and aborted. The script was fixed, and the
  rounds were raised from three to five because hot cache throughput had varied
  48%.
