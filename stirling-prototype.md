# StirlingPrototype development progress

Last updated: 2026-12-07

## Scope and baseline

Continue the event-driven renderer migration from db02738a783afe820a5970f3e60f11e90c3f4f18. Preserve main, the pinned Darner dependency, and existing shader/PSO cache identities unless a shader ABI migration requires a deliberately versioned change. Do not claim gameplay correctness from source inspection.

## Implemented in this pass

| Area | Implementation | Status |
| --- | --- | --- |
| Texture invalidation | Publish bounded page notifications from completed CPU writes, DirectStorage/stream writes, kernel-write scope completion, GPU materialization's journal write, and new physical views. Existing alias resolution and overflow recovery remain. | Integrated; unobserved native stores still require conservative checking. |
| Buffer synchronization | Replace the hashed global generation table with exact-address generations inside each sparse 1024-page epoch leaf. Maintain 32-page generation bounds before publishing each page's epoch. Skip unchanged groups in all_within, collect_after, and any_after; retain exact per-page evaluation for dirty groups and existing visibility admission. | Integrated; no claim that unknown writes are now observable. |
| Demand-driven GPU readback | Serialize ownership-directory publication, bit updates and retirement. Cancel rejected ownership entries before releasing their block lock, so a fault waiting on an old Arc does not read back rejected GPU work. Retire only matching owner entries. | Integrated; experimental opt-in remains. |
| Descriptor virtualization | Existing exact descriptor identities, lease sharing and native fence retirement retained. | Not implemented in this pass: shader/root-signature ABI and descriptor heap virtualization. |
| State-change command translation | Existing root-kind-aware command memo retained. | Unchanged in this pass. |

## Commits

- 2fcd39ff907143efd0e54a09bffba4528254b8f0 — stage new primitives.
- 52f860a255d2bfce00887b718099198aa0689c30 — stage compatible helper implementation.
- 28f9a37ab26e980a3bb71486ac31471bdd1bc578 — integrate sparse generations and completed-write notifications into live upstream overlay.
- a8d7bd0e19b73f7cdb0a5c073788dccdeb223d51 — remove obsolete global generation table.
- 155b194c730243125fa0421acfc99ac9b27c1144 — remove temporary staging file.
- a756da2b7725eb4759eb588814097374f9da14e0 — serialize GPU ownership publication/retirement and cancel failed admission.

## Validation

- Checked 13 existing watch/inplace single-line overlay anchors and 13 new anchors against the pinned upstream source, in application order.
- Checked four existing GPU ownership anchors and six new anchors against the pinned upstream source, in application order.
- Added standalone generation-group and bounded range tests; added live PageEpochs differential regression across group and leaf boundaries, comparing collect_after, any_after, and all_within against exact page results.
- The local environment cannot resolve github.com for a git clone and lacks Rust tooling; Windows D3D12 compilation and test execution were not performed. GitHub reported no push workflow runs or combined status checks for a756da2 when checked.
- No title execution, GPU capture, FPS, or visual correctness result is claimed.

## Outstanding completion gates

1. Descriptor virtualization: inspect shader resource indexing and root-signature ABI; design an exact logical-to-physical descriptor mapping, fence-stamped residency, and binding changes that remain correct across heap pressure, dynamically indexed ranges, CBV/SRV/UAV and sampler bindings. Version any changed persistent shader/pipeline ABI. Test heap exhaustion, concurrent lists, descriptor replacement and shader-visible indexing before declaring complete.
2. Demand-driven readback: upstream read_back restores guest protection before merging bytes, permitting an untrapped concurrent CPU read of stale or partially published data (the upstream concurrent-fault test documents the race). A separate writable mapping or an equivalent synchronized backing design must permit publishing while all guest views remain inaccessible. Validate mapping lifetime, all aliases, copy/fence failures, CPU writes during ownership, overlapping shadows, deferred submissions and other non-faulting access paths. Do not enable by default or expand admission until these gates are met. Existing opt-in and eager rejection paths remain.
3. Texture invalidation: confirm producer coverage for direct CPU stores, kernel bypass writes and GPU/placed writes. Guard-open events alone do not prove a subsequent store was observed. Validate alias remapping and notification overflow in a real title before eliminating fallback checks.
4. Buffer synchronization: generation shortcuts operate on observed epochs only. Prove visibility of all writes and preserve ordering across journal snapshots and mappings before eliminating write-watch/guard fallback.
5. Build and test the actual overlay on Windows; run upstream and Stirling regression suites. Compare identical gameplay route and shader cache state on target hardware. Maintain shader cache compatibility unless an explicitly versioned descriptor ABI change is needed.

