#!/usr/bin/env bash
# Runs the k6 scenarios against a disposable local Compose stack.
#
#   benchmarks/run.sh <output-dir> [rounds] [scenario...]
#
# Every run starts from empty volumes, so runs do not influence each other.
# The target is fixed to the `api` service of the private Compose network.
set -euo pipefail

cd "$(dirname "$0")/.."
OUT=${1:?usage: benchmarks/run.sh <output-dir> [rounds] [scenario...]}
ROUNDS=${2:-3}
SCENARIOS=("${@:3}")
[ ${#SCENARIOS[@]} -gt 0 ] || SCENARIOS=(hot-cache cold-cache link-creation)
K6_IMAGE=${K6_IMAGE:-grafana/k6:2.4.0}
PROJECT=redixer-bench
mkdir -p "$OUT"

# Throwaway values; --env-file keeps a developer's .env out of the stack.
export POSTGRES_PASSWORD=bench PUBLIC_BASE_URL=http://api:8080
compose() {
  docker compose -p "$PROJECT" --env-file /dev/null \
    -f docker-compose.prod.yml -f benchmarks/docker-compose.bench.yml "$@"
}
cleanup() { compose down -v --remove-orphans >/dev/null 2>&1 || true; }
trap cleanup EXIT

export BENCH_IMAGE=${BENCH_IMAGE:-redixer:bench}
docker image inspect "$BENCH_IMAGE" >/dev/null # build it first; see README

# Percentage of all CPUs in use during three seconds.
host_busy() {
  python3 - <<'PY'
import time
def read():
    values = list(map(int, open("/proc/stat").readline().split()[1:9]))
    return sum(values), values[3] + values[4]
total, idle = read()
time.sleep(3)
total2, idle2 = read()
print(round(100 * (1 - (idle2 - idle) / (total2 - total)), 1))
PY
}

run() {
  local scenario=$1 round=$2 file="$OUT/$1-$2.json"
  cleanup
  compose up -d --wait --no-build >/dev/null 2>&1

  if [ "$scenario" != link-creation ]; then
    compose exec -T postgres psql -q -U redixer -d redixer -v ON_ERROR_STOP=1 <<'SQL'
INSERT INTO links (code, target_url, owner_id)
SELECT 'bench-' || n, 'https://example.com/landing/' || n,
       (SELECT id FROM users WHERE username = 'legacy')
FROM generate_series(1, 800000) n;
VACUUM ANALYZE links;
CHECKPOINT;
SQL
  fi

  if [ "$scenario" = hot-cache-limited ]; then
    # High enough never to be reached: the check itself is what is measured.
    compose exec -T postgres psql -q -U redixer -d redixer -v ON_ERROR_STOP=1 -c \
      "UPDATE links SET max_scans = 1000000000 WHERE code IN (SELECT 'bench-' || n FROM generate_series(1, 1000) n)"
  fi

  # Let startup and seeding settle, then record how busy the host already is.
  sleep 5
  local busy
  busy=$(host_busy)
  # One container CPU sample in the middle of each measured phase.
  (
    sample() { docker stats --no-stream --format '{{.Name}}={{.CPUPerc}}' | sort | paste -sd' '; }
    sleep 15; echo "steady $(sample)"
    sleep 21; echo "max $(sample)"
  ) >"$OUT/.cpu" &
  local sampler=$!

  docker run --rm --name "$PROJECT-k6" --network "${PROJECT}_default" \
    -v "$PWD/benchmarks/k6:/scripts:ro" ${STEADY_RATE:+-e STEADY_RATE=$STEADY_RATE} \
    "$K6_IMAGE" run --quiet --no-usage-report "/scripts/redixer-$scenario.js" >"$OUT/.k6" 2>"$OUT/.err" || {
    echo "k6 failed in $scenario, round $round:" >&2
    cat "$OUT/.err" >&2
    exit 1
  }
  wait "$sampler"

  local counters
  counters=$(compose exec -T api curl -fsS http://127.0.0.1:8080/metrics |
    grep -E '^redixer_(redirect_cache_(hits|misses|errors)|redirect_limit_reached|scan_limit_errors|click_publish_errors|links_created|rate_limit_(rejections|errors))_total ' || true)
  python3 - "$OUT" "$file" "$round" "$busy" "$counters" <<'PY'
import json, sys
out, path, round_, busy, counters = sys.argv[1:]
result = json.loads(open(f"{out}/.k6").read().strip().splitlines()[-1])
result["round"] = int(round_)
result["host_cpu_busy_before_pct"] = float(busy)
result["cpu_sample"] = dict(line.strip().split(" ", 1) for line in open(f"{out}/.cpu"))
result["service_counters"] = {k: int(float(v)) for k, v in (l.split() for l in counters.splitlines())}
json.dump(result, open(path, "w"), indent=2)
open(path, "a").write("\n")
PY
  rm -f "$OUT/.k6" "$OUT/.cpu" "$OUT/.err"
  python3 -c "import json,sys; r=json.load(open(sys.argv[1])); print(r['scenario'], r['round'], 'cpu%', r['host_cpu_busy_before_pct'], *(f\"| {p} rps={r[p]['rps']} p50={r[p]['p50_ms']} p95={r[p]['p95_ms']} p99={r[p]['p99_ms']} err={r[p]['error_rate']} drop={r[p]['dropped_iterations']}\" for p in ('steady','max')))" "$file"
}

# Interleaved, so heat or background noise does not hit a single scenario.
for round in $(seq "${FIRST_ROUND:-1}" $((${FIRST_ROUND:-1} + ROUNDS - 1))); do
  for scenario in "${SCENARIOS[@]}"; do run "$scenario" "$round"; done
done
