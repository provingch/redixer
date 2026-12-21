#!/usr/bin/env bash
# Runs several images interleaved, so they all see the same background noise.
#
#   benchmarks/compare.sh <output-dir> <rounds> <label>=<image>...
#
# The last image is the new one: it also runs the scenario with a scan limit,
# which older images do not support.
set -euo pipefail

cd "$(dirname "$0")/.."
OUT=${1:?usage: benchmarks/compare.sh <output-dir> <rounds> <label>=<image>...}
ROUNDS=${2:?missing <rounds>}
SIDES=("${@:3}")
[ ${#SIDES[@]} -ge 2 ] || { echo "at least two <label>=<image> are needed" >&2; exit 1; }
NEWEST=${SIDES[-1]}

run() {
  local side=$1 scenario=$2
  echo -n "${side%%=*} "
  BENCH_IMAGE=${side#*=} FIRST_ROUND=$round benchmarks/run.sh "$OUT/${side%%=*}" 1 "$scenario"
}

for round in $(seq 1 "$ROUNDS"); do
  for scenario in hot-cache cold-cache link-creation; do
    # Start with a different image every round: later runs find a warmer machine.
    for position in "${!SIDES[@]}"; do
      side=${SIDES[$(((position + round - 1) % ${#SIDES[@]}))]}
      # Next to its unlimited twin, and on alternating sides of it.
      if [ "$scenario" = hot-cache ] && [ "$side" = "$NEWEST" ] && ((round % 2)); then
        run "$side" hot-cache-limited
      fi
      run "$side" "$scenario"
      if [ "$scenario" = hot-cache ] && [ "$side" = "$NEWEST" ] && ! ((round % 2)); then
        run "$side" hot-cache-limited
      fi
    done
  done
done

for side in "${SIDES[@]::${#SIDES[@]}-1}"; do
  echo
  python3 benchmarks/compare.py "$OUT" "${side%%=*}" "${NEWEST%%=*}"
done
