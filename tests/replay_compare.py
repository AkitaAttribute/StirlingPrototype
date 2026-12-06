"""Run two diagnostic builds against the same locally captured frame; never upload captures."""
import argparse
import json
import math
import re
import statistics
import subprocess
from pathlib import Path

def metrics(text):
    row = re.search(r"(?m)^\s*loops, ms: ([\d. ]+)\s*$", text)
    if not row:
        raise ValueError("missing replay timing")
    times = [float(v) for v in row[1].split()]
    if len(times) < 3 or not all(math.isfinite(v) and v > 0 for v in times):
        raise ValueError("need at least three valid replay loops")
    exact = "picture: the same bytes as presented" in text
    m = re.search(r"picture: differs from the presented one, PSNR ([\d.]+) dB", text)
    quality = 100.0 if exact else float(m[1]) if m else None
    return {"loops_ms": times, "median_warm_ms": statistics.median(times[1:]),
            "exact_picture": exact, "psnr_db": quality,
            "notes": [line.strip() for line in text.splitlines() if line.strip().startswith("note:")]}

def verdict(before, after, min_psnr=35.0, regression=1.05):
    reasons = []
    if before["psnr_db"] is None or after["psnr_db"] is None:
        reasons.append("missing picture comparison")
    elif before["psnr_db"] < min_psnr:
        reasons.append("baseline capture does not meet image threshold")
    elif after["psnr_db"] < min_psnr or after["psnr_db"] + 1 < before["psnr_db"]:
        reasons.append("picture fidelity regressed")
    if after["median_warm_ms"] > before["median_warm_ms"] * regression:
        reasons.append("GPU replay time regressed")
    # Any recorder note must be reviewed manually before using a result as a gate.
    return {"status": "FAIL" if reasons else "REVIEW", "reasons": reasons,
            "notes_require_review": True}

def run(exe, capture, output, label, shader_dir=None):
    command = [str(exe.resolve()), "replay", str(capture.resolve()), "--loops", "6",
               "--timing", "lists", "--image", str((output/(label+".png")).resolve())]
    if shader_dir:
        command += ["--shaders", str(shader_dir.resolve())]
    p = subprocess.run(command, cwd=exe.resolve().parent, stdout=subprocess.PIPE,
                       stderr=subprocess.STDOUT, text=True, errors="replace", timeout=900)
    (output/(label+".txt")).write_text(p.stdout, encoding="utf-8")
    p.check_returncode()
    return metrics(p.stdout)

def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("baseline", type=Path)
    p.add_argument("candidate", type=Path)
    p.add_argument("capture", type=Path)
    p.add_argument("output", type=Path)
    p.add_argument("--candidate-shaders", type=Path)
    a = p.parse_args()
    if not (a.capture/"frame.bin").is_file() or not (a.capture/"notes.txt").is_file():
        p.error("expected completed capture with frame.bin and notes.txt")
    if (a.capture/"failed.txt").exists():
        p.error("capture reports failure")
    a.output.mkdir(parents=True, exist_ok=True)
    b = run(a.baseline, a.capture, a.output, "baseline")
    c = run(a.candidate, a.capture, a.output, "candidate", a.candidate_shaders)
    result = {"baseline": b, "candidate": c, "comparison": verdict(b,c),
              "capture_notes": (a.capture/"notes.txt").read_text(encoding="utf-8",errors="replace")}
    (a.output/"comparison.json").write_text(json.dumps(result,indent=2),encoding="utf-8")
    print(json.dumps(result,indent=2))
    return int(result["comparison"]["status"] == "FAIL")
if __name__ == "__main__":
    raise SystemExit(main())
