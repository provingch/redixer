#!/usr/bin/env python3
"""Prints a paired comparison of two images measured by compare.sh.

compare.py <output-dir> [<label-before> <label-after>]
"""
import json
import pathlib
import statistics
import sys

root = pathlib.Path(sys.argv[1])
old_label, new_label = sys.argv[2:4] if len(sys.argv) > 2 else ("before", "after")
# Metric, whether higher is better, and whether it can flag a regression.
METRICS = [
    ("steady", "p50_ms", False, True),
    ("steady", "p95_ms", False, False),
    ("steady", "p99_ms", False, False),
    ("max", "rps", True, True),
]


def load(side, scenario):
    runs = [json.loads(p.read_text()) for p in (root / side).glob(f"{scenario}-*.json")]
    # The pattern for "hot-cache" also matches the files of "hot-cache-limited".
    return {run["round"]: run for run in runs if run["scenario"] == scenario}


# Each row compares a scenario of the old image with one of the new image. The
# last one stays inside the new image: links with a scan limit against without.
PAIRS = [
    ("hot-cache", (old_label, "hot-cache"), (new_label, "hot-cache")),
    ("cold-cache", (old_label, "cold-cache"), (new_label, "cold-cache")),
    ("link-creation", (old_label, "link-creation"), (new_label, "link-creation")),
    ("scan limit, same image", (new_label, "hot-cache"), (new_label, "hot-cache-limited")),
]

print(f"`{old_label}` against `{new_label}`:\n")
print("| Scenario | Metric | Before | After | Median difference | Range | Rounds worse | Regression |")
print("| --- | --- | --- | --- | --- | --- | --- | --- |")
errors = 0
for scenario, old_side, new_side in PAIRS:
    before, after = load(*old_side), load(*new_side)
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
