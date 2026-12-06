# Build time optimization

Base: experimental-renderer commit 9983da9212cfa48173da808e0d5e8bec726116fe. No runtime source, rendering settings or shader policy changes are made here. The previous experimental build reported 9m52s in Cargo, plus other workflow steps. That is a historical reference, not a same-machine controlled benchmark.

## Profiles

| Profile | Optimization | LTO | Codegen units | Incremental | Debug |
|---|---|---|---:|---|---|
| thin (automatic) | 3 | thin | 16 | yes | 0 |
| original | 3 | fat | 1 | no | line tables |
| fast | 3 | local thin (lto=false) | 64 | yes | 0 |

The workflow accepts an optional profile and cold flag when manually dispatched on this branch. Each run produces one playable executable and a timing report. The original profile retains the prior settings; thin and fast are experiments, not proven runtime-equivalent. Debug info is reduced in thin/fast, affecting crash diagnosis. No native CPU instruction-set flags are introduced.

## Cache correctness

GitHub's official cache actions retain downloaded Cargo dependencies and the complete target directory separately. Compiled-cache keys incorporate pinned upstream revision, lockfile, compiler version, profile/environment, runner image, checkout path and the actual patched source contents. A partial restore reuses compatible artifacts across edits. Cargo still executes its normal dependency and fingerprint checks; no direct use of a cached executable without invoking Cargo. To avoid false rebuilds on new checkouts, original timestamps are restored only for files whose SHA-256 matches the prior successful build's source manifest. Changed, new and missing files are not given old timestamps. A successful compilation writes the next manifest; cache save occurs only after executable smoke test. Large compiled caches may be slower to restore or evicted by GitHub quotas. The cold flag bypasses compiled-cache restore/save but still caches downloads, so it measures cold compilation rather than cold network setup.

Compatibility checks run in parallel, not on the compilation critical path; both jobs must pass for a successful run. The inherited source regression workflow remains manually available on this branch, with its existing test profile and limits. Its results cannot establish profile-level runtime FPS equivalence. Compare full release variants against the same gameplay/trace and hardware before promoting a new compiler profile.

## Measurements

Cargo timing HTML, JSON counts of fresh/recompiled artifacts, compiler identity and measured compile duration are retained separately from the executable. The Actions step timings also show cache restore/save cost. The first run populates the cache; later reruns or commits reveal warm behavior. Compare cold original, cold thin, and restored thin on equivalent runners; do not infer FPS from compile time. 
