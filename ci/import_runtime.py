"""Import one exact, already-integrated compatibility snapshot into first-party source."""
from pathlib import Path
import shutil
import subprocess
import sys

root = Path(__file__).resolve().parents[1]
staging = Path(sys.argv[1]).resolve()
target = root / "native-runtime"
if target.exists():
    raise RuntimeError("Native runtime already exists; edit its source directly.")
sys.path.insert(0, str(root / "runtime"))
from overlay import apply
from import_compact import apply as compact
apply(staging)
compact(staging)
raw = subprocess.check_output(["git", "-C", str(staging), "ls-files", "-z",
                               "--cached", "--others", "--exclude-standard"])
for name in sorted(set(raw.decode("utf-8").split("\0"))):
    if not name:
        continue
    p = staging / name
    if not p.is_file() or p.is_symlink():
        raise RuntimeError(f"Unsupported source entry: {name}")
    out = target / name
    out.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(p, out)
(target / "STIRLING_SOURCE_ORIGIN").write_text(
    "Compatibility source inherited from tyr0nsur/Darner at 75441c1b5a84ecfe1592ec11eb3f789fc47c50ec\n"
    "Stirling integrated source snapshot, independently maintained.\n", encoding="utf-8")
print("Imported direct source; no further overlays are required.")
