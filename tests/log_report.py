"""Parse real runtime windows without retaining paths, shader binaries or raw log lines."""
import argparse
import json
import math
import re
import statistics
from pathlib import Path

PATTERNS = {
    "fps": r"host: ([\d.]+) fps,",
    "frame_ms": r"host: [\d.]+ fps, ([\d.]+) ms/frame",
    "draws": r"(\d+) draws/frame",
    "copy_mb": r"preparing: copies [\d.]+ ms ([\d.]+) MB",
    "readback_mb": r"copying back ([\d.]+) MB",
    "texture_waiting": r"uploaded so far \(\d+ MB\), (\d+) waiting",
    "submit_ms": r"that thread worked ([\d.]+) ms",
    "gpu_ms": r"card time of the title.*?: ([\d.]+) ms in",
    "calls": r"list calls translated by threads of ours per frame \(DARNER_THIN\): (\d+)",
    "lists": r"card time of the title.*? ms in (\d+) lists",
    "p99_ms": r"rendered frame tail p99_ms=([\d.]+)",
    "low_fps": r"low_1pct_fps=([\d.]+)",
}
PATTERNS = {k: re.compile(v) for k, v in PATTERNS.items()}
EVENTS = {
    "descriptor_overflow_reports": "title slot past the host heap",
    "missing_shader_reports": "shader does not translate",
    "pipeline_drop_reports": "draws dropped for pipelines not made yet",
    "memory_pressure_reports": "host memory pressure:",
    "scene_compute_drop_reports": "scene compute pipeline missing at dispatch",
}
def summary(values):
    values = sorted(values)
    return {"n": len(values), "median": statistics.median(values),
            "p90": values[math.ceil(.9 * len(values)) - 1], "max": values[-1]}

def parse(lines):
    values = {k: [] for k in PATTERNS}
    events = dict.fromkeys(EVENTS, 0)
    events.update(upload_order_timeouts=0, dynamic_table_drops=0, shader_host_failure_reports=0)
    observations = {}
    for line in lines:
        for key, regex in PATTERNS.items():
            match = regex.search(line)
            if match:
                value = float(match[1])
                if math.isfinite(value) and value >= 0:
                    values[key].append(value)
        for key, needle in EVENTS.items():
            events[key] += needle in line
        if "host view heap capped" in line:
            m = re.search(r"capped at (\d+).* count=(\d+) fitted=(\d+) dynamic=(\d+)", line)
            if m:
                observations.update(zip(("host_slots", "title_slots_requested", "title_slots", "dynamic_slots"), map(int, m.groups())))
        if "highest title slot with a view so far" in line:
            m = re.search(r"index=(\d+)", line)
            if m:
                observations["highest_mirrored"] = max(observations.get("highest_mirrored", 0), int(m[1]))
        if "thin upload order:" in line:
            m = re.search(r"(\d+) timeouts", line)
            if m:
                events["upload_order_timeouts"] += int(m[1])
        if "binds dropped for lack of contiguous slots" in line:
            m = re.search(r"\((\d+) direct and indirect in this interval\)", line)
            if m:
                events["dynamic_table_drops"] += int(m[1])
        if "host pipeline library saved" in line:
            for key, token in (("pipelines_made", "made"), ("pipelines_loaded", "loaded")):
                m = re.search(r"\b" + token + r"=(\d+)", line)
                if m:
                    observations[key] = int(m[1])
        if "host memory pressure:" in line:
            m = re.search(r"physical_free_mib=(\d+)", line)
            if m:
                observations["minimum_reported_pressure_physical_free_mib"] = min(
                    observations.get("minimum_reported_pressure_physical_free_mib", math.inf), int(m[1]))
        if re.search(r"host (?:mesh |compute |graphics )?pipeline (?:creation failed|failed to build)", line):
            events["shader_host_failure_reports"] += 1
    return {"schema": 1, "metrics": {k: summary(v) for k, v in values.items() if v},
            "observations": observations, "events": events}

def compare(report, baseline, same_route=False):
    # Timing windows are differently weighted; never synthesize an FPS from their sum.
    checks = []
    def add(name, actual, limit, direction):
        status = "MISSING" if actual is None else ("PASS" if
            (actual <= limit if direction == "max" else actual >= limit) else "FAIL")
        checks.append({"name": name, "actual": actual, "limit": limit, "direction": direction, "status": status})
    for key in ("descriptor_overflow_reports", "missing_shader_reports", "scene_compute_drop_reports",
                "upload_order_timeouts", "dynamic_table_drops", "shader_host_failure_reports"):
        add(key, report["events"].get(key), 0, "max")
    if same_route:
        for key in ("fps", "low_fps", "frame_ms", "p99_ms", "submit_ms", "gpu_ms"):
            observed = report["metrics"].get(key, {})
            # Minimum coverage prevents a startup/menu-only log passing.
            base = baseline["metrics"][key]
            add(key + "_windows", observed.get("n"), max(10, math.ceil(base["n"] * .5)), "min")
            higher = key in ("fps", "low_fps")
            add(key + "_median", observed.get("median"), base["median"] * (.95 if higher else 1.05),
                "min" if higher else "max")
        add("pipeline_drop_reports", report["events"].get("pipeline_drop_reports"),
            baseline["observations"]["pipeline_drop_reports"], "max")
    return checks

def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("log", type=Path)
    p.add_argument("--baseline", type=Path, default=Path(__file__).with_name("baseline.json"))
    p.add_argument("--output", type=Path)
    p.add_argument("--same-route", action="store_true", help="enable comparative timing only for matched hardware, route, settings and cache state")
    p.add_argument("--gate", action="store_true", help="exit nonzero for failed/missing checks")
    args = p.parse_args()
    with args.log.open(encoding="utf-8", errors="replace") as f:
        report = parse(f)
    report["checks"] = compare(report, json.loads(args.baseline.read_text()), args.same_route)
    if not report["metrics"]:
        p.error("no recognized runtime performance windows")
    content = json.dumps(report, indent=2, allow_nan=False)
    if args.output:
        args.output.write_text(content + "\n", encoding="utf-8")
    print(content)
    return int(args.gate and any(c["status"] != "PASS" for c in report["checks"]))

if __name__ == "__main__":
    raise SystemExit(main())
