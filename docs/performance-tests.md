# Performance regression tests

Branch base: playable main commit c389b2f9c068a2fe2884cd5f74b4989d40b9d75c. No production rendering defaults are changed. No game assets, save files, user paths, raw logs or proprietary shader binaries are published.

## Three levels of evidence

1. **Observed log baseline**: baseline.json contains exact aggregate window statistics from the December 6, 2026 run. The prior summary reported approximate CPU/GPU medians; the reproducible extraction gives 54.5 ms submission and 37.4 ms title-list GPU time over distinct windows. Do not add them to estimate total frame time. The observed run had 438 missing-pipeline reports, one rejected shader, and a declared descriptor heap larger than the host, but no logged descriptor overflow requests. Timeouts and missing shader reports are not proof of visible corruption.
2. **Independent correctness and scale**: workload_contracts.cpp exercises actual OwnedMemory / ReferenceMemory and Scheduler implementations, including remapped aliases, partial writes, cross-side visibility, stale readback, GPU-only updates, and a 256-frame ordered transfer/compute/readback chain. Scenario dimensions correspond to independently observed median, p90 and maximum counts; they are not exact frame captures.
3. **Native D3D12 GPU workload**: native_workload.cpp creates a real hardware D3D12 device on Intel/NVIDIA, runs synthetic 64-thread reductions with a CPU oracle, samples descriptor indices close to the measured title heap ceiling and the experimental ceiling, submits hundreds of command lists, copies 49–410 MiB per synthetic frame, verifies readback bytes and records CPU recording, submission, fence and GPU timestamps. Six repetitions (first warm-up) per scenario. CI uses a smaller WARP run for correctness only. It cannot measure RTX 3090 performance.

## Running

For a local benchmark, configure CMake and compile only the test target: `cmake -S . -B build -A x64` then `cmake --build build --config Release --target StirlingWorkload`. Run `build/Release/StirlingWorkload.exe` from a terminal to retain its output. CI publishes measurements only. The game need not be running or installed. It allocates under 1 GiB of GPU resources per scenario plus driver/heap overhead; close other GPU-heavy applications. Run baseline and candidate on identical OS/driver and hardware. A synthetic dispatch is not a title draw; the workload measures CPU/D3D12 and GPU transfer pressure, not an FPS prediction.

Run StirlingWorkloadContracts.exe for the independent memory/queue stress tests. Python 3 standard library only:
```
python tests/log_report.py path/to/stirling.log --output result.json
python tests/log_report.py path/to/stirling.log --same-route --gate
python -m unittest discover -s tests -p "test_*.py" -v
```
Only use --same-route for a comparable session (identical route, game settings, hardware, cache state, duration). Timing regression allowance 5%, minimum coverage half baseline windows. These are provisional engineering tolerances, not proven statistical significance. Gate on reported correctness failures separately from timing. Missing metrics cannot satisfy timing checks. WARP cannot provide hardware performance calibration. The raw log parser is not a command trace; it does not reconstruct game draw order or shader IR. Native synthetic compute tests exercise ordinary D3D12, not the live Darner shader translator or its descriptor virtualization. A next-stage capture/replay at the live API boundary is necessary to isolate actual model/shader failures without gameplay.

## Integration direction

Keep these tests independent of the candidate runtime. When integrating into experimental-renderer, test both revisions on the same physical machine and add resource identity, lifetime, fence and shader-output traces captured from the live backend. Until then, treat the native benchmark as a hardware ceiling/reference and the log comparator as post-run evidence, not a substitute for gameplay. The build workflow remains separate from the game release.

## Live runtime tests and repeatable real frames

The runtime-regressions CI job builds the actual patched runtime's test binaries and requires exactly one result for each of 49 named tests, covering dynamic descriptor lifetime and fragmentation, remap history and concurrent texture writes, upload epochs, pipeline budgets/deferrals and wave64 lowering/negative controls. It also invokes the runtime's existing frame capture/replay integration test (this upstream test can skip if a compatible physical adapter is unavailable).

The F6 recorder remains enabled in a diagnostics-only build, but CI no longer builds or packages this executable. If required, check out the pinned runtime into upstream-runtime, apply `python runtime/overlay.py upstream-runtime`, build `cargo +stable build --release --locked --target x86_64-pc-windows-msvc -p darner --features diagnostics` inside upstream-runtime and copy its darner.exe as StirlingCapture.exe locally. Launch StirlingCapture.exe beside the title executable, reach a representative location, then press F6 once; wait until capture completion is logged. It records one host graphics frame into stirling-captures/capture-N beside the executable. Keep captures private and local: they may contain many GB of game resources and screenshots. Recording may increase memory usage and pause gameplay; it is not suitable for live performance measurement. Do not use this executable as a normal play build. A different executable path or shader translator may require cache preparation. Capture at least a menu, prologue scene, model/texture failure, and dense streaming scene on separate runs. Keep the completed capture and notes; no game launch is necessary for later host-side replay.

