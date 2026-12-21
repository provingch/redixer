#!/usr/bin/env python3
"""Prints the paired comparison written by compare.sh."""
import json
import pathlib
import statistics
import sys

root = pathlib.Path(sys.argv[1])
# Metric, whether higher is better, and whether it can flag a regression.
METRICS = [
    ("steady", "p50_ms", False, True),
    ("steady", "p95_ms", False, False),
    ("steady", "p99_ms", False, False),
    ("max", "rps", True, True),
]


def load(side, scenario):
    runs = [json.loads(p.read_text()) for p in (root / side).glob(f"{scenario}-*.json")]
    return {run["round"]: run for run in runs}


print("| Scenario | Metric | Before | After | Median difference | Range | Rounds worse | Regression |")
print("| --- | --- | --- | --- | --- | --- | --- | --- |")
errors = 0
for scenario in ("hot-cache", "cold-cache", "link-creation"):
    before, after = load("before", scenario), load("after", scenario)
    rounds = sorted(before.keys() & after.keys())
    for run in [*before.values(), *after.values()]:
        errors += sum(run[p]["error_rate"] * run[p]["requests"] for p in ("steady", "max"))
        errors += sum(run[p]["dropped_iterations"] for p in ("steady", "max"))
    if not rounds:
        continue
    for phase, key, higher_is_better, decides in METRICS:
        old = [before[r][phase][key] for r in rounds]
        new = [after[r][phase][key] for r in rounds]
        differences = [100 * (b - a) / a for a, b in zip(old, new)]
        middle = statistics.median(differences)
        worse = [d < 0 if higher_is_better else d > 0 for d in differences]
        loss = -middle if higher_is_better else middle
        # 6 of 7, scaled to the number of rounds.
        regression = loss > 10 and sum(worse) * 7 >= 6 * len(rounds)
        verdict = ("**yes**" if regression else "no") if decides else "—"
        digits = 0 if key == "rps" else 2
        print(
            f"| {scenario} | `{phase}` {key} | {statistics.median(old):,.{digits}f} | "
            f"{statistics.median(new):,.{digits}f} | {middle:+.1f}% | "
            f"{min(differences):+.1f}% to {max(differences):+.1f}% | "
            f"{sum(worse)} of {len(rounds)} | {verdict} |"
        )
print(f"\nFailed or dropped requests: {errors:.0f}")
