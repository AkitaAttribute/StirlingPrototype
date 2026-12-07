import os
import tempfile
import time
import unittest
from pathlib import Path
from build_runtime import digest_file, restore_unchanged_times, source_digest, profile_env

class CacheTests(unittest.TestCase):
    def test_only_identical_contents_restore_time(self):
        with tempfile.TemporaryDirectory() as folder:
            root=Path(folder)
            old={}
            for name in ("unchanged.rs","changed.rs"):
                p=root/name
                p.write_bytes(b"old")
                old[name]={"sha256":digest_file(p),"mtime_ns":time.time_ns()-10_000_000_000}
            (root/"changed.rs").write_bytes(b"new")
            (root/"new.rs").write_bytes(b"new")
            now={}
            for p in root.iterdir():
                now[p.name]={"sha256":digest_file(p),"mtime_ns":p.stat().st_mtime_ns}
            self.assertEqual(restore_unchanged_times(root,now,old),1)
            self.assertLess(abs((root/"unchanged.rs").stat().st_mtime_ns-old["unchanged.rs"]["mtime_ns"]),1000)
            for name in ("changed.rs","new.rs"):
                self.assertEqual((root/name).stat().st_mtime_ns,now[name]["mtime_ns"])
    def test_digest_ignores_timestamps_not_content(self):
        a={"a":{"sha256":"x","mtime_ns":1}}
        b={"a":{"sha256":"x","mtime_ns":2}}
        self.assertEqual(source_digest(a),source_digest(b))
        b["a"]["sha256"]="y"
        self.assertNotEqual(source_digest(a),source_digest(b))
        self.assertNotEqual(source_digest(a),source_digest({}))
    def test_profile_keeps_optimization(self):
        for p in ("original","thin","fast"):
            self.assertEqual(profile_env(p)["CARGO_PROFILE_RELEASE_OPT_LEVEL"],"3")
        self.assertEqual(profile_env("original")["CARGO_PROFILE_RELEASE_LTO"],"fat")
        self.assertEqual(profile_env("thin")["CARGO_PROFILE_RELEASE_LTO"],"thin")
        self.assertEqual(profile_env("thin")["CARGO_INCREMENTAL"],"1")
        self.assertEqual(profile_env("regression")["CARGO_PROFILE_RELEASE_OPT_LEVEL"],"2")
        self.assertEqual(profile_env("regression")["CARGO_PROFILE_RELEASE_LTO"],"false")
        self.assertEqual(profile_env("regression")["CARGO_INCREMENTAL"],"1")
if __name__=="__main__":
    unittest.main()