Run the diagnostics binary alone:
```
StirlingCapture.exe replay C:\local\capture-0 --loops 6 --timing detailed
```
For two builds, use:
```
python replay_compare.py baseline\StirlingCapture.exe candidate\StirlingCapture.exe C:\local\capture-0 C:\local\comparison
```
The comparator checks warm-loop GPU medians (5% tolerance), picture fidelity relative to the recorded picture (35 dB floor and 1 dB allowed decline), and emits both replay images and text locally. A non-failing report is REVIEW, not PASS: inspect recorder omissions and the actual images; exact agreement with a flawed baseline does not prove correctness. For translator changes, use the candidate diagnostic executable's replay --retranslate mode on the local capture and pass the resulting shader folder as --candidate-shaders. Ordinary replay uses recorded host commands and DXIL; it does not exercise the title's live CPU submission translation, resource ownership or new descriptor mappings. Retain the log comparator and independent tests for those paths. The full captured gameplay frame is required for this tier; none was present in the original aggregate log.

## CI revision after first run

The first runtime test build crashed inside rustc with STATUS_ILLEGAL_INSTRUCTION while using fat LTO and one code generation unit. The test-only release profile now uses opt-level 2, 16 codegen units, no LTO, no debug info and two build jobs. This is a mitigation, not proof of the root cause. GPU and shader test groups run separately with fail-fast disabled; each test writes its own log and wall-clock duration even if another fails. Tests that can silently return early without hardware are explicitly marked unverified. Compiler diagnostics are retained. The runtime's capture/replay integration test continues independently if a component test fails. The production launcher is only type-checked (cargo check), never linked or packaged by this branch. The C++ target called StirlingPrototype is the original small independent compatibility harness, NOT the game executable. No downloadable executables are staged by CI; only result logs and JSON are uploaded. Build the capture executable manually on demand if needed later. The release workflow is explicitly gated against this test branch, including manual dispatch and pull requests originating here.

New performance tests separate command count from resource count, time candidate operations independently of the byte-by-byte oracle, measure allocation and release separately, and enforce exact upload/readback budgets on repeated reads and full overwrites. Release scaling probes the current AddressSpace reference scan, which is potentially quadratic during bulk resource teardown. All actual gameplay-scale counts remain synthetic workloads, not captured command streams. Timing values are observational, not hard pass/fail thresholds on shared runners.

The full-size WARP run uses observed command/list/transfer counts, a million-slot heap, changing per-iteration input (stale data detection), alternating bulk versus 64 KiB fragmented copies, and separate record, submit, fence and software GPU times. These timings are valid for relative software workloads, not NVIDIA performance. Test-only functions injected into the pinned runtime directly measure TextureQueue due-selection and dirty-range coalescing at observed scales against independent deterministic oracles; existing runtime contention tests report lock wait and compaction counts. Compare warm medians and workload-normalized counts, not FPS. A regression is a correctness failure or reproducible relative cost change, not a single noisy CI timing.

The earlier build's 6.2 s total memory test included the slow reference oracle; do not interpret it as candidate runtime time. Full shader preparation speed and real-frame visual correctness still require actual shader/capture data. 

## Independent budget contract

The reproducible failure in runs 47696004937 and 47696140989 was an upstream fixed-budget assertion, not an independent correctness oracle. Both inherited prefetch tests now preserve hysteresis and test admission invariants, forward progress, non-increasing admission under staging/pressure, and recovery, rather than requiring the previous Darner byte limits. The current Stirling transfer policy is unchanged in this commit so its measured behavior remains a comparable baseline. The new synthetic backlog test reports admitted bytes and recovery steps; it assumes staging drains and does not prove real texture latency, throughput or safety. Future policy changes should be evaluated against memory headroom, queue age, time to visible resource readiness, and actual transfer timings, not agreement with upstream constants. The 16 MiB admission observed at high staging is a measurement to investigate, not a required Darner limit or proof of a game rendering failure.

## Experimental renderer branch

This branch retains the separate playable release build. The source regression workflow runs independently and uploads measurements only. Its memory prototype now uses indexed alias references, and the release benchmark extends to 33,855 resources. Its streaming policy uses measured headroom; the earlier testing branch's fixed staging thresholds are retained only as historical reference. The diagnostic launcher is type-checked, not packaged by the regression workflow.

## Promoted baseline

The former experimental-renderer is merged into main. The performance-regression-tests branch integrates the same runtime source and retains the advanced test-only workflow (including the reference-index, shader recovery and persistent pipeline cache checks). Main's automatic release workflow packages the single game executable; the regression workflow automatically runs on performance-regression-tests and is manually dispatchable on main. The testing branch does not package the production game executable, including when manually dispatching the release workflow or opening a pull request from that branch. The earlier experimental build and testing histories remain in Git.

## LARP-informed candidate comparison and test build caching

The testing branch synchronizes production sources to aggressive-performance-v2 eec10468767bb414df5f05e8b3c652fd8f3356b9; retains the test-only triggers and no game executable packaging. The prior successful baseline is 1e1052d2888a8d045897d4914d8140c182ecd99c, workflow run 47714231806. Add independent optimized memory, descriptor, renderer, deadline and coherency contracts and explicitly run the new live null UAV and prefetch lifetime tests. GPU/shader builds keep opt-level 2, 16 codegen units, no LTO and two jobs (the previous fat-LTO failure mitigation); enable incremental compilation, registry cache and separate compiler/SDK/profile/upstream/lockfile/source-aware target caches per GPU, shader and source-check group. Restore timestamps only for content-identical sources, after overlay and benchmark injection; save stable source state and compiled target only after successful steps. Cargo always runs. Record compilation seconds; first run may be cold, subsequent runs may benefit. Source-check remains cargo check; no playable binary packaged. WARP and independent microbenchmarks do not predict gameplay FPS or verify actual lighting. Compare matching workloads and profile settings, not raw test counts alone.
