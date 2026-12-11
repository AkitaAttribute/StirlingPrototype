"""Compare complete process CPU counter windows for matched gameplay captures.

Pass already-trimmed, matched routes with the same hardware/settings/cache state.
The script rejects mixed modes and inadequate coverage; CPU ms/frame is weighted
by frames, not the arithmetic mean of one-second FPS samples.
"""
import argparse
import json
import math
import re
from pathlib import Path

def summarize(path, min_draws):
    rows = []
    with path.open(encoding="utf-8", errors="replace") as f:
        for line in f:
            if "stirling::cpu_budget" not in line or "process CPU budget" not in line:
                continue
            vals = dict(re.findall(r"\b(compact|frames|draws_per_frame|cpu_ms|wall_ms)=([^\s]+)", line))
            if not {"compact", "frames", "draws_per_frame", "cpu_ms", "wall_ms"} <= vals.keys():
                continue
            row = {k: float(vals[k]) for k in ("frames", "draws_per_frame", "cpu_ms", "wall_ms")}
            if not all(math.isfinite(value) for value in row.values()):
                raise ValueError(f"non-finite CPU window in {path}")
            if row["frames"] <= 0 or row["draws_per_frame"] < min_draws or row["wall_ms"] <= 0 or row["cpu_ms"] < 0:
                continue
            row["compact"] = vals["compact"]
            rows.append(row)
    if not rows:
        raise ValueError(f"no gameplay CPU windows in {path}")
    modes = {r["compact"] for r in rows}
    if len(modes) != 1:
        raise ValueError(f"mixed modes in {path}")
    frames = sum(r["frames"] for r in rows)
    cpu = sum(r["cpu_ms"] for r in rows)
    wall = sum(r["wall_ms"] for r in rows)
    return {"mode": modes.pop(), "samples": len(rows), "frames": frames, "cpu_ms_per_frame": cpu/frames,
            "mean_cpu_cores": cpu/wall, "fps": frames*1000/wall,
            "draws_per_frame": sum(r["draws_per_frame"]*r["frames"] for r in rows)/frames}

def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("legacy", type=Path)
    p.add_argument("compact", type=Path)
    p.add_argument("--min-draws", type=int, default=4000)
    p.add_argument("--min-samples", type=int, default=90)
    p.add_argument("--target", type=float, default=0.15)
    a = p.parse_args()
    before, after = (summarize(x, a.min_draws) for x in (a.legacy,a.compact))
    comparable = (before["mode"]=="false" and after["mode"]=="true"
                  and min(before["samples"],after["samples"])>=a.min_samples
                  and abs(after["draws_per_frame"]/before["draws_per_frame"]-1)<=.05)
    savings = (1-after["cpu_ms_per_frame"]/before["cpu_ms_per_frame"]) if before["cpu_ms_per_frame"] else None
    passed = comparable and savings is not None and savings>=a.target and after["fps"]>=before["fps"]*.95
    print(json.dumps({"legacy":before,"compact":after,"workload_checks_pass":comparable,
                      "cpu_reduction":savings,"target_reduction":a.target,"pass":passed},indent=2))
    return 0 if passed else 1
if __name__=="__main__":
    raise SystemExit(main())
