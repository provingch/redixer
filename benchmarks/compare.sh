#!/usr/bin/env bash
# Runs two images in interleaved pairs, so both see the same background noise.
#
#   benchmarks/compare.sh <image-before> <image-after> <output-dir> [rounds] [scenario...]
set -euo pipefail

cd "$(dirname "$0")/.."
BEFORE=${1:?usage: benchmarks/compare.sh <image-before> <image-after> <output-dir> [rounds] [scenario...]}
AFTER=${2:?missing <image-after>}
OUT=${3:?missing <output-dir>}
ROUNDS=${4:-7}
SCENARIOS=("${@:5}")
[ ${#SCENARIOS[@]} -gt 0 ] || SCENARIOS=(hot-cache cold-cache link-creation)

run() {
  local side=$1 image=$2
  echo -n "$side "
  BENCH_IMAGE=$image FIRST_ROUND=$round benchmarks/run.sh "$OUT/$side" 1 "$scenario"
}

for round in $(seq 1 "$ROUNDS"); do
  for scenario in "${SCENARIOS[@]}"; do
    # Swap the order every round: the second run starts on a warmer machine.
    if ((round % 2)); then
      run before "$BEFORE"
      run after "$AFTER"
    else
      run after "$AFTER"
      run before "$BEFORE"
    fi
  done
done

python3 benchmarks/compare.py "$OUT"