## Current assessment

Partial implementation only. No default lazy-readback enablement, complete descriptor virtualization, or removal of unobserved-write safeguards. Main and existing shader cache identities are unchanged.

## Build failure follow-up — 2026-12-07

- Windows x64 release run [47905150342](https://github.com/AkitaAttribute/StirlingPrototype/actions/runs/47905150342), head ffc0723, failed in both jobs at overlay application, before runtime compilation. All preceding C++ tests and standalone Rust regression suites passed.
- The first failure was line 425 in overlay.py: the earlier raster-packet integration had already changed the thin recorder field anchor. A subsequent recorder setter anchor also referred to the replaced upstream code. The descriptor synchronization anchor matched both the sender and synchronous submission paths.
- Commit 7deca0fe4719797bddc7391fa3220781eb526733 corrects all three anchors, preserving the existing raster packet implementation and applying the heap synchronization condition only in the intended synchronous path.
- Replayed 144 literal replacements/trim operations across pinned thin.rs, host.rs, draw.rs, shadow.rs, gpu_owned.rs, watch.rs and inplace.rs in overlay order. Every checked anchor matched the intended count. This is a targeted anchor replay, not execution of the full Python integration or Windows Rust compilation.
- Awaiting a successful CI run of the corrected source; actual game correctness remains unverified. No shader/cache identity or main branch changes.

## Adaptive descriptor strategies — 2026-12-07 (local time)

### Motivation
Event-driven gameplay run (8,836 frames / 547 s) had 5,811 dropped descriptor bindings versus 20,637 in the matched predictive run, but visual defects persisted. A 258-slot request failed with 72,413 slots free (largest span 217). The driver-selected heap held 1,000,000 entries; 1,245,184 title slots requested, 737,855 fitted, and 262,144 dynamic slots. Xenia's index-based bindless allocator, shadPS4's fence-gated pool recovery, Ryujinx's shader binding translation, and RPCS3's fragmentation handling informed the staged design. The guest namespace is not yet virtualized.

### Changes committed
- 9151bc7 — common coalescing interval directory with best-fit, next-fit and first-fit placement; four live modes (best+slab, best exact, next exact, first exact). Five-minute gameplay trial controller and deterministic tests. Allocation placement never moves a live range. Manual override via STIRLING_DESCRIPTOR_STRATEGY=best-slab|best-exact|next-exact|first-exact; explicitly selected legacy bitmap mode disables automatic trials.
- 57b7616 — intermediate startup heap capability probes (1,769,473 and 1,507,329 entries), after existing larger probes and before portable fallback. Honor OPTIONS19 reported maximum; log reported/selected capacity. Existing shader translation cache host settings key the selected null clamp/raw view settings; no new shader binding ABI. F3 GPU metrics row displays DESCRIPTORS and strategy/countdown; frame meter independently logs timestamped strategy samples and evaluation transitions. 
- 5d9adce — allow slabs for recording-owned tables even with global table sharing enabled; shared tables never own slab subranges. Release unused slab tails when switching mode, heap or request size, with used ranges retaining original fences.
- c70be1d, 39dba48 — bounded recovery of failed table and single-slot allocation: retry after pending native fence retirement, up to two 8 ms native waits; no repeated waits if no pending lease. Preserve legacy synchronous settle when the native retirement worker is unavailable. Log retry count, recovered requests and settle cost. Allocation may still fail; do not claim no dropped draws.

### Evaluation
- Use five minutes of sampled scene time (at least 100 draws/frame, excluding gaps over 30 seconds), not startup/loading or wall time alone. Initial modes rotate, then champion and challengers alternate. Compare dropped draws per 1,000 draws first, refusals per frame second, FPS third (2% tie threshold). These are proxies, not proof of visual correctness, and workload changes can confound rankings. Measurements may straddle asynchronous recording completion. No strategy may relax synchronization or reuse in-flight slots.
- F3 GPU metrics section shows mode and remaining active-scene trial time. Log target stirling::descriptor_strategy records startup selection, periodic performance samples, and previous/selected mode when a five-minute window completes. Existing logs retain descriptor pressure and retirement detail.
- Added randomized mixed-mode lease overlap/release tests and simulated five-minute evaluation tests. Replayed 92 existing anchors and seven new initial anchors against pinned Darner sources; also checked subsequent slab and recovery replacements, including the two single-slot recovery sites. Prior baseline CI 47906041751 succeeded. Latest implementation CI 47959721669 was queued at inspection; previous intermediate runs were cancelled by later commits. Windows runtime compilation, HUD layout and real gameplay performance remain unverified.

### Outstanding (not implemented)
- Complete logical guest-to-physical descriptor index indirection (including arbitrary dynamic indices and sampler/resource distinctions), shader root-signature changes and per-submission mapping generations.
- Independent physical descriptor allocation for shader-virtualized tables, native shader-visible heap rotation/rebinding and lossless replay of allocation-failed draws. Those require a larger shader/runtime migration, not an allocator policy switch. Do not switch shader ABIs or heap capacity during a running session.
- If the driver reports a one-million-entry limit, intermediate probes cannot help; virtualization is still required. No assumption that the RTX 3090 accepts a larger heap.
- Next test: compare identical route/settings and record the F3 mode and log transitions over at least 20 active scene minutes; check visual errors and drops separately from FPS. CPU utilization requires DARNER_CPU_LOG=1. Main and predictive branches unchanged.

## Adaptive descriptor CI correction — 2026-12-07

- CI run [47959840510](https://github.com/AkitaAttribute/StirlingPrototype/actions/runs/47959840510) at 28bdc46: Windows runtime build succeeded; compatibility failed in the descriptor evaluator test at line 273. Five of six descriptor tests passed, including the 16,000-operation mixed-mode lease regression. Later compatibility steps did not run.
- Root cause: quantizing dropped-draw and refusal rates hid small but nonzero failure rates, allowing a clean strategy to tie with a failing strategy. Commit c0e7844 removes rate quantization and compares normalized drop rate, then refusal rate, then FPS (2% improvement threshold only for equal correctness proxies). Added explicit rare-drop, rare-refusal, FPS tie and workload-normalization regression assertions.
- Previous quantization description is superseded. No changes to the allocator, fence ownership, shader ABI, HUD, or main branch. Local Rust toolchain unavailable; corrected test suite and full CI require confirmation in the new run.

## Visual diagnosis: stationary-scene geometry explosions — 2026-12-07
Reviewed 4.734-second user video (2026-12-07 21-02-03.mkv, 1920x1080, 60-fps capture). Sampled every 0.2 s. Oversized textured triangles appear at approximately 0.2, 1.6, 2.4 and 4.2 s in outdoor seating area, then disappear; camera and background largely stable. Not simply dropped geometry or low texture resolution. At ~1.6 s F3 overlay reports 14.3 FPS, 69.8 ms, 6604 draws/frame, 0 dropped (sampled interval, not exact per-frame counter), NEXT EXACT 2:23, game CPU 75%, system CPU 93%, game RAM 29.5 GB, available RAM 16.0/64 GB, VRAM 14.5/23 GB, shared 3.5 GB, shaders ready, DLSS quality, FG/RT off. No proof of VRAM exhaustion or missing compilation. Successful draws may still read stale/wrong data; allocator evaluator cannot measure geometry correctness. Clip does not independently establish the earlier reported lighting or rubber-banding causes.

Pinned Darner source directly documents comparable symptoms:
- shadow.rs:6200: WC_NO_BACK=0 caused stretched/exploding skinned clothes/skin with RT off or on. Upstream play.rs defaults WC_NO_BACK=1 and WC_NO_BACK_MIN_KB=1024; Stirling overlay.py forces WC_NO_BACK=0. Highest priority controlled A/B: restore upstream scoped policy (not indiscriminate no-back), inspect CPU read/exposure correctness; this is a hypothesis, not a confirmed cause.
- shadow.rs:6346: whole-page upload instead of SEND_CHANGED previously caused lost indirect lighting and geometry explosions; GPU-written bytes could be overwritten by stale CPU values. Verify effective runtime setting and mixed CPU/GPU dirty ownership; SEND_CHANGED is not a full fix for same-value CPU writes. Do not enable copy-stat mode that disables send_changed during that test.
- draw.rs:1915: old 1 MiB root SRV refresh limit truncated mesh vertex streams and caused exploding triangles; current upstream defaults to no explicit limit, so verify effective environment and actual shadow range rather than assuming this bug remains.
- shadow.rs:12580: unsized root SRV windows have default 2 MiB reach beyond 4 MiB cell, while observed stream offsets reach 2.4 MiB. Test DARNER_WINDOW_REACH_KB=4096 separately and instrument real read ranges; higher reach costs memory and bandwidth.
- host/flicker.rs: existing DARNER_FLICKER_DETECT=1 diagnostics captures A-B-A luminance events and frame triplets before the overlay. Use to correlate artifacts with frame number, strategy, buffer generations, GPU write ranges, fence ordering and draw/mesh dispatch. This is a proxy, not proof of geometry correctness; detection may miss small/local triangles.
Prioritize geometry/index/mesh input and producer-consumer synchronization audit, then descriptor lifetime/binding identity (not just allocation refusal), then shader translation/indirect dispatch if data validated. Test same stationary scene for reproducibility; one variable at a time, pin allocator strategy while comparing. No runtime code changed in this diagnosis.

## Adaptive build gameplay analysis — 2026-12-07 local
Log stirling-20261208-014835-40004.log: 1197 s, 16,061 presented frames, ~11.94 FPS after 90 s, 97.51% over 50 ms and 19.18% over 100 ms after 90 s. Compared raw logs over elapsed 90–547 s (not identical routes; no exact Stirling commit logged): predictive 12.80 FPS, prior event-driven 11.62, adaptive 12.22; >100 ms 11.04%, 17.32%, 15.39%; worst 460.9, 437.0, 216.0 ms. Prior event-driven -> adaptive means per frame: thin worker time 485.28 -> 457.52 ms (58,016 -> 56,845 translated calls; ~3.8% lower ratio of worker time/calls), preparation 53.02 -> 57.39 ms, async submit 67.43 -> 73.44 ms, buffer prep 29.94 -> 31.10 ms, readback 24.20 -> 33.73 ms, readback volume 15.60 -> 32.79 MB, relay merging all workers 33.20 -> 53.40 ms, present wait 27.24 -> 31.21 ms. GPU busy proxy 62.76 -> 60.69%. Costs overlap. CPU_LOG=0; all 1135 upstream repeat-state reports zero (not a measure of every Stirling-specific optimization). Whole-run post-start GPU busy proxy 58.16%, idle 36.88 ms/frame, 32.05 ms of idle while submit thread working. No meaningful overall performance breakthrough.
Trials from actual evaluation log: BEST+SLAB 300.745 s /3420 frames/11.372 FPS/0.175264 drops per 1000/10.5412 allocation refusals per frame (~36,051 attempts); BEST EXACT 300.403 s/4018/13.375/0/0; NEXT EXACT 300.748 s/3281/10.909/0.028492/1.04968 (~3444 refusals); FIRST EXACT incomplete 245.309 s/3009/12.266 FPS/~464 refusals (0.154/frame). Stop before winner selection. BEST EXACT is provisional controlled-test candidate, not proof of universal superiority. Refusal attempts include retries and aren't dropped-draw counts. Driver explicitly reported 1,000,000 views, selected same, confirming larger heap probes cannot solve guest namespace on this GPU. Fragmentation still observed. At least 2001 missed texture invalidations by rate-limited counter; at least 128 omitted prelude texture uploads. Persistent PSO cache >=11008 hits, zero rejected/write failures, no failed pipelines or untranslated shaders at shutdown.
After 90 s adaptive process commit mean 29.09 GiB peak 29.94, dedicated VRAM mean 14.32 peak 14.92, shared mean 3.33 peak 3.52, system commit mean 78.61 peak 79.91 GiB; minimum dedicated headroom 8.08 GiB, system commit headroom 8.56 GiB. Commit is not working set; no continuous physical resident/CPU data. 
WC_NO_BACK=0 still active, GPU_OWNED=0, LAZY_BACK=0, no flicker detection or explicit SEND_CHANGED/window reach setting. Therefore not a test of geometry-coherency corrections proposed after the clip. Restore upstream scoped WC_NO_BACK policy in controlled A/B, measure GPU-written bytes not copied back and visual anomaly count. Prioritize producer/consumer ownership and readback reduction before more generic CPU tweaks. Keep BEST EXACT fixed for the A/B, enable CPU and flicker diagnostics, use identical route/settings and record effective switches. No runtime source changed in this analysis.
