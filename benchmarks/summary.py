#!/usr/bin/env python3
"""Prints the median and range of every scenario in a results directory."""
import json
import pathlib
import statistics
import sys

runs = {}
for path in sorted(pathlib.Path(sys.argv[1]).glob("*.json")):
    run = json.loads(path.read_text())
    runs.setdefault(run["scenario"], []).append(run)

for phase in ("steady", "max"):
    print(f"\n### `{phase}`\n")
    print("| Scenario | Runs | RPS | p50 ms | p95 ms | p99 ms | Errors | Dropped |")
    print("| --- | --- | --- | --- | --- | --- | --- | --- |")
    for scenario in ("hot-cache", "cold-cache", "link-creation"):
        cells = []
        for key, digits in (("rps", 0), ("p50_ms", 2), ("p95_ms", 2), ("p99_ms", 2)):
            values = [run[phase][key] for run in runs[scenario]]
            middle, low, high = statistics.median(values), min(values), max(values)
            cells.append(f"**{middle:,.{digits}f}** ({low:,.{digits}f}–{high:,.{digits}f})")
        errors = sum(run[phase]["error_rate"] * run[phase]["requests"] for run in runs[scenario])
        requests = sum(run[phase]["requests"] for run in runs[scenario])
        dropped = sum(run[phase]["dropped_iterations"] for run in runs[scenario])
        print(f"| {scenario} | {len(runs[scenario])} | {' | '.join(cells)} | {errors / requests:.2%} of {requests:,} | {dropped} |")
