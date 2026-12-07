"""Cache test-only Cargo artifacts; never skip compilation or tests."""
import argparse
import json
import os
from pathlib import Path
from build_runtime import identity, source_state, source_digest, restore_unchanged_times, write_outputs

def main():
    p = argparse.ArgumentParser()
    p.add_argument("mode", choices=["identify","prepare","record"])
    p.add_argument("runtime", type=Path)
    p.add_argument("group", choices=["gpu","shader","source-check"])
    args = p.parse_args()
    root = args.runtime.resolve()
    prefix, _ = identity(root, "regression")
    prefix += "-tests-v1-" + args.group
    state = source_state(root)
    manifest = root/"target"/"stirling-regression-source-state.json"
    before = root/"target"/"stirling-regression-before.json"
    if args.mode == "identify":
        write_outputs({"cache_prefix": prefix, "source_digest": source_digest(state)})
        return
    manifest.parent.mkdir(exist_ok=True)
    if args.mode == "prepare":
        restored = 0
        if manifest.exists():
            try:
                old = json.loads(manifest.read_text(encoding="utf-8"))
                if old.get("identity") == prefix:
                    restored = restore_unchanged_times(root, state, old["sources"])
            except (OSError, ValueError, KeyError, TypeError) as e:
                print(f"Test timestamp cache ignored: {e}")
        print(f"Restored {restored}/{len(state)} content-identical source timestamps")
        before.write_text(json.dumps(source_state(root)), encoding="utf-8")
    else:
        previous = json.loads(before.read_text(encoding="utf-8"))
        stable = {k:v for k,v in state.items() if previous.get(k) == v}
        tmp = manifest.with_suffix(".tmp")
        tmp.write_text(json.dumps({"identity":prefix,"sources":stable}), encoding="utf-8")
        os.replace(tmp, manifest)
        before.unlink()

if __name__ == "__main__":
    main()
