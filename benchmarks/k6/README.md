k6 benchmark: hot cache scenario for redixer
Description: Measure redirect latency when the Redis cache is warm (entries already cached).
This exercises the hot read path: Redis cache-aside lookup -> 302 redirect.
Targets: GET /:code for existing links that have been cached.

k6 run --vus 50 --duration 2m benchmarks/k6/redixer-hot-cache.js
- Requires: At least one link created beforehand (or the script creates one)
- Environment: REDIXER_DATABASE_URL, REDIXER_REDIS_URL, REDIXER_BIND_ADDR

k6 run --vus 50 --duration 2m benchmarks/k6/redixer-cold-cache.js
- Measures cold cache misses (fallback to PostgreSQL then cache fill)
- Targets: GET /:code after link creation, before cache warms

k6 run --vus 50 --duration 2m benchmarks/k6/redixer-link-creation.js
- Measures link creation latency (POST /api/links)
- Targets: Create links under concurrent load

k6 run --vus 50 --duration 2m benchmarks/k6/redixer-rate-limit.js
- Measures rate limiter behavior under load
- Targets: POST /api/links and GET /api/links from same client IP