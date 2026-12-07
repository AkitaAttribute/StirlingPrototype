"""Content-aware Cargo CI cache and compiler timing. Never skips Cargo itself."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import time

PROFILES = {
    "regression": {"LTO": "false", "CODEGEN_UNITS": "16", "DEBUG": "0", "INCREMENTAL": "true"},
    "original": {"LTO": "fat", "CODEGEN_UNITS": "1", "DEBUG": "line-tables-only", "INCREMENTAL": "false"},
    "thin": {"LTO": "thin", "CODEGEN_UNITS": "16", "DEBUG": "0", "INCREMENTAL": "true"},
    "fast": {"LTO": "false", "CODEGEN_UNITS": "64", "DEBUG": "0", "INCREMENTAL": "true"},
}
TARGET = "x86_64-pc-windows-msvc"
SCHEMA = 1

def sha(data):
    return hashlib.sha256(data).hexdigest()

def digest_file(path):
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1024*1024), b""):
            h.update(chunk)
    return h.hexdigest()

def source_state(root):
    raw = subprocess.check_output(["git", "-C", str(root), "ls-files", "-z",
                                  "--cached", "--others", "--exclude-standard"])
    state = {}
    for name in sorted(set(raw.decode("utf-8").split("\0"))):
        if not name or name.split("/")[0] in ("target", ".git"):
            continue
        p = root / name
        if not p.is_file() or p.is_symlink():
            continue
        stat = p.stat()
        state[name] = {"sha256": digest_file(p), "mtime_ns": stat.st_mtime_ns}
    return state

def source_digest(state):
    return sha(json.dumps({k:v["sha256"] for k,v in state.items()},
                          sort_keys=True, separators=(",", ":")).encode())

def restore_unchanged_times(root, current, old):
    # Never trust path names from the cache; only iterate files discovered locally.
    # A changed or missing source never receives an old timestamp.
    restored = 0
    for name, info in current.items():
        previous = old.get(name)
        if not isinstance(previous, dict) or previous.get("sha256") != info["sha256"]:
            continue
        stamp = previous.get("mtime_ns")
        if not isinstance(stamp, int) or not 0 < stamp <= time.time_ns():
            continue
        p = root / name
        if not p.is_file() or p.is_symlink():
            continue
        # Check again immediately before setting the timestamp.
        if digest_file(p) != info["sha256"]:
            continue
        os.utime(p, ns=(p.stat().st_atime_ns, stamp))
        restored += 1
    return restored

def profile_env(profile):
    env = os.environ.copy()
    # Explicit values, no native CPU targeting or reduced optimization level.
    env["CARGO_PROFILE_RELEASE_OPT_LEVEL"] = "2" if profile == "regression" else "3"
    for k,v in PROFILES[profile].items():
        env["CARGO_PROFILE_RELEASE_"+k] = v
    env["CARGO_INCREMENTAL"] = "1" if PROFILES[profile]["INCREMENTAL"] == "true" else "0"
    return env

def identity(root, profile):
    env = profile_env(profile)
    compiler = subprocess.check_output(["rustc","+stable","-vV"], text=True)
    cargo = subprocess.check_output(["cargo","+stable","-V"], text=True)
    relevant = {k:v for k,v in env.items() if k.startswith(("CARGO_PROFILE_", "CARGO_TARGET_", "CARGO_BUILD_", "RUSTFLAGS", "RUSTC", "RUSTDOC")) or k in ("CARGO_INCREMENTAL","ImageVersion","ImageOS","VCToolsVersion","WindowsSDKVersion")}
    # Runner image version separates compiler/SDK updates. Absolute path separates
    # runners whose Cargo artifacts contain different workspace paths.
    signature = sha(json.dumps({"rustc":compiler,"cargo":cargo,"profile":profile,
        "env":relevant,"root":str(root.resolve()),"target":TARGET,
        "schema":SCHEMA,"script":digest_file(Path(__file__))},sort_keys=True).encode())[:24]
    upstream = subprocess.check_output(["git","-C",str(root),"rev-parse","HEAD"],text=True).strip()
    lock = digest_file(root/"Cargo.lock")[:24]
    return f"stirling-compiled-v1-windows-x64-{profile}-{signature}-{upstream[:16]}-{lock}", compiler.strip()

def write_outputs(values):
    output = os.environ.get("GITHUB_OUTPUT")
    if output:
        with open(output,"a",encoding="utf-8") as f:
            for k,v in values.items():
                f.write(f"{k}={v}\n")
    print(json.dumps(values,indent=2),flush=True)

def build(root, profile):
    target = root/"target"
    target.mkdir(exist_ok=True)
    cache_file = target/"stirling-source-state.json"
    report_file = target/"stirling-build-report.json"
    prefix, compiler = identity(root,profile)
    current = source_state(root)
    restored = 0
    if os.environ.get("STIRLING_COLD_BUILD") != "true" and cache_file.exists():
        try:
            manifest = json.loads(cache_file.read_text(encoding="utf-8"))
            if manifest.get("identity") == prefix and manifest.get("schema") == SCHEMA:
                restored = restore_unchanged_times(root,current,manifest["sources"])
        except (OSError, ValueError, KeyError, TypeError) as e:
            print(f"Source timestamp cache ignored: {e}", flush=True)
    print(f"Restored timestamps for {restored}/{len(current)} content-identical source files",flush=True)
    before = source_state(root)
    counts = {"fresh":0,"compiled":0}
    workspace = {"fresh":0,"compiled":0}
    started = time.perf_counter()
    command = ["cargo","+stable","build","--release","--locked","-p","darner",
               "--target",TARGET,"--timings","--message-format=json-render-diagnostics"]
    with subprocess.Popen(command,cwd=root,env=profile_env(profile),stdout=subprocess.PIPE,
                          text=True,encoding="utf-8",errors="replace") as p:
        for line in p.stdout:
            try:
                msg = json.loads(line)
            except ValueError:
                print(line.rstrip(),flush=True)
                continue
            if msg.get("reason") == "compiler-artifact":
                kind = "fresh" if msg.get("fresh") else "compiled"
                counts[kind] += 1
                if msg.get("target",{}).get("name","").startswith("darner"):
                    workspace[kind] += 1
                if kind == "compiled":
                    print("compiled "+msg.get("target",{}).get("name","unknown"),flush=True)
        result = p.wait()
    seconds = time.perf_counter()-started
    after = source_state(root)
    # Store only files with unchanged contents AND timestamp throughout compilation.
    stable = {k:v for k,v in after.items() if before.get(k)==v}
    report = {"profile":profile,"profile_settings":PROFILES[profile],"compiler":compiler,
              "source_digest":source_digest(before),"cargo_seconds":round(seconds,3),
              "cache_exact_hit":os.environ.get("STIRLING_CACHE_MATCH")=="true",
              "cache_matched_key":os.environ.get("STIRLING_CACHE_KEY",""),
              "source_timestamps_restored":restored,"source_file_count":len(current),
              "cargo_artifacts":counts,"workspace_artifacts":workspace,"exit_code":result}
    report_file.write_text(json.dumps(report,indent=2),encoding="utf-8")
    print(json.dumps(report,indent=2),flush=True)
    summary = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary:
        with open(summary,"a",encoding="utf-8") as f:
            f.write(f"## Rust build: {profile}\n\n"
                    f"- Cargo compilation: **{seconds:.1f} seconds**\n"
                    f"- Cache: {'exact hit' if report['cache_exact_hit'] else 'partial hit' if report['cache_matched_key'] else 'miss'}\n"
                    f"- Fresh / compiled artifacts: {counts['fresh']} / {counts['compiled']}\n"
                    f"- Fresh / compiled workspace artifacts: {workspace['fresh']} / {workspace['compiled']}\n"
                    f"- Content-verified source timestamps restored: {restored}/{len(current)}\n")
    if result == 0:
        cache_file.write_text(json.dumps({"schema":SCHEMA,"identity":prefix,"sources":stable}),encoding="utf-8")
    return result

def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument("mode",choices=["identify","build"])
    p.add_argument("runtime",type=Path)
    args=p.parse_args()
    root=args.runtime.resolve()
    profile=os.environ.get("STIRLING_BUILD_PROFILE","thin")
    if profile not in PROFILES:
        p.error("unknown profile")
    if args.mode=="identify":
        prefix,_=identity(root,profile)
        write_outputs({"cache_prefix":prefix,"source_digest":source_digest(source_state(root))})
        return 0
    return build(root,profile)
if __name__=="__main__":
    raise SystemExit(main())
