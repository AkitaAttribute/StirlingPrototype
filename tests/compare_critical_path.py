"""Matched gameplay gate: CPU savings alone must not count as a speedup.
Use trimmed logs of the same route, settings, hardware, and cache state.
CPU is measured for the game process, not total system utilization.
"""
import argparse
import json
import math
from pathlib import Path
from compare_cpu import summarize


def tail_improves(before, after, key, factor, higher):
    a, b = before.get(key), after.get(key)
    if not all(isinstance(x,(int,float)) and math.isfinite(x) and x>0 for x in (a,b)):
        return False
    return b >= a*factor if higher else b <= a*factor


def compare(before, after, logical_cpus, min_samples=90, min_gain=.10, allow_window_tails=False):
    for row in (before, after):
        for key in ("samples", "fps", "mean_cpu_cores", "draws_per_frame"):
            if not math.isfinite(row[key]) or row[key] <= 0:
                raise ValueError(f"invalid {key}")
    if logical_cpus <= 0 or min_samples <= 0 or not math.isfinite(min_gain) or min_gain <= 0:
        raise ValueError("invalid gate configuration")
    fps_gain = after["fps"] / before["fps"] - 1
    cpu_percent = after["mean_cpu_cores"] / logical_cpus * 100
    checks = {
        "matched_transfer_mode": before["mode"] == after["mode"],
        "coverage": min(before["samples"], after["samples"]) >= min_samples,
        "draw_workload": abs(after["draws_per_frame"] / before["draws_per_frame"] - 1) <= .05,
        "fps_gain": fps_gain >= min_gain,
        "exact_tail_measurement": (before.get("tail_method") == after.get("tail_method") == "pooled"
                                   or (allow_window_tails and before.get("tail_method") == after.get("tail_method") == "window")),
        "tail_coverage": all(row.get("tail_samples",0) >= max(min_samples,math.ceil(.95*row["samples"])) for row in (before,after)),
        "p99_improvement": tail_improves(before,after,"p99_ms",1-min_gain,False),
        "low_1pct_improvement": tail_improves(before,after,"low_1pct_fps",1+min_gain,True),
        "process_cpu_budget": cpu_percent <= 90,
    }
    return {"baseline": before, "candidate": after, "fps_gain": fps_gain,
            "candidate_process_cpu_percent": cpu_percent, "target_fps_gain": min_gain,
            "checks": checks, "pass": all(checks.values())}


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("baseline", type=Path)
    p.add_argument("candidate", type=Path)
    p.add_argument("--logical-cpus", type=int, required=True)
    p.add_argument("--min-draws", type=int, default=4000)
    p.add_argument("--min-samples", type=int, default=90)
    p.add_argument("--min-gain", type=float, default=.10)
    p.add_argument("--allow-window-tails", action="store_true", help="Legacy logs only; compare window tail proxies, not exact pooled percentiles.")
    a = p.parse_args()
    report = compare(summarize(a.baseline, a.min_draws), summarize(a.candidate, a.min_draws),
                     a.logical_cpus, a.min_samples, a.min_gain, a.allow_window_tails)
    print(json.dumps(report, indent=2, allow_nan=False))
    return 0 if report["pass"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
