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
    tail = None
    with path.open(encoding="utf-8", errors="replace") as f:
        for line in f:
            if "stirling::performance" in line and "rendered frame tail" in line:
                match = re.search(r"p99_ms=([^\s]+) low_1pct_fps=([^\s]+)", line)
                intervals = re.search(r"intervals_ms=(\[[^\]]*\])", line)
                raw = json.loads(intervals[1]) if intervals else []
                tail = (line.split()[0], float(match[1]), float(match[2]), raw) if match else None
            if "stirling::cpu_budget" not in line or "process CPU budget" not in line:
                continue
            # The tail and CPU sample share the same report window; require
            # nearby timestamps rather than carrying a stale tail forward.
            sample_tail, tail = tail, None
            vals = dict(re.findall(r"\b(compact|frames|draws_per_frame|cpu_ms|wall_ms)=([^\s]+)", line))
            if not {"compact", "frames", "draws_per_frame", "cpu_ms", "wall_ms"} <= vals.keys():
                continue
            row = {k: float(vals[k]) for k in ("frames", "draws_per_frame", "cpu_ms", "wall_ms")}
            if not all(math.isfinite(value) for value in row.values()):
                raise ValueError(f"non-finite CPU window in {path}")
            if row["frames"] <= 0 or row["draws_per_frame"] < min_draws or row["wall_ms"] <= 0 or row["cpu_ms"] < 0:
                continue
            row["compact"] = vals["compact"]
            if sample_tail is not None:
                from datetime import datetime
                t, p99, low, raw = sample_tail
                delta = (datetime.fromisoformat(line.split()[0].replace("Z","+00:00")) -
                         datetime.fromisoformat(t.replace("Z","+00:00"))).total_seconds()
                if 0 <= delta <= .25 and all(math.isfinite(x) and x > 0 for x in (p99,low)):
                    row.update(p99_ms=p99, low_1pct_fps=low)
                    if len(raw) == row["frames"] and all(isinstance(x,(int,float)) and math.isfinite(x) and x > 0 for x in raw):
                        row["intervals_ms"] = raw
            rows.append(row)
    if not rows:
        raise ValueError(f"no gameplay CPU windows in {path}")
    modes = {r["compact"] for r in rows}
    if len(modes) != 1:
        raise ValueError(f"mixed modes in {path}")
    frames = sum(r["frames"] for r in rows)
    cpu = sum(r["cpu_ms"] for r in rows)
    wall = sum(r["wall_ms"] for r in rows)
    tails = [r for r in rows if "p99_ms" in r]
    # Conservative window-tail comparison; these are not a pooled frame histogram.
    def quantile(key, fraction):
        values = sorted(r[key] for r in tails)
        return values[max(0, math.ceil(len(values)*fraction)-1)] if values else None
    pooled = sorted(x for r in rows for x in r.get("intervals_ms", []))
    exact = len(pooled) == frames and len(pooled) >= 100
    n = math.ceil(len(pooled) / 100)
    return {"tail_samples": len(tails), "tail_method": "pooled" if exact else "window",
            "tail_frames": len(pooled),
            "p99_ms": pooled[math.ceil(.99 * len(pooled)) - 1] if exact else quantile("p99_ms", .90),
            "low_1pct_fps": 1000 * n / sum(pooled[-n:]) if exact else quantile("low_1pct_fps", .10),
            "mode": modes.pop(), "samples": len(rows), "frames": frames, "cpu_ms_per_frame": cpu/frames,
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
