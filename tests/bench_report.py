"""Summarize repeated, independently timed stages; no FPS extrapolation."""
import argparse
import json
import math
import statistics
from collections import defaultdict
from pathlib import Path

def parse(lines):
    groups = defaultdict(list)
    for line in lines:
        tokens = dict(x.split("=",1) for x in line.strip().split() if "=" in x)
        if not any(k in tokens for k in ("memory_bench","runtime_bench","scenario")):
            continue
        if "iteration" not in tokens or int(tokens["iteration"]) == 0 or tokens.get("warmup") == "1":
            continue
        label = " ".join(k+"="+tokens[k] for k in ("memory_bench","runtime_bench","scenario","pattern","resources","commands","inputs","selected","copy_mode") if k in tokens)
        for k,v in tokens.items():
            if k.endswith("_ms"):
                value=float(v)
                if math.isfinite(value) and value >= 0:
                    groups[(label,k)].append(value)
    return [{"case":case,"metric":metric,"samples":len(v),"median_ms":statistics.median(v),"min_ms":min(v),"max_ms":max(v)}
            for (case,metric),v in sorted(groups.items())]

if __name__=="__main__":
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument("logs",nargs="+",type=Path)
    p.add_argument("--output",type=Path,required=True)
    a=p.parse_args()
    rows=parse(line for path in a.logs for line in path.read_text(encoding="utf-8-sig",errors="replace").splitlines())
    if not rows: p.error("no benchmark samples")
    a.output.write_text(json.dumps(rows,indent=2),encoding="utf-8")
    print("| Case | Metric | Samples | Median ms | Min–max ms |")
    print("|---|---|---:|---:|---:|")
    for r in rows:
        print(f"| {r['case']} | {r['metric']} | {r['samples']} | {r['median_ms']:.4f} | {r['min_ms']:.4f}–{r['max_ms']:.4f} |")
