# Build time optimization

Build-time changes integrated into aggressive-performance-v2 at 61991fd7769ebd2f3c26603b2746f43374e80d62. This integration changes only build infrastructure and documentation; the V2 runtime source and shader policies remain unchanged. The previous experimental build reported 9m52s in Cargo, plus other workflow steps. That is a historical reference, not a same-machine controlled benchmark.

## Profiles

| Profile | Optimization | LTO | Codegen units | Incremental | Debug |
|---|---|---|---:|---|---|
| thin (automatic) | 3 | thin | 16 | yes | 0 |
| original | 3 | fat | 1 | no | line tables |
| fast | 3 | local thin (lto=false) | 64 | yes | 0 |

The workflow accepts an optional profile and cold flag when manually dispatched on this branch. Each run produces one playable executable and a timing report. The original profile retains the prior settings; thin and fast are experiments, not proven runtime-equivalent. Debug info is reduced in thin/fast, affecting crash diagnosis. No native CPU instruction-set flags are introduced.

## Cache correctness

GitHub's official cache actions retain downloaded Cargo dependencies and the complete target directory separately. Compiled-cache keys incorporate pinned upstream revision, lockfile, compiler version, profile/environment, runner image, checkout path and the actual patched source contents. A partial restore reuses compatible artifacts across edits. Cargo still executes its normal dependency and fingerprint checks; no direct use of a cached executable without invoking Cargo. To avoid false rebuilds on new checkouts, original timestamps are restored only for files whose SHA-256 matches the prior successful build's source manifest. Changed, new and missing files are not given old timestamps. A successful compilation writes the next manifest; cache save occurs only after executable smoke test. Large compiled caches may be slower to restore or evicted by GitHub quotas. The cold flag bypasses compiled-cache restore/save but still caches downloads, so it measures cold compilation rather than cold network setup.

Compatibility checks run in parallel, not on the compilation critical path; both jobs must pass for a successful run. The existing source regression workflow continues to run automatically on aggressive-performance-v2 and remains manually available, with its existing test profile and limits. Compatibility includes the independent transfer policy, V2 performance policy, C++ compatibility tests and experimental scheduler tests. Its results cannot establish profile-level runtime FPS equivalence. Compare full release variants against the same gameplay/trace and hardware before promoting a new compiler profile.

## Measurements

Cargo timing HTML, JSON counts of fresh/recompiled artifacts, compiler identity and measured compile duration are retained separately from the executable. The Actions step timings also show cache restore/save cost. The first run populates the cache; later reruns or commits reveal warm behavior. Compare cold original, cold thin, and restored thin on equivalent runners; do not infer FPS from compile time. 

## Integration measurements

The original build-time-optimization workflow run 47700931083 completed successfully. Its first cold Thin LTO Cargo compilation took 330.625 seconds versus the earlier 592-second fat-LTO compilation, an approximately 44% reduction in compiler time (different source revisions/runners, not a controlled A/B). Both compiled and registry caches were saved. GitHub Actions cache visibility is branch-scoped; an entry saved on the separate build-time-optimization branch is not generally available on aggressive-performance-v2. The first V2 optimized build may therefore be cold; repeat builds on this branch can use its own cache. A newer runner image or toolchain may also invalidate compiled caches. Runtime performance equivalence remains to be measured. The runtime cache beside the executable is independent of this CI compilation cache.
